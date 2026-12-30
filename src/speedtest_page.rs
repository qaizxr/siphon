//! Speed Test page: internet speed test with synchronized speedometer dial,
//! smooth area sparklines, and scrollable history modal.

use std::path::PathBuf;

use gpui::{
    AnimationExt as _, AppContext as _, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathBuilder, Pixels, Point,
    Render, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, Window, canvas, div,
    point, prelude::FluentBuilder, px,
};
use gpui_component::{
    IndexPath,
    select::{Select, SelectItem, SelectState},
};
use serde::{Deserialize, Serialize};
use siphon_core::adapters::{self, Adapter};
use siphon_core::internet_speed::{InternetSpeedState, SpeedTestProgress, TestServer};
use siphon_core::prefs;

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, destructive_button, format_when, icon_label, muted, page_frame, start_button,
    stop_button, subscribe_events, window_action_button,
};

const SERVERS: [(TestServer, &str); 4] = [
    (TestServer::Cloudflare, "Cloudflare Edge"),
    (TestServer::London, "LibreSpeed London"),
    (TestServer::Amsterdam, "LibreSpeed Amsterdam"),
    (TestServer::Frankfurt, "LibreSpeed Frankfurt"),
];

const SCALE_STOPS: [f64; 9] = [0.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0];
const START_DEG: f32 = 135.0;
const SWEEP_DEG: f32 = 270.0;

#[derive(Clone)]
struct ServerOption(TestServer, &'static str);
impl SelectItem for ServerOption {
    type Value = TestServer;
    fn title(&self) -> SharedString {
        self.1.into()
    }
    fn value(&self) -> &TestServer {
        &self.0
    }
}

#[derive(Clone, Debug)]
struct AdapterOption(Option<Adapter>);

// Distinguish secondary IPv4 addresses that share the same physical adapter ID.
impl PartialEq for AdapterOption {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_ref().map(|a| (&a.id, &a.ip)) == other.0.as_ref().map(|a| (&a.id, &a.ip))
    }
}

impl SelectItem for AdapterOption {
    type Value = Self;

    fn title(&self) -> SharedString {
        self.0
            .as_ref()
            .map(adapter_label)
            .unwrap_or_else(|| "Auto".into())
            .into()
    }

    fn value(&self) -> &Self {
        self
    }

    fn render(&self, _: &mut Window, _: &mut gpui::App) -> impl IntoElement {
        let id = self
            .0
            .as_ref()
            .map_or_else(|| "auto".to_string(), |a| format!("{}-{}", a.id, a.ip));
        div()
            .id(SharedString::from(format!("speed-adapter-{id}")))
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().truncate().child(self.title()))
            .when_some(self.0.as_ref(), |el, a| {
                el.child(crate::ui::status_text(
                    a.ip.clone(),
                    palette().muted_foreground,
                ))
            })
    }
}

fn update_adapter_options(
    picker: &mut SelectState<Vec<AdapterOption>>,
    adapters: Vec<Adapter>,
    disabled: &[String],
    window: &mut Window,
    cx: &mut Context<SelectState<Vec<AdapterOption>>>,
) {
    let previous = picker.selected_value().cloned();
    let mut options = vec![AdapterOption(None)];
    options.extend(
        adapters
            .into_iter()
            .filter(|a| !adapters::is_disabled(a, disabled))
            .map(|a| AdapterOption(Some(a))),
    );
    // Keep a selection across DHCP changes when the adapter ID still maps to a
    // single address; exact (id, ip) matches are retained by set_items itself.
    let replacement = previous.as_ref().and_then(|prev| {
        let old = prev.0.as_ref()?;
        if options.iter().any(|option| option == prev) {
            return None;
        }
        let matches: Vec<usize> = options
            .iter()
            .enumerate()
            .filter_map(|(index, option)| {
                option
                    .0
                    .as_ref()
                    .is_some_and(|adapter| adapter.id == old.id)
                    .then_some(index)
            })
            .collect();
        if matches.len() == 1 {
            matches.first().copied()
        } else {
            None
        }
    });
    picker.set_items(options, window, cx);
    if picker.selected_value().is_none() {
        picker.set_selected_index(Some(IndexPath::new(replacement.unwrap_or(0))), window, cx);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRow {
    timestamp: u64,
    server: String,
    adapter_label: String,
    download_mbps: Option<f64>,
    upload_mbps: Option<f64>,
    ping_ms: Option<f64>,
    jitter_ms: Option<f64>,
}

fn history_path() -> PathBuf {
    prefs::storage_dir().join("speedtest-history.json")
}

fn load_history() -> Vec<HistoryRow> {
    let Ok(bytes) = std::fs::read(history_path()) else {
        return Vec::new();
    };
    let mut rows: Vec<HistoryRow> = serde_json::from_slice(&bytes).unwrap_or_default();
    rows.truncate(50);
    rows
}

fn save_history(history: &[HistoryRow]) {
    // Simulated completions in GPUI tests must not modify the user’s history.
    if cfg!(test) {
        return;
    }
    if let Ok(payload) = serde_json::to_vec_pretty(history) {
        let _ = std::fs::write(history_path(), payload);
    }
}

fn adapter_label(adapter: &Adapter) -> String {
    let kind = match adapter.kind.as_str() {
        "wifi" => "Wi-Fi",
        "mobile" => "Mobile",
        "thunderbolt" => "Thunderbolt",
        "ethernet" => "Ethernet",
        "usb" => "USB",
        _ => "Network",
    };
    if adapter.name.eq_ignore_ascii_case(kind) {
        kind.to_string()
    } else {
        format!("{kind} ({})", adapter.name)
    }
}

fn value_to_fraction(mbps: f64) -> f32 {
    if !mbps.is_finite() || mbps <= 0.0 {
        return 0.0;
    }
    let last = SCALE_STOPS[SCALE_STOPS.len() - 1];
    if mbps >= last {
        return 1.0;
    }
    for index in 0..SCALE_STOPS.len() - 1 {
        let (a, b) = (SCALE_STOPS[index], SCALE_STOPS[index + 1]);
        if mbps >= a && mbps <= b {
            return ((index as f64 + (mbps - a) / (b - a)) / (SCALE_STOPS.len() - 1) as f64) as f32;
        }
    }
    0.0
}

fn fmt_mbps(value: Option<f64>) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) if value >= 100.0 => format!("{value:.0}"),
        Some(value) => format!("{value:.1}"),
        None => "—".into(),
    }
}

fn fmt_ms(value: Option<f64>) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) => format!("{value:.0}"),
        None => "—".into(),
    }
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

pub struct SpeedTestPage {
    state: InternetSpeedState,
    progress: SpeedTestProgress,
    window: gpui::AnyWindowHandle,
    adapter_picker: Entity<SelectState<Vec<AdapterOption>>>,
    run_server: TestServer,
    server_picker: Entity<SelectState<Vec<ServerOption>>>,
    active_run: Option<u64>,
    ping_series: Vec<f64>,
    jitter_series: Vec<f64>,
    download_series: Vec<f64>,
    upload_series: Vec<f64>,
    history: Vec<HistoryRow>,
    history_open: bool,
    confirm_clear_history: bool,
    history_focus: FocusHandle,
    error: Option<SharedString>,
}

impl SpeedTestPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let selected = SERVERS
            .iter()
            .position(|(server, _)| *server == TestServer::default())
            .map(IndexPath::new);
        let adapter_picker = cx.new(|cx| {
            SelectState::new(
                vec![AdapterOption(None)],
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });
        let server_picker = cx.new(|cx| {
            SelectState::new(
                SERVERS
                    .into_iter()
                    .map(|(server, name)| ServerOption(server, name))
                    .collect::<Vec<_>>(),
                selected,
                window,
                cx,
            )
        });
        subscribe_events(cx, &["speedtest-progress"], |page, payload, cx| {
            if let Ok(progress) = serde_json::from_value::<SpeedTestProgress>(payload) {
                page.apply_progress(progress);
                cx.notify();
            } else if let Some(progress) = page.state.latest_progress() {
                page.apply_progress(progress);
                cx.notify();
            }
        });
        subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            page.refresh_adapters(cx);
        });
        subscribe_events(cx, &["adapters-updated"], |page, _payload, cx| {
            page.refresh_adapters(cx);
        });
        let history_focus = cx.focus_handle();
        let page = Self {
            state: InternetSpeedState::default(),
            progress: SpeedTestProgress::default(),
            window: window.window_handle(),
            adapter_picker,
            run_server: TestServer::default(),
            server_picker,
            active_run: None,
            ping_series: Vec::new(),
            jitter_series: Vec::new(),
            download_series: Vec::new(),
            upload_series: Vec::new(),
            history: load_history(),
            history_open: false,
            confirm_clear_history: false,
            history_focus,
            error: None,
        };
        page.refresh_adapters(cx);
        page
    }

    pub fn refresh_adapters(&self, cx: &mut Context<Self>) {
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let adapters = cx
                .background_executor()
                .spawn(async { adapters::list().unwrap_or_default() })
                .await;
            let _ = window.update(cx, |_, window, cx| {
                if let Some(page) = this.upgrade() {
                    let picker = page.read(cx).adapter_picker.clone();
                    let disabled = prefs::snapshot().disabled_adapters;
                    picker.update(cx, |picker, cx| {
                        update_adapter_options(picker, adapters, &disabled, window, cx)
                    });
                }
            });
        })
        .detach();
    }

    fn running(&self) -> bool {
        self.active_run.is_some()
    }

    fn apply_progress(&mut self, mut progress: SpeedTestProgress) {
        if self.active_run != Some(progress.run_id) {
            return;
        }
        match progress.phase.as_str() {
            "ping" => {
                if let Some(ping) = progress.ping_ms {
                    self.ping_series.push(ping);
                }
                if let Some(jitter) = progress.jitter_ms {
                    self.jitter_series.push(jitter);
                }
            }
            "download" => {
                let sample = progress.download_mbps.unwrap_or(progress.current_mbps);
                self.download_series.push(sample);
            }
            "upload" => {
                let sample = progress.upload_mbps.unwrap_or(progress.current_mbps);
                self.upload_series.push(sample);
            }
            "done" => {
                self.active_run = None;
                let row = HistoryRow {
                    timestamp: progress.timestamp,
                    server: self.server_label().to_string(),
                    adapter_label: progress.adapter_label.clone(),
                    download_mbps: progress.download_mbps,
                    upload_mbps: progress.upload_mbps,
                    ping_ms: progress.ping_ms,
                    jitter_ms: progress.jitter_ms,
                };
                self.history
                    .retain(|entry| entry.timestamp != row.timestamp);
                self.history.insert(0, row);
                self.history.truncate(50);
                save_history(&self.history);
            }
            "cancelled" => {
                self.active_run = None;
                progress.ping_ms = progress.ping_ms.or(self.progress.ping_ms);
                progress.jitter_ms = progress.jitter_ms.or(self.progress.jitter_ms);
                progress.download_mbps = progress.download_mbps.or(self.progress.download_mbps);
                progress.upload_mbps = progress.upload_mbps.or(self.progress.upload_mbps);
            }
            "error" => {
                self.active_run = None;
                progress.ping_ms = progress.ping_ms.or(self.progress.ping_ms);
                progress.jitter_ms = progress.jitter_ms.or(self.progress.jitter_ms);
                progress.download_mbps = progress.download_mbps.or(self.progress.download_mbps);
                progress.upload_mbps = progress.upload_mbps.or(self.progress.upload_mbps);
                self.error = progress
                    .error
                    .clone()
                    .map(Into::into)
                    .or_else(|| Some("Speed test failed".into()));
            }
            _ => {}
        }
        self.progress = progress;
    }

    fn server_label(&self) -> &'static str {
        SERVERS
            .iter()
            .find(|(server, _)| *server == self.run_server)
            .map(|(_, label)| *label)
            .unwrap_or("Cloudflare Edge")
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let disabled = prefs::snapshot().disabled_adapters;
        let adapter = self
            .adapter_picker
            .read(cx)
            .selected_value()
            .and_then(|choice| choice.0.as_ref())
            .filter(|adapter| !adapters::is_disabled(adapter, &disabled))
            .cloned();
        let label = adapter
            .as_ref()
            .map(adapter_label)
            .unwrap_or_else(|| "Auto".into());
        let local_ip = adapter.map(|adapter| adapter.ip);
        let server = self
            .server_picker
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or_default();
        self.run_server = server;

        self.error = None;
        self.active_run = None;
        self.progress = SpeedTestProgress::default();
        self.ping_series.clear();
        self.jitter_series.clear();
        self.download_series.clear();
        self.upload_series.clear();

        match self.state.start(local_ip, Some(label), server) {
            Ok(run_id) => {
                self.active_run = Some(run_id);
                self.progress.run_id = run_id;
            }
            Err(err) => self.error = Some(err.into()),
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.state.cancel();
        self.active_run = None;
        self.progress.phase = "cancelled".into();
        cx.notify();
    }

    fn phase(&self) -> &'static str {
        match self.progress.phase.as_str() {
            "ping" => "ping",
            "download" => "download",
            "upload" => "upload",
            "done" => "done",
            "cancelled" => "cancelled",
            "error" => "error",
            _ => "idle",
        }
    }

    /// Single source of truth for both the speedometer and the Download card.
    fn displayed_download(&self) -> Option<f64> {
        if self.phase() == "download" {
            self.progress
                .download_mbps
                .or(Some(self.progress.current_mbps))
        } else {
            self.progress.download_mbps
        }
    }

    /// Single source of truth for both the speedometer and the Upload card.
    fn displayed_upload(&self) -> Option<f64> {
        if self.phase() == "upload" {
            self.progress
                .upload_mbps
                .or(Some(self.progress.current_mbps))
        } else {
            self.progress.upload_mbps
        }
    }

    fn gauge_caption(&self, theme: &Palette) -> (&'static str, Option<&'static str>, Hsla) {
        match self.phase() {
            "upload" => ("Upload", Some("icons/up.svg"), theme.chart_3),
            "ping" => ("Ping", Some("visuals/latency.svg"), theme.chart_1),
            "error" => ("Failed", None, theme.destructive),
            "cancelled" => ("Cancelled", None, theme.muted_foreground),
            _ => ("Download", Some("icons/down.svg"), theme.accent_text),
        }
    }

    fn gauge_value(&self) -> (String, &'static str, Option<&'static str>) {
        match self.phase() {
            "ping" => (fmt_ms(self.progress.ping_ms), "ms", Some("Ping")),
            "download" => (
                fmt_mbps(self.displayed_download()),
                "Mbps",
                Some("Download"),
            ),
            "upload" => (fmt_mbps(self.displayed_upload()), "Mbps", Some("Upload")),
            "done" => (
                fmt_mbps(self.displayed_download()),
                "Mbps",
                Some("Download"),
            ),
            "error" => ("—".to_string(), "Mbps", Some("Failed")),
            "cancelled" => ("—".to_string(), "Mbps", Some("Cancelled")),
            _ => ("0.0".to_string(), "Mbps", Some("Download")),
        }
    }

    fn gauge_fraction(&self) -> f32 {
        match self.phase() {
            "ping" => self.progress.progress.clamp(0.0, 1.0) as f32,
            "download" | "done" => value_to_fraction(self.displayed_download().unwrap_or(0.0)),
            "upload" => value_to_fraction(self.displayed_upload().unwrap_or(0.0)),
            _ => 0.0,
        }
    }

    fn connection_line(
        &self,
        adapter_icon: &'static str,
        adapter: &str,
        server: &str,
        theme: &Palette,
        height: f32,
    ) -> impl IntoElement + use<> {
        div()
            .debug_selector(|| "speedtest-connection".into())
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .h(px(height))
            .min_w_0()
            .text_size(px(13.5))
            .line_height(px(19.))
            .text_color(theme.muted_foreground)
            .child(
                gpui::svg()
                    .path(adapter_icon)
                    .size(px(17.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(div().min_w_0().truncate().child(adapter.to_string()))
            .child(div().flex_shrink_0().child("·"))
            .child(div().min_w_0().truncate().child(server.to_string()))
    }

    fn gauge(
        &self,
        radius: f32,
        action_gap: f32,
        action_height: f32,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let fraction = self.gauge_fraction();
        let (value, unit, _) = self.gauge_value();
        let (caption, caption_icon, caption_color) = self.gauge_caption(theme);
        let running = self.running();
        let phase = self.phase();

        let dial_width = radius * 2. + 88.;
        let dial_height = radius * 2. + 48.;
        let center = radius + 44.;
        let value_size = (radius * 60. / 126.).clamp(34., 60.);
        let value_line = value_size * 1.15;
        let stack_height = 19. + value_line + 19.;
        let stack_top = center - stack_height * (51. / 107.);
        let tick_color = theme.muted_foreground;
        let track_color = theme.progress_track;

        let dial = if let Some(error) = self.error.clone() {
            div()
                .debug_selector(|| "speedtest-dial".into())
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(dial_width))
                .h(px(dial_height))
                .child(
                    div()
                        .max_w(px(520.))
                        .child(crate::ui::error_line(error, theme)),
                )
        } else {
            let dial_canvas = div().absolute().size_full().with_spring(
                "speedtest-dial-spring",
                SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(fraction),
                move |el, animated_fraction| {
                    let fraction = animated_fraction.clamp(0.0, 1.0);
                    el.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let c = bounds.origin + point(px(center), px(center));

                                // Graduated outer scale.
                                for i in 0..=60 {
                                    let major = i % 5 == 0;
                                    let angle = START_DEG + SWEEP_DEG * i as f32 / 60.;
                                    let inner = radius + 20. - if major { 10. } else { 5. };
                                    let outer = radius + 20.;
                                    let mut tick =
                                        PathBuilder::stroke(px(if major { 1.8 } else { 1.1 }));
                                    tick.move_to(arc_point(c, inner, angle));
                                    tick.line_to(arc_point(c, outer, angle));
                                    if let Ok(path) = tick.build() {
                                        window.paint_path(
                                            path,
                                            tick_color.opacity(if major { 0.85 } else { 0.36 }),
                                        );
                                    }
                                }

                                // 270-degree track arc with round caps.
                                let mut track = PathBuilder::stroke(px(12.));
                                for step in 0..=120 {
                                    let angle = START_DEG + SWEEP_DEG * step as f32 / 120.;
                                    let p = arc_point(c, radius, angle);
                                    if step == 0 {
                                        track.move_to(p);
                                    } else {
                                        track.line_to(p);
                                    }
                                }
                                if let Ok(path) = track.build() {
                                    window.paint_path(path, track_color);
                                }
                                paint_filled_circle(
                                    window,
                                    arc_point(c, radius, START_DEG),
                                    6.,
                                    24,
                                    track_color,
                                );
                                paint_filled_circle(
                                    window,
                                    arc_point(c, radius, START_DEG + SWEEP_DEG),
                                    6.,
                                    24,
                                    track_color,
                                );

                                // Active arc follows the horizontal blue-to-cyan gradient.
                                paint_gradient_arc(window, c, radius, fraction);
                            },
                        )
                        .size_full(),
                    )
                },
            );

            let stack = div()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .top(px(stack_top))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .h(px(19.))
                        .text_size(px(14.))
                        .line_height(px(19.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(caption_color)
                        .when_some(caption_icon, |row, icon| {
                            row.child(
                                gpui::svg()
                                    .path(icon)
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .text_color(caption_color),
                            )
                        })
                        .child(caption),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(value_size))
                        .line_height(px(value_line))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(19.))
                        .text_color(theme.muted_foreground)
                        .child(unit),
                );

            div()
                .debug_selector(|| "speedtest-dial".into())
                .relative()
                .flex_shrink_0()
                .w(px(dial_width))
                .h(px(dial_height))
                .child(dial_canvas)
                .child(stack)
        };

        let action = div()
            .debug_selector(|| "speedtest-action".into())
            .flex()
            .items_center()
            .justify_center()
            .h(px(action_height))
            .child(if running {
                stop_button(
                    "speedtest-stop",
                    icon_label("icons/stop-circle.svg", "Stop test"),
                    theme,
                    cx,
                    |page, cx| page.stop(cx),
                )
                .min_w(px(152.))
                .h(px(action_height))
                .px(px(16.))
                .into_any_element()
            } else {
                start_button(
                    "speedtest-start",
                    if phase == "idle" {
                        icon_label("icons/resume.svg", "Start speed test")
                    } else {
                        icon_label("icons/refresh.svg", "Run test again")
                    },
                    theme,
                    cx,
                    |page, cx| page.start(cx),
                )
                .min_w(px(152.))
                .h(px(action_height))
                .px(px(16.))
                .into_any_element()
            });

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(action_gap))
            .child(dial)
            .child(action)
    }

    fn metric_cell(
        &self,
        title: &'static str,
        value: String,
        unit: &'static str,
        value_size: f32,
        theme: &Palette,
    ) -> impl IntoElement + use<> {
        let placeholder = value == "—";
        let label_size = (value_size * 0.56).clamp(12.5, 14.);

        div()
            .debug_selector(|| format!("speedtest-{title}"))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .min_w_0()
            .when(title != "Upload", |el| {
                el.border_l_1().border_color(theme.border)
            })
            .child(
                div()
                    .text_size(px(label_size))
                    .line_height(px(label_size * 1.36))
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(value_size))
                            .line_height(px(value_size * 1.18))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if placeholder {
                                theme.muted_foreground
                            } else {
                                theme.foreground
                            })
                            .child(value),
                    )
                    .child(
                        div()
                            .text_size(px(label_size))
                            .line_height(px(label_size * 1.36))
                            .text_color(theme.muted_foreground)
                            .child(unit),
                    ),
            )
    }

    fn history_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.history.len();
        crate::ui::modal_card(theme)
            .id("speedtest-history-card")
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(760.))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.85))
            .child(crate::ui::modal_header(
                "close-speed-history",
                "Speed test history",
                (count > 0).then(|| format!("{count} runs")),
                theme,
                cx,
                |page, _, cx| {
                    page.history_open = false;
                    page.confirm_clear_history = false;
                    cx.notify();
                },
            ))
            .when(self.history.is_empty(), |el| {
                el.child(crate::ui::empty_state(
                    "No completed tests yet",
                    "Finish a speed test and its results will appear here.",
                    theme,
                ))
            })
            .when(!self.history.is_empty(), |el| {
                el.child(
                    div()
                        .id("speedtest-history-rows")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(crate::ui::item_list(
                            theme,
                            self.history.iter().map(|row| {
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .flex_wrap()
                                    .px(px(8.))
                                    .py(px(8.))
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .child(
                                        div()
                                            .flex()
                                            .min_w_0()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(row.server.clone()),
                                            )
                                            .child(muted(
                                                format!(
                                                    "{} · {}",
                                                    format_when(row.timestamp),
                                                    row.adapter_label
                                                ),
                                                12.,
                                                theme,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(16.))
                                            .text_size(px(12.))
                                            .child(reading_text(
                                                "Down",
                                                format!("{} Mbps", fmt_mbps(row.download_mbps)),
                                                theme.accent_text,
                                            ))
                                            .child(reading_text(
                                                "Up",
                                                format!("{} Mbps", fmt_mbps(row.upload_mbps)),
                                                theme.success,
                                            ))
                                            .child(reading_text(
                                                "Ping",
                                                format!("{} ms", fmt_ms(row.ping_ms)),
                                                theme.chart_1,
                                            ))
                                            .child(reading_text(
                                                "Jitter",
                                                format!("{} ms", fmt_ms(row.jitter_ms)),
                                                theme.warning,
                                            )),
                                    )
                                    .into_any_element()
                            }),
                        )),
                )
                .child(
                    crate::ui::modal_footer(theme).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(!self.confirm_clear_history, |el| {
                                el.child(
                                    stop_button(
                                        "clear-speed-history",
                                        icon_label("icons/delete.svg", "Clear history"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_history = true;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "clear-speed-history".into()),
                                )
                            })
                            .when(self.confirm_clear_history, |el| {
                                el.child(
                                    action_button(
                                        "cancel-clear-speed-history",
                                        "Cancel",
                                        false,
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.confirm_clear_history = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "cancel-clear-speed-history".into()),
                                )
                                .child(
                                    destructive_button(
                                        "confirm-clear-speed-history",
                                        icon_label("icons/delete.svg", "Clear history"),
                                        theme,
                                        cx,
                                        |page, cx| {
                                            page.history.clear();
                                            save_history(&page.history);
                                            page.confirm_clear_history = false;
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "confirm-clear-speed-history".into()),
                                )
                            }),
                    ),
                )
            })
    }
}

fn arc_point(center: Point<Pixels>, radius: f32, degrees: f32) -> Point<Pixels> {
    let angle = degrees.to_radians();
    center + point(px(radius * angle.cos()), px(radius * angle.sin()))
}

fn dial_gradient_color(angle: f32) -> Hsla {
    let t = ((angle.cos() + 1.0) / 2.0).clamp(0.0, 1.0);
    let start = gpui::rgb(0x1f80fc);
    let end = gpui::rgb(0x5bd3ef);
    gpui::Rgba {
        r: start.r + (end.r - start.r) * t,
        g: start.g + (end.g - start.g) * t,
        b: start.b + (end.b - start.b) * t,
        a: 1.0,
    }
    .into()
}

fn paint_gradient_arc(window: &mut Window, center: Point<Pixels>, radius: f32, fraction: f32) {
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction <= 0.0 {
        return;
    }
    let sweep = SWEEP_DEG * fraction;
    let steps = ((sweep / 1.5).ceil() as usize).max(8);
    let half = 6.0_f32;
    let inner = radius - half;
    let outer = radius + half;
    let total = sweep.to_radians();
    let start = START_DEG.to_radians();
    let overlap = total / steps as f32 * 0.18;
    for i in 0..steps {
        let a0 = start + total * i as f32 / steps as f32;
        let a1 = start + total * (i + 1) as f32 / steps as f32;
        let mid = (a0 + a1) / 2.;
        let color = dial_gradient_color(mid);
        let b0 = if i == 0 { a0 } else { a0 - overlap };
        let b1 = if i + 1 == steps { a1 } else { a1 + overlap };
        let (c0, s0) = (b0.cos(), b0.sin());
        let (c1, s1) = (b1.cos(), b1.sin());
        let mut quad = PathBuilder::fill();
        quad.move_to(center + point(px(inner * c0), px(inner * s0)));
        quad.line_to(center + point(px(outer * c0), px(outer * s0)));
        quad.line_to(center + point(px(outer * c1), px(outer * s1)));
        quad.line_to(center + point(px(inner * c1), px(inner * s1)));
        quad.close();
        if let Ok(path) = quad.build() {
            window.paint_path(path, color);
        }
    }
    let end = start + total;
    paint_filled_circle(
        window,
        center + point(px(radius * start.cos()), px(radius * start.sin())),
        half,
        24,
        dial_gradient_color(start),
    );
    paint_filled_circle(
        window,
        center + point(px(radius * end.cos()), px(radius * end.sin())),
        half,
        24,
        dial_gradient_color(end),
    );
}

fn reading_text(label: &'static str, value: String, color: Hsla) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(1.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(value),
        )
}

impl Render for SpeedTestPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let upload = self.displayed_upload();
        let ping = self.progress.ping_ms;
        let jitter = self.progress.jitter_ms;
        let history_open = self.history_open;

        let width = f32::from(crate::shell::workspace_width(window, cx));
        let height = f32::from(window.viewport_size().height);
        let tall = height >= 640.;
        let roomy = height >= 720. && width >= 700.;
        let field_height = if roomy { 36. } else { 34. };
        let (
            controls_gap,
            meter_top_gap,
            connection_height,
            dial_gap,
            action_gap,
            action_height,
            meter_bottom,
            metrics_height,
            metrics_value,
            header_gap,
            bottom_pad,
            top_pad,
        ) = if roomy {
            (12., 12., 20., 16., 16., 36., 28., 90., 25., 4., 16., 0.)
        } else if tall {
            (10., 10., 18., 12., 12., 34., 14., 74., 23., 8., 16., 0.)
        } else {
            (8., 8., 18., 8., 8., 32., 10., 66., 21., 8., 16., 12.)
        };
        let header_height = if tall { 60. + header_gap } else { 0. };
        let non_dial = top_pad
            + header_height
            + field_height
            + controls_gap
            + meter_top_gap
            + connection_height
            + dial_gap
            + action_gap
            + action_height
            + meter_bottom
            + metrics_height
            + bottom_pad;
        let radius = ((height - 52. - non_dial - 48.) / 2.).clamp(84., 126.);

        let selected_adapter = self
            .adapter_picker
            .read(cx)
            .selected_value()
            .and_then(|choice| choice.0.as_ref());
        let adapter_icon = match selected_adapter.map(|a| a.kind.as_str()) {
            Some("wifi") => "icons/wifi.svg",
            Some("ethernet") => "icons/ethernet.svg",
            Some("thunderbolt") => "icons/thunderbolt.svg",
            Some("mobile") => "icons/mobile.svg",
            _ => "icons/networks.svg",
        };
        let adapter_name = selected_adapter
            .map(adapter_label)
            .unwrap_or_else(|| "Auto".into());
        let server_name = self
            .server_picker
            .read(cx)
            .selected_value()
            .and_then(|server| {
                SERVERS
                    .iter()
                    .find(|(candidate, _)| candidate == server)
                    .map(|(_, label)| *label)
            })
            .unwrap_or("Cloudflare Edge");

        let controls = div()
            .debug_selector(|| "speedtest-controls".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(12.))
            .h(px(field_height))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_1()
                    .min_w_0()
                    .max_w(px(340.))
                    .child(crate::ui::status_text("Adapter", theme.muted_foreground))
                    .child(
                        div()
                            .debug_selector(|| "speedtest-adapter-picker".into())
                            .flex_1()
                            .min_w_0()
                            .h(px(field_height))
                            .child(
                                Select::new(&self.adapter_picker)
                                    .id("test-adapter")
                                    .icon(
                                        gpui_component::Icon::empty()
                                            .path("icons/chevron-down.svg"),
                                    )
                                    .accessibility_label("Test adapter")
                                    .disabled(self.running())
                                    .menu_width(px(360.))
                                    .bg(theme.muted)
                                    .border_color(theme.border)
                                    .rounded(px(crate::ui::CONTROL_RADIUS))
                                    .h(px(field_height))
                                    .w_full(),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_shrink_0()
                    .child(crate::ui::status_text("Server", theme.muted_foreground))
                    .child(
                        div()
                            .debug_selector(|| "speedtest-server-picker".into())
                            .w(px(216.))
                            .h(px(field_height))
                            .child(
                                Select::new(&self.server_picker)
                                    .id("test-server")
                                    .icon(
                                        gpui_component::Icon::empty()
                                            .path("icons/chevron-down.svg"),
                                    )
                                    .accessibility_label("Test server")
                                    .disabled(self.running())
                                    .bg(theme.muted)
                                    .border_color(theme.border)
                                    .rounded(px(crate::ui::CONTROL_RADIUS))
                                    .h(px(field_height))
                                    .w_full(),
                            ),
                    ),
            )
            .child(
                window_action_button(
                    "toggle-speed-history",
                    icon_label("visuals/history.svg", "History"),
                    false,
                    theme,
                    cx,
                    |page, window, cx| {
                        page.history_open = !page.history_open;
                        page.confirm_clear_history = false;
                        if page.history_open {
                            page.history_focus.focus(window, cx);
                        }
                        cx.notify();
                    },
                )
                .debug_selector(|| "speedtest-history".into())
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("View past speed test results")
                        .build(window, cx)
                })
                .ml_auto()
                .h(px(field_height))
                .tab_index(0),
            );

        let header = crate::ui::page_header_row(
            "Speed Test",
            "",
            window_action_button(
                "speedtest-networks",
                icon_label("icons/networks.svg", "Networks"),
                false,
                theme,
                cx,
                |_page, window, cx| {
                    window.dispatch_action(Box::new(crate::shell::NavigateNetworks), cx);
                },
            )
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Open Networks to manage active adapters")
                    .build(window, cx)
            })
            .debug_selector(|| "speedtest-networks".into()),
            theme,
        );

        let metrics_bar = crate::ui::group_frame(theme)
            .debug_selector(|| "speedtest-metrics".into())
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .flex_shrink_0()
            .h(px(metrics_height))
            .child(self.metric_cell("Upload", fmt_mbps(upload), "Mbps", metrics_value, theme))
            .child(self.metric_cell("Ping", fmt_ms(ping), "ms", metrics_value, theme))
            .child(self.metric_cell("Jitter", fmt_ms(jitter), "ms", metrics_value, theme));

        let gauge = self.gauge(radius, action_gap, action_height, theme, cx);
        let connection = self.connection_line(
            adapter_icon,
            &adapter_name,
            server_name,
            theme,
            connection_height,
        );

        let frame = page_frame("speedtest-scroll", theme)
            .size_full()
            .bg(theme.background)
            .p(px(16.))
            .pt(px(top_pad))
            .px(crate::ui::page_inset(window, cx))
            .pb(px(bottom_pad))
            .gap(px(0.))
            .text_color(theme.foreground)
            .text_size(px(12.))
            .tab_group()
            .when(tall, |el| el.child(header).child(div().h(px(header_gap))))
            .child(controls)
            .child(div().h(px(controls_gap + meter_top_gap)))
            .child(connection)
            .child(div().h(px(dial_gap)))
            .child(gauge)
            .child(div().h(px(meter_bottom)))
            .child(metrics_bar);

        let scroll = crate::ui::with_scrollbar(frame, window, cx);

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .tab_group()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(12.))
            .child(scroll)
            .when(history_open, |el| {
                el.child(crate::ui::fade_in_modal(
                    "fade-speedtest-history",
                    crate::ui::modal_overlay("speedtest-history-backdrop")
                        .track_focus(&self.history_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                page.history_open = false;
                                page.confirm_clear_history = false;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.history_open = false;
                            page.confirm_clear_history = false;
                            cx.notify();
                        }))
                        .child(self.history_card(theme, cx)),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    struct Workspace(Entity<SpeedTestPage>);

    impl Render for Workspace {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .pt(px(44.))
                .px(px(8.))
                .pb(px(8.))
                .font_family(crate::fonts::FAMILY)
                .child(self.0.clone())
        }
    }

    #[gpui::test]
    fn controls_dial_and_results_fit_the_inset_workspace(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::fonts::load(cx);
            crate::theme::sync_component_theme(cx);
        });
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace(cx.new(|cx| SpeedTestPage::new(window, cx))));
        let page = workspace.read_with(cx, |workspace, _| workspace.0.clone());
        for (width, height, scale) in [
            (760., 520., 1.),
            (760., 520., 1.25),
            (920., 650., 1.25),
            (1440., 900., 1.),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.simulate_scale_factor_change(scale);
            for running in [false, true] {
                page.update(cx, |page, cx| {
                    page.active_run = running.then_some(1);
                    page.progress.phase = if running { "upload" } else { "done" }.into();
                    page.progress.upload_mbps = Some(1250.);
                    page.progress.download_mbps = Some(4200.);
                    page.progress.ping_ms = Some(10.);
                    page.progress.jitter_ms = Some(2.);
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let adapter = cx.debug_bounds("speedtest-adapter-picker").unwrap();
                let server = cx.debug_bounds("speedtest-server-picker").unwrap();
                let history = cx.debug_bounds("speedtest-history").unwrap();
                let dial = cx.debug_bounds("speedtest-dial").unwrap();
                let action = cx.debug_bounds("speedtest-action").unwrap();
                let metrics = cx.debug_bounds("speedtest-metrics").unwrap();
                assert!(
                    adapter.left() >= px(24.) && adapter.size.width >= px(150.),
                    "{adapter:?}"
                );
                assert!(adapter.right() < server.left() && server.right() < history.left());
                assert!(history.right() <= px(width - 23.) && history.bottom() < dial.top());
                assert!(
                    dial.bottom() < action.top() && action.size.height >= px(28.),
                    "{dial:?}, {action:?}"
                );
                assert!(action.bottom() < metrics.top(), "{action:?}, {metrics:?}");
                assert!(metrics.bottom() <= px(height - 23.), "{metrics:?}");
                let quads = cx.update(|window, _| window.painted_quads());
                let mut previous_right: Option<Pixels> = None;
                for selector in ["speedtest-Upload", "speedtest-Ping", "speedtest-Jitter"] {
                    let cell = cx.debug_bounds(selector).unwrap();
                    assert!(
                        cell.size.width >= px(150.) && cell.size.height >= px(40.),
                        "{cell:?}"
                    );
                    assert!(cell.left() >= metrics.left() && cell.right() <= metrics.right());
                    if let Some(right) = previous_right {
                        assert!((cell.left() - right).abs() < px(0.01));
                        assert!(
                            quads.iter().any(|q| q.background == palette().border.into()
                                && (q.content_mask.bounds.left().0
                                    - f32::from(cell.left()) * scale)
                                    .abs()
                                    < 1.
                                && q.content_mask.bounds.size.width.0 == scale.round()
                                && q.content_mask.bounds.size.height.0
                                    >= f32::from(cell.size.height) * scale - 1.),
                            "missing divider at {selector} at scale {scale}"
                        );
                    }
                    previous_right = Some(cell.right());
                }
            }
        }
        let history = cx.debug_bounds("speedtest-history").unwrap();
        cx.simulate_click(history.center(), Default::default());
        assert!(page.read_with(cx, |page, _| page.history_open));
        cx.simulate_keystrokes("escape");
        assert!(!page.read_with(cx, |page, _| page.history_open));
    }

    #[gpui::test]
    fn adapter_selection_tracks_address_changes_and_exclusions(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (page, cx) = cx.add_window_view(SpeedTestPage::new);
        let picker = page.read_with(cx, |page, _| page.adapter_picker.clone());
        picker.update_in(cx, |picker, window, cx| {
            let mut adapter = Adapter {
                id: "adapter".into(),
                name: "Wi-Fi".into(),
                ip: "10.0.0.2".into(),
                prefix: 24,
                speed: 0,
                speed_label: "Unknown".into(),
                kind: "wifi".into(),
                broadcast: "10.0.0.255".into(),
            };
            update_adapter_options(picker, vec![adapter.clone()], &[], window, cx);
            picker.set_selected_index(Some(IndexPath::new(1)), window, cx);
            adapter.ip = "10.0.0.3".into();
            update_adapter_options(picker, vec![adapter.clone()], &[], window, cx);
            assert_eq!(
                picker.selected_value().unwrap().0.as_ref().unwrap().ip,
                adapter.ip
            );
            let disabled = vec![adapter.ip.clone()];
            update_adapter_options(picker, vec![adapter], &disabled, window, cx);
            assert!(picker.selected_value().unwrap().0.is_none());
        });
    }

    #[test]
    fn adapter_option_compares_id_and_ip() {
        let primary = Adapter {
            id: "luid:1".into(),
            name: "Ethernet".into(),
            ip: "10.0.0.2".into(),
            prefix: 24,
            speed: 0,
            speed_label: "Unknown".into(),
            kind: "ethernet".into(),
            broadcast: "10.0.0.255".into(),
        };
        let mut secondary = primary.clone();
        secondary.ip = "10.0.0.3".into();
        assert_ne!(
            AdapterOption(Some(primary.clone())),
            AdapterOption(Some(secondary))
        );
        assert_eq!(
            AdapterOption(Some(primary.clone())),
            AdapterOption(Some(primary))
        );
    }

    #[gpui::test]
    fn secondary_ipv4_on_same_adapter_is_individually_selectable(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (page, cx) = cx.add_window_view(SpeedTestPage::new);
        let picker = page.read_with(cx, |page, _| page.adapter_picker.clone());
        picker.update_in(cx, |picker, window, cx| {
            let primary = Adapter {
                id: "luid:1".into(),
                name: "Ethernet".into(),
                ip: "10.0.0.2".into(),
                prefix: 24,
                speed: 0,
                speed_label: "Unknown".into(),
                kind: "ethernet".into(),
                broadcast: "10.0.0.255".into(),
            };
            let mut secondary = primary.clone();
            secondary.ip = "10.0.0.3".into();
            let adapters = vec![primary, secondary];
            update_adapter_options(picker, adapters.clone(), &[], window, cx);
            picker.set_selected_index(Some(IndexPath::new(2)), window, cx);
            assert_eq!(
                picker.selected_value().unwrap().0.as_ref().unwrap().ip,
                "10.0.0.3"
            );
            update_adapter_options(picker, adapters, &[], window, cx);
            assert_eq!(
                picker.selected_value().unwrap().0.as_ref().unwrap().ip,
                "10.0.0.3"
            );
        });
    }

    #[gpui::test]
    async fn clear_history_requires_confirmation(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| SpeedTestPage::new(window, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        cx.simulate_resize(gpui::size(px(920.), px(650.)));
        let row = || HistoryRow {
            timestamp: 1_700_000_000,
            server: "Cloudflare Edge".into(),
            adapter_label: "Ethernet".into(),
            download_mbps: Some(120.),
            upload_mbps: Some(24.),
            ping_ms: Some(11.),
            jitter_ms: Some(2.),
        };
        page.update_in(&mut cx, |page, window, cx| {
            page.history = vec![row()];
            page.history_open = true;
            page.confirm_clear_history = false;
            page.history_focus.focus(window, cx);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let clear = cx.debug_bounds("clear-speed-history").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("clear-speed-history").is_none());
        assert!(cx.debug_bounds("confirm-clear-speed-history").is_some());
        assert!(page.read_with(&cx, |page, _| {
            page.confirm_clear_history && page.history.len() == 1
        }));
        let cancel = cx.debug_bounds("cancel-clear-speed-history").unwrap();
        cx.simulate_click(cancel.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            !page.confirm_clear_history && page.history.len() == 1
        }));
        assert!(cx.debug_bounds("clear-speed-history").is_some());
        assert!(cx.debug_bounds("confirm-clear-speed-history").is_none());

        // Closing the modal while armed discards the pending confirmation.
        let clear = cx.debug_bounds("clear-speed-history").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let close = cx.debug_bounds("modal-close").unwrap();
        cx.simulate_click(close.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            page.read_with(&cx, |page, _| (
                page.history_open,
                page.confirm_clear_history,
                page.history.len()
            )),
            (false, false, 1)
        );

        // Reopen and confirm: history clears and the confirmation resets.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let open = cx.debug_bounds("speedtest-history").unwrap();
        cx.simulate_click(open.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| page.history_open));
        let clear = cx.debug_bounds("clear-speed-history").unwrap();
        cx.simulate_click(clear.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let confirm = cx.debug_bounds("confirm-clear-speed-history").unwrap();
        cx.simulate_click(confirm.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| {
            page.history_open && !page.confirm_clear_history && page.history.is_empty()
        }));
        // The footer actions disappear once the history is empty.
        assert!(cx.debug_bounds("clear-speed-history").is_none());
        assert!(cx.debug_bounds("confirm-clear-speed-history").is_none());
    }

    #[gpui::test]
    async fn renders_and_maps_scale(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| SpeedTestPage::new(window, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();

        assert_eq!(value_to_fraction(0.0), 0.0);
        assert_eq!(value_to_fraction(1000.0), 1.0);
        assert!(value_to_fraction(100.0) > value_to_fraction(50.0));

        page.update_in(&mut cx, |page, window, cx| {
            assert!(page.server_picker.read(cx).selected_value() == Some(&TestServer::default()));
            for (server, _) in SERVERS {
                page.server_picker.update(cx, |picker, cx| {
                    picker.set_selected_value(&server, window, cx)
                });
                assert!(page.server_picker.read(cx).selected_value() == Some(&server));
            }
            page.history_open = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    async fn gauge_matches_metric_cards_in_every_phase(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| SpeedTestPage::new(window, cx))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();

        page.update_in(&mut cx, |page, _window, cx| {
            page.active_run = Some(1);
            page.apply_progress(SpeedTestProgress {
                run_id: 1,
                phase: "download".into(),
                current_mbps: 185.4,
                download_mbps: Some(142.7),
                progress: 0.5,
                ..Default::default()
            });
            assert_eq!(page.gauge_value().0, fmt_mbps(page.displayed_download()));
            assert_eq!(page.gauge_fraction(), value_to_fraction(142.7));
            assert_eq!(page.download_series.last().copied(), Some(142.7));

            page.apply_progress(SpeedTestProgress {
                run_id: 1,
                phase: "upload".into(),
                current_mbps: 63.2,
                download_mbps: Some(150.0),
                upload_mbps: Some(48.9),
                progress: 0.7,
                ..Default::default()
            });
            assert_eq!(page.gauge_value().0, fmt_mbps(page.displayed_upload()));
            assert_eq!(page.gauge_fraction(), value_to_fraction(48.9));
            assert_eq!(page.upload_series.last().copied(), Some(48.9));

            page.apply_progress(SpeedTestProgress {
                run_id: 1,
                phase: "done".into(),
                current_mbps: 0.0,
                download_mbps: Some(150.0),
                upload_mbps: Some(52.1),
                ping_ms: Some(14.0),
                jitter_ms: Some(2.0),
                progress: 1.0,
                ..Default::default()
            });
            assert_eq!(page.gauge_value().0, fmt_mbps(page.displayed_download()));
            assert_eq!(page.gauge_fraction(), value_to_fraction(150.0));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
