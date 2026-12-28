//! Live adapter selection and visual adapter-to-PC network topology.

use std::collections::HashMap;

use gpui::{
    Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, point,
    prelude::FluentBuilder, px, svg,
};
use siphon_core::adapters::{self, Adapter, AdapterThroughput};
use siphon_core::prefs::{self, Prefs};

use crate::theme::{Palette, palette};
use crate::ui::{action_button, format_speed, icon_label, page_frame, toggle};

const ADAPTER_CARD_HEIGHT: f32 = 96.;
const ADAPTER_CARD_GAP: f32 = 12.;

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

#[derive(Clone, Copy)]
struct LinkLine {
    active: bool,
    has_traffic: bool,
}

fn paint_filled_circle(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    segments: usize,
    color: Hsla,
) {
    if radius <= 0.0 || segments < 3 {
        return;
    }
    let pts: Vec<Point<Pixels>> = (0..segments)
        .map(|i| {
            let angle = std::f32::consts::TAU * i as f32 / segments as f32;
            center + point(px(radius * angle.cos()), px(radius * angle.sin()))
        })
        .collect();
    let mut pb = PathBuilder::fill();
    pb.add_polygon(&pts, true);
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn cubic_bezier(
    p0: Point<Pixels>,
    p1: Point<Pixels>,
    p2: Point<Pixels>,
    p3: Point<Pixels>,
    t: f32,
) -> Point<Pixels> {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let w0 = uu * u;
    let w1 = 3.0 * uu * t;
    let w2 = 3.0 * u * tt;
    let w3 = tt * t;
    point(
        p0.x * w0 + p1.x * w1 + p2.x * w2 + p3.x * w3,
        p0.y * w0 + p1.y * w1 + p2.y * w2 + p3.y * w3,
    )
}

fn paint_bezier_stroke(
    window: &mut Window,
    p0: Point<Pixels>,
    p1: Point<Pixels>,
    p2: Point<Pixels>,
    p3: Point<Pixels>,
    width: f32,
    color: Hsla,
) {
    const STEPS: usize = 40;
    let mut pb = PathBuilder::stroke(px(width));
    for step in 0..=STEPS {
        let t = step as f32 / STEPS as f32;
        let pt = cubic_bezier(p0, p1, p2, p3, t);
        if step == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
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

fn adapter_icon_glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[allow(clippy::too_many_arguments)]
fn adapter_node(
    adapter: Adapter,
    active: bool,
    bps: u64,
    combined: Option<u64>,
    active_color: Hsla,
    saving: bool,
    theme: &Palette,
    cx: &mut Context<NetworksPage>,
) -> gpui::Div {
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
    let adapter_id = adapter.id.clone();
    let throughput_id = adapter.id.clone();
    let link_id = adapter.id.clone();
    let speed_label = adapter.speed_label.clone();

    let card_bg = if active {
        theme.card
    } else {
        theme.card.opacity(0.55)
    };
    let card_border = if active {
        active_color.opacity(0.32)
    } else {
        theme.border
    };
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

    div()
        .debug_selector(move || format!("adapter-node-{adapter_id}"))
        .flex()
        .flex_col()
        .justify_between()
        .flex_shrink_0()
        .w_full()
        .h(px(ADAPTER_CARD_HEIGHT))
        .rounded(px(crate::ui::CARD_RADIUS))
        .bg(card_bg)
        .border_1()
        .border_color(card_border)
        .p(px(14.))
        .text_color(if active {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .size(px(34.))
                                .rounded(px(crate::ui::CONTROL_RADIUS))
                                .bg(icon_bg)
                                .child(adapter_icon_glyph(icon, 18., icon_fg)),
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
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(detail),
                                ),
                        ),
                )
                .child(adapter_action(active, saving, theme, adapter, cx)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .min_w_0()
                .text_size(px(12.))
                .child(
                    div()
                        .debug_selector(move || format!("adapter-throughput-{throughput_id}"))
                        .min_w_0()
                        .truncate()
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
                    div()
                        .debug_selector(move || format!("adapter-link-{link_id}"))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(theme.muted_foreground)
                        .child(speed_label),
                ),
        )
}

fn connector_canvas(
    lines: Vec<LinkLine>,
    enabled: usize,
    merging: bool,
    width: f32,
    theme: &Palette,
) -> impl IntoElement {
    let primary_color = theme.primary;
    let success_color = theme.success;
    let muted_color = theme.muted_foreground;
    let core_color = theme.foreground;

    div()
        .debug_selector(|| "networks-connectors".into())
        .w(px(width))
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let count = lines.len();
                    if count == 0 || bounds.size.width <= px(16.) || bounds.size.height <= px(1.) {
                        return;
                    }
                    let stack_h = count as f32 * ADAPTER_CARD_HEIGHT
                        + count.saturating_sub(1) as f32 * ADAPTER_CARD_GAP;
                    let stack_top = bounds.origin.y + (bounds.size.height - px(stack_h)) * 0.5;
                    let hub_y = bounds.origin.y + bounds.size.height * 0.5;

                    let inset_x = px(5.5);
                    let x0 = bounds.origin.x + inset_x;
                    let x1 = bounds.origin.x + bounds.size.width - inset_x;
                    let handle = (x1 - x0) * 0.52;
                    let p3 = point(x1, hub_y);

                    let active_color = if merging {
                        success_color
                    } else {
                        primary_color
                    };

                    let y_for = |idx: usize| -> Pixels {
                        stack_top
                            + px(idx as f32 * (ADAPTER_CARD_HEIGHT + ADAPTER_CARD_GAP)
                                + ADAPTER_CARD_HEIGHT * 0.5)
                    };

                    // Paint disabled curves first so enabled paths render cleanly on top.
                    for (idx, line) in lines.iter().enumerate() {
                        if line.active {
                            continue;
                        }
                        let y0 = y_for(idx);
                        let p0 = point(x0, y0);
                        let p1 = point(x0 + handle, y0);
                        let p2 = point(x1 - handle, hub_y);
                        paint_bezier_stroke(window, p0, p1, p2, p3, 1.5, muted_color.opacity(0.24));
                        paint_filled_circle(window, p0, 3.0, 14, muted_color.opacity(0.38));
                    }

                    // Paint enabled curves with a soft halo and crisp adapter anchor dots.
                    for (idx, line) in lines.iter().enumerate() {
                        if !line.active {
                            continue;
                        }
                        let y0 = y_for(idx);
                        let p0 = point(x0, y0);
                        let p1 = point(x0 + handle, y0);
                        let p2 = point(x1 - handle, hub_y);
                        let halo_alpha = if line.has_traffic { 0.18 } else { 0.11 };
                        paint_bezier_stroke(
                            window,
                            p0,
                            p1,
                            p2,
                            p3,
                            6.5,
                            active_color.opacity(halo_alpha),
                        );
                        paint_bezier_stroke(
                            window,
                            p0,
                            p1,
                            p2,
                            p3,
                            2.25,
                            active_color.opacity(0.92),
                        );
                        paint_filled_circle(window, p0, 4.0, 16, active_color);
                        paint_filled_circle(window, p0, 1.75, 12, core_color);
                    }

                    // Hub convergence anchor on the left edge of the PC box.
                    if enabled > 0 {
                        paint_filled_circle(window, p3, 7.5, 18, active_color.opacity(0.22));
                        paint_filled_circle(window, p3, 4.5, 16, active_color);
                        paint_filled_circle(window, p3, 2.0, 12, core_color);
                    } else {
                        paint_filled_circle(window, p3, 4.0, 14, muted_color.opacity(0.4));
                    }
                },
            )
            .size_full(),
        )
}

#[allow(clippy::too_many_arguments)]
fn pc_hub_node(
    device_name: &str,
    enabled: usize,
    total: usize,
    combined: Option<(u64, u64)>,
    active_color: Hsla,
    width: f32,
    theme: &Palette,
) -> impl IntoElement {
    let trimmed = device_name.trim();
    let title = if trimmed.is_empty() {
        "This PC".to_owned()
    } else {
        trimmed.to_owned()
    };
    let subtitle = if title.eq_ignore_ascii_case("This PC") {
        "Local device"
    } else {
        "This PC"
    };

    let (hub_status, status_color) = match enabled {
        0 => ("No active adapters".to_owned(), theme.warning),
        1 => (format!("1 of {total} enabled"), theme.foreground),
        _ => (format!("Merging {enabled} of {total}"), theme.success),
    };

    let hub_border = if enabled > 0 {
        active_color.opacity(0.32)
    } else {
        theme.border
    };
    let brand_bg = if enabled > 0 {
        active_color.opacity(0.14)
    } else {
        theme.muted.opacity(0.55)
    };
    let brand_fg = if enabled > 0 {
        active_color
    } else {
        theme.muted_foreground
    };

    div()
        .flex()
        .flex_col()
        .justify_center()
        .flex_shrink_0()
        .w(px(width))
        .child(
            div()
                .debug_selector(|| "networks-pc-hub".into())
                .flex()
                .flex_col()
                .gap(px(14.))
                .w_full()
                .rounded(px(crate::ui::CARD_RADIUS))
                .bg(theme.card)
                .border_1()
                .border_color(hub_border)
                .p(px(16.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .size(px(40.))
                                .rounded(px(crate::ui::CONTROL_RADIUS))
                                .bg(brand_bg)
                                .child(adapter_icon_glyph("icons/brand.svg", 22., brand_fg)),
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
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(subtitle),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .debug_selector(|| "networks-hub-status".into())
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(status_color)
                                .child(hub_status),
                        )
                        .when_some(combined, |el, (bps, link)| {
                            el.child(
                                div()
                                    .debug_selector(|| "networks-combined".into())
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .rounded(px(crate::ui::CONTROL_RADIUS))
                                    .bg(theme.muted.opacity(0.6))
                                    .px(px(10.))
                                    .py(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if bps > 0 {
                                                theme.accent_text
                                            } else {
                                                theme.foreground
                                            })
                                            .child(if bps == 0 {
                                                "Idle".to_owned()
                                            } else {
                                                format!("{} total", format_speed(bps))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.muted_foreground)
                                            .child(format!("{} link", Adapter::format_speed(link))),
                                    ),
                            )
                        })
                        .when(combined.is_none(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(if enabled == 0 {
                                        "Turn on an adapter to connect."
                                    } else {
                                        "Enable another adapter to merge."
                                    }),
                            )
                        }),
                ),
        )
}

impl Render for NetworksPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let combined_bps = merging.then(|| {
            sorted
                .iter()
                .filter(|a| !is_disabled(a, disabled))
                .map(|a| throughput.get(a.id.as_str()).copied().unwrap_or_default())
                .fold(0u64, u64::saturating_add)
        });
        let combined_link = merging.then(|| {
            sorted
                .iter()
                .filter(|a| !is_disabled(a, disabled) && a.speed != u64::MAX)
                .map(|a| a.speed)
                .fold(0u64, u64::saturating_add)
        });
        let combined = combined_bps.zip(combined_link);

        let active_color = if merging {
            theme.success
        } else {
            theme.primary
        };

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
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(status),
                    )
                    .when(total > 0, |el| {
                        el.child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child("Choose connections for downloads and torrents."),
                        )
                    }),
            )
            .child(action_button(
                "refresh-adapters",
                icon_label("icons/refresh.svg", "Refresh"),
                false,
                theme,
                cx,
                |page, cx| page.refresh(cx),
            ));

        let mut content = page_frame("networks-scroll", theme)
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
                "No active network adapters found",
                "Connect to Wi-Fi, Ethernet, or USB tethering, then refresh.",
                theme,
            ));
        } else {
            let compact = window.viewport_size().width < px(860.);
            let connector_width = if compact { 76. } else { 144. };
            let hub_width = if compact { 228. } else { 268. };

            let lines: Vec<LinkLine> = sorted
                .iter()
                .map(|adapter| {
                    let active = !is_disabled(adapter, disabled);
                    let bps = throughput
                        .get(adapter.id.as_str())
                        .copied()
                        .unwrap_or_default();
                    LinkLine {
                        active,
                        has_traffic: active && bps > 0,
                    }
                })
                .collect();

            let adapter_nodes: Vec<_> = sorted
                .into_iter()
                .map(|adapter| {
                    let active = !is_disabled(&adapter, disabled);
                    let bps = throughput
                        .get(adapter.id.as_str())
                        .copied()
                        .unwrap_or_default();
                    adapter_node(
                        adapter,
                        active,
                        bps,
                        combined_bps,
                        active_color,
                        self.saving,
                        theme,
                        cx,
                    )
                })
                .collect();

            let topology = div()
                .debug_selector(|| "networks-topology".into())
                .flex()
                .flex_1()
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_center()
                .py(px(8.))
                .child(
                    div()
                        .flex()
                        .items_stretch()
                        .justify_center()
                        .w_full()
                        .max_w(px(900.))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .flex_1()
                                .min_w(px(272.))
                                .max_w(px(420.))
                                .gap(px(ADAPTER_CARD_GAP))
                                .children(adapter_nodes),
                        )
                        .child(connector_canvas(
                            lines,
                            enabled,
                            merging,
                            connector_width,
                            theme,
                        ))
                        .child(pc_hub_node(
                            &self.prefs.device_name,
                            enabled,
                            total,
                            combined,
                            active_color,
                            hub_width,
                            theme,
                        )),
                );

            content = content.child(topology);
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
    fn mindmap_layout_aligns_nodes_connectors_and_hub_across_sizes(cx: &mut gpui::TestAppContext) {
        let prefs = Prefs {
            device_name: "An unusually long desktop workstation hostname ".repeat(3),
            ..Default::default()
        };
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            adapters: vec![adapter("a", "wifi"), adapter("b", "ethernet")],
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
        });

        for (width, height, scale) in [(744., 466., 1.25), (760., 520., 1.25), (1180., 760., 1.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.simulate_scale_factor_change(scale);
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let first = cx.debug_bounds("adapter-node-b").unwrap();
            let second = cx.debug_bounds("adapter-node-a").unwrap();
            let connectors = cx.debug_bounds("networks-connectors").unwrap();
            let hub = cx.debug_bounds("networks-pc-hub").unwrap();
            let combined = cx.debug_bounds("networks-combined").unwrap();
            let rate = cx.debug_bounds("adapter-throughput-a").unwrap();
            let link = cx.debug_bounds("adapter-link-a").unwrap();
            let switch = cx.debug_bounds("switch-a").unwrap();

            // Adapters stack cleanly on the left without overlap.
            assert!(first.bottom() <= second.top());
            assert_eq!(first.left(), second.left());
            assert_eq!(first.right(), second.right());

            // Left column -> connector canvas -> PC hub flows left to right within viewport.
            assert!((first.right() - connectors.left()).abs() <= px(1.));
            assert!((connectors.right() - hub.left()).abs() <= px(1.));
            assert!(hub.right() <= px(width - 15.));

            // Topology is horizontally centered within the window at wide widths.
            let right_margin = px(width) - hub.right();
            assert!((first.left() - right_margin).abs() <= px(2.));

            // Hub is vertically centered with the connector canvas and holds combined totals.
            assert!((hub.center().y - connectors.center().y).abs() <= px(1.));
            assert!(combined.left() >= hub.left() && combined.right() <= hub.right());
            assert!(combined.top() >= hub.top() && combined.bottom() <= hub.bottom());

            // Adapter card internals stay inside the card with no overlap.
            assert!(rate.right() <= link.left());
            assert!(switch.right() <= second.right());
            assert!(switch.bottom() <= rate.top());
        }

        // Disabling one adapter hides combined totals while keeping the hub and switch visible.
        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push("b".into());
            assert_eq!(page.enabled_count(), 1);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-combined").is_none());
        assert!(cx.debug_bounds("networks-pc-hub").is_some());
        assert!(cx.debug_bounds("switch-b").is_some());

        // Disabling all adapters keeps the hub and status visible with no combined totals.
        page.update(cx, |page, cx| {
            page.prefs.disabled_adapters.push("a".into());
            assert_eq!(page.enabled_count(), 0);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-combined").is_none());
        assert!(cx.debug_bounds("networks-pc-hub").is_some());
        assert!(cx.debug_bounds("networks-hub-status").is_some());

        assert_eq!(traffic_label(256, Some(1024)), "256 B/s (25%)");
        assert_eq!(traffic_label(256, None), "256 B/s");
        assert_eq!(traffic_label(0, Some(0)), "Idle");
    }

    #[gpui::test]
    fn toggle_interaction_updates_enabled_count_and_totals(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            adapters: vec![adapter("a", "wifi"), adapter("b", "ethernet")],
            throughput: vec![],
            prefs: Prefs::default(),
            saving: false,
            error: None,
        });

        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-combined").is_some());

        // Click the switch inside adapter "a" to turn it off.
        let switch = cx.debug_bounds("switch-a").unwrap();
        let click_pos = point(switch.right() - px(20.), switch.center().y);
        cx.simulate_click(click_pos, gpui::Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.read_with(cx, |page, _| assert_eq!(page.enabled_count(), 1));
        assert!(cx.debug_bounds("networks-combined").is_none());

        // Click again to re-enable adapter "a".
        let switch = cx.debug_bounds("switch-a").unwrap();
        let click_pos = point(switch.right() - px(20.), switch.center().y);
        cx.simulate_click(click_pos, gpui::Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        page.read_with(cx, |page, _| assert_eq!(page.enabled_count(), 2));
        assert!(cx.debug_bounds("networks-combined").is_some());
    }

    #[gpui::test]
    fn handles_empty_single_and_many_adapters_cleanly(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| NetworksPage {
            adapters: vec![],
            throughput: vec![],
            prefs: Prefs::default(),
            saving: false,
            error: None,
        });

        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("networks-topology").is_none());
        assert!(cx.debug_bounds("networks-pc-hub").is_none());

        // Single adapter aligns horizontally with the PC hub center.
        page.update(cx, |page, cx| {
            page.adapters = vec![adapter("only", "wifi")];
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let single = cx.debug_bounds("adapter-node-only").unwrap();
        let hub = cx.debug_bounds("networks-pc-hub").unwrap();
        assert!((single.center().y - hub.center().y).abs() <= px(1.));
        assert!(cx.debug_bounds("networks-combined").is_none());

        // Six adapters keep their full card height without shrinking or overlapping.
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
            "adapter-node-eth",
            "adapter-node-tb",
            "adapter-node-wifi",
            "adapter-node-extra",
            "adapter-node-mob",
            "adapter-node-usb",
        ];
        let bounds: Vec<_> = selectors
            .iter()
            .map(|sel| cx.debug_bounds(sel).unwrap())
            .collect();
        assert!(bounds[0].top() >= px(0.));
        for card in &bounds {
            assert!((card.size.height - px(ADAPTER_CARD_HEIGHT)).abs() <= px(1.));
        }
        for pair in bounds.windows(2) {
            assert!(pair[0].bottom() <= pair[1].top());
        }
        let hub = cx.debug_bounds("networks-pc-hub").unwrap();
        let connectors = cx.debug_bounds("networks-connectors").unwrap();
        assert!((hub.center().y - connectors.center().y).abs() <= px(1.));
        assert!(cx.debug_bounds("networks-combined").is_some());
    }
}
