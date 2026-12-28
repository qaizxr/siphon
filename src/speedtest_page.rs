//! Speed Test page: internet speed test with synchronized speedometer dial,
//! smooth area sparklines, and scrollable history modal.

use std::path::PathBuf;

use gpui::{
    AnimationExt as _, AppContext as _, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathBuilder, Pixels, Point,
    Render, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, TextAlign, Window,
    canvas, div, point, prelude::FluentBuilder, px,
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
    format_when, icon_label, muted, page_frame, start_button, stop_button, subscribe_events,
    window_action_button,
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

#[derive(Clone)]
struct AdapterOption(Option<Adapter>);

// Keep a selection across DHCP changes while replacing the address used for the next test.
impl PartialEq for AdapterOption {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_ref().map(|a| &a.id) == other.0.as_ref().map(|a| &a.id)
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
        let id = self.0.as_ref().map_or("auto", |a| a.id.as_str());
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
    let mut options = vec![AdapterOption(None)];
    options.extend(
        adapters
            .into_iter()
            .filter(|a| !adapters::is_disabled(a, disabled))
            .map(|a| AdapterOption(Some(a))),
    );
    picker.set_items(options, window, cx);
    if picker.selected_value().is_none() {
        picker.set_selected_index(Some(IndexPath::new(0)), window, cx);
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
            }
        });
        subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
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

    fn phase_color(&self, theme: &Palette) -> Hsla {
        match self.phase() {
            "upload" => theme.chart_3,
            "ping" => theme.chart_1,
            "error" => theme.destructive,
            _ => theme.chart_2,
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
            _ => ("0.0".to_string(), "Mbps", None),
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

    fn gauge(&self, radius: f32, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let pad = 20.0;
        let center = radius + pad;
        let label_radius = radius - 40.0;
        let fraction = self.gauge_fraction();
        let color = self.phase_color(theme);
        let (value, unit, caption) = self.gauge_value();
        let running = self.running();
        let phase = self.phase();

        let track_color = theme.muted;
        let tick_color = theme.muted_foreground;
        let tip_core = theme.foreground;

        let dial = div().absolute().size_full().with_spring(
            "speedtest-dial-spring",
            SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(fraction),
            move |el, animated_fraction| {
                let fraction = animated_fraction.clamp(0.0, 1.0);
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let c = bounds.origin + point(px(center), px(center));
                            let pos = |r: f32, angle: f32| {
                                c + point(px(r * angle.cos()), px(r * angle.sin()))
                            };

                            // Track arc with round endcaps.
                            let start_rad = START_DEG.to_radians();
                            let end_rad = (START_DEG + SWEEP_DEG).to_radians();
                            let mut track = PathBuilder::stroke(px(11.0));
                            for step in 0..=120 {
                                let angle =
                                    (START_DEG + SWEEP_DEG * step as f32 / 120.0).to_radians();
                                let p = pos(radius, angle);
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
                                pos(radius, start_rad),
                                5.5,
                                16,
                                track_color,
                            );
                            paint_filled_circle(window, pos(radius, end_rad), 5.5, 16, track_color);

                            // Graduated ticks illuminated up to the active fraction.
                            let intervals = (SCALE_STOPS.len() - 1) * 5;
                            for i in 0..=intervals {
                                let major = i % 5 == 0;
                                let tick_frac = i as f32 / intervals as f32;
                                let angle = (START_DEG + SWEEP_DEG * tick_frac).to_radians();
                                let inner = radius - if major { 22.0 } else { 17.0 };
                                let outer = radius - 12.0;
                                let mut tick =
                                    PathBuilder::stroke(px(if major { 2.0 } else { 1.0 }));
                                tick.move_to(pos(inner, angle));
                                tick.line_to(pos(outer, angle));
                                if let Ok(path) = tick.build() {
                                    let stroke = if fraction > 0.0 && tick_frac <= fraction {
                                        color.opacity(if major { 0.95 } else { 0.45 })
                                    } else {
                                        tick_color.opacity(if major { 0.42 } else { 0.16 })
                                    };
                                    window.paint_path(path, stroke);
                                }
                            }

                            // Soft glow + active arc + luminous tip indicator.
                            if fraction > 0.0 {
                                let tip_angle = (START_DEG + SWEEP_DEG * fraction).to_radians();
                                let steps = (fraction * 128.0).ceil().max(6.0) as usize;
                                let mut glow = PathBuilder::stroke(px(20.0));
                                let mut arc = PathBuilder::stroke(px(11.0));
                                for step in 0..=steps {
                                    let angle = (START_DEG
                                        + SWEEP_DEG * fraction * step as f32 / steps as f32)
                                        .to_radians();
                                    let p = pos(radius, angle);
                                    if step == 0 {
                                        glow.move_to(p);
                                        arc.move_to(p);
                                    } else {
                                        glow.line_to(p);
                                        arc.line_to(p);
                                    }
                                }
                                if let Ok(path) = glow.build() {
                                    window.paint_path(path, color.opacity(0.14));
                                }
                                if let Ok(path) = arc.build() {
                                    window.paint_path(path, color);
                                }
                                paint_filled_circle(window, pos(radius, start_rad), 5.5, 16, color);
                                let tip_pos = pos(radius, tip_angle);
                                paint_filled_circle(window, tip_pos, 9.0, 18, color.opacity(0.28));
                                paint_filled_circle(window, tip_pos, 5.5, 16, color);
                                paint_filled_circle(window, tip_pos, 2.5, 12, tip_core);
                            }
                        },
                    )
                    .size_full(),
                )
            },
        );

        let labels: Vec<_> = SCALE_STOPS
            .iter()
            .enumerate()
            .map(|(index, stop)| {
                let frac = index as f32 / (SCALE_STOPS.len() - 1) as f32;
                let angle = (START_DEG + frac * SWEEP_DEG).to_radians();
                let x = center + label_radius * angle.cos();
                let y = center + label_radius * angle.sin();
                let reached = fraction > 0.0 && frac <= fraction;
                div()
                    .absolute()
                    .left(px(x - 22.0))
                    .top(px(y - 8.0))
                    .w(px(44.))
                    .text_align(TextAlign::Center)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if reached {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(format!("{stop:.0}"))
            })
            .collect();

        let value_size = (radius * 0.36)
            .min(56.)
            .min((radius - 56.) * 2.8 / value.len().max(1) as f32);

        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .child(if let Some(error) = self.error.clone() {
                div()
                    .max_w(px(520.))
                    .child(crate::ui::error_line(error, theme))
            } else {
                div()
                    .debug_selector(|| "speedtest-dial".into())
                    .relative()
                    .w(px(2. * center))
                    .h(px(center + radius * 0.72 + 12.))
                    .flex_shrink_0()
                    .child(dial)
                    .children(labels)
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .top(px(center - value_size / 2. - 10.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(value_size))
                                    .line_height(px(value_size + 2.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .child(value),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(unit),
                            )
                            .when_some(caption, |el, text| {
                                el.child(
                                    div()
                                        .line_height(px(16.))
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if phase == "error" {
                                            theme.destructive
                                        } else {
                                            color
                                        })
                                        .child(text),
                                )
                            }),
                    )
            })
            .child(
                div()
                    .debug_selector(|| "speedtest-action".into())
                    .h(px(38.))
                    .items_center()
                    .flex()
                    .justify_center()
                    .child(if running {
                        stop_button(
                            "speedtest-stop",
                            icon_label("icons/stop-circle.svg", "Stop test"),
                            theme,
                            cx,
                            |page, cx| page.stop(cx),
                        )
                        .min_w(px(156.))
                        .h(px(32.))
                        .tab_index(0)
                        .focus_visible(|style| style.border_color(theme.ring))
                        .px(px(22.))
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
                        .min_w(px(156.))
                        .h(px(32.))
                        .tab_index(0)
                        .focus_visible(|style| style.border_color(theme.ring))
                        .px(px(22.))
                        .into_any_element()
                    }),
            )
            .child(self.progress_bar(running, theme))
    }

    fn progress_bar(&self, running: bool, theme: &Palette) -> impl IntoElement {
        let fraction = if running {
            self.progress.progress.clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let color = self.phase_color(theme);
        div()
            .h(px(3.))
            .w(px(180.))
            .rounded(px(crate::ui::PROGRESS_RADIUS))
            .overflow_hidden()
            .bg(theme.muted)
            .child(
                div()
                    .h_full()
                    .rounded(px(crate::ui::PROGRESS_RADIUS))
                    .bg(color)
                    .with_spring(
                        "speedtest-progress-fill",
                        SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(fraction),
                        |el, value| {
                            el.w(gpui::Length::Definite(gpui::DefiniteLength::Fraction(
                                value.clamp(0.0, 1.0),
                            )))
                        },
                    ),
            )
            .with_spring(
                "speedtest-progress-vis",
                SpringAnimation::new(crate::ui::SNAPPY_SPRING).to(running),
                |el, phase| el.opacity(phase.0.clamp(0.0, 1.0)),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn metric_cell(
        &self,
        title: &'static str,
        value: String,
        unit: &'static str,
        color: Hsla,
        active: bool,
        series: &[f64],
        compact: bool,
        theme: &Palette,
    ) -> impl IntoElement {
        let placeholder = value == "—";
        let points: Vec<f64> = series.iter().copied().filter(|v| v.is_finite()).collect();
        let sparkline = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w <= 2.0 || h <= 2.0 || points.len() < 2 {
                    return;
                }
                let max_val = points.iter().copied().fold(0.0f64, f64::max).max(1.0);
                let step = w / (points.len() - 1) as f32;
                let mut stroke = PathBuilder::stroke(px(1.75));
                let mut poly: Vec<Point<Pixels>> = Vec::with_capacity(points.len() + 2);
                poly.push(point(bounds.origin.x, bounds.origin.y + px(h)));
                for (i, val) in points.iter().enumerate() {
                    let ratio = (*val / max_val).clamp(0.0, 1.0) as f32;
                    let x = bounds.origin.x + px(i as f32 * step);
                    let y = bounds.origin.y + px((h - 3.0) * (1.0 - ratio) + 1.5);
                    let pt = point(x, y);
                    if i == 0 {
                        stroke.move_to(pt);
                    } else {
                        stroke.line_to(pt);
                    }
                    poly.push(pt);
                }
                poly.push(point(bounds.origin.x + px(w), bounds.origin.y + px(h)));
                let mut area = PathBuilder::fill();
                area.add_polygon(&poly, true);
                if let Ok(path) = area.build() {
                    window.paint_path(path, color.opacity(0.14));
                }
                if let Ok(path) = stroke.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .w_full()
        .h(px(if compact { 14. } else { 22. }));

        div()
            .flex()
            .flex_col()
            .debug_selector(|| format!("speedtest-{title}"))
            .when(title == "Download", |el| {
                el.rounded_l(px(crate::ui::GROUP_RADIUS - 1.))
            })
            .when(title == "Jitter", |el| {
                el.rounded_r(px(crate::ui::GROUP_RADIUS - 1.))
            })
            .relative()
            .when(title != "Download", |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_l_1()
                        .border_color(theme.control_border),
                )
            })
            .bg(if active {
                theme.control_selected
            } else {
                theme.card
            })
            .px(px(8.))
            .py(px(if compact { 4. } else { 10. }))
            .items_center()
            .gap(px(if compact { 4. } else { 8. }))
            .min_w_0()
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if active {
                        color
                    } else {
                        theme.muted_foreground
                    })
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .h(px(if compact { 26. } else { 32. }))
                    .when(placeholder, |el| el.items_center())
                    .when(!placeholder, |el| el.items_baseline())
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(if compact { 22. } else { 26. }))
                            .line_height(px(if compact { 26. } else { 32. }))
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
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.muted_foreground)
                            .child(unit),
                    ),
            )
            .child(sparkline)
    }

    fn history_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.history.len();
        crate::ui::card(theme)
            .id("speedtest-history-card")
            .border_color(theme.control_border)
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(760.))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.85))
            .p(px(20.))
            .gap(px(14.))
            .child(crate::ui::modal_header(
                "close-speed-history",
                "Speed test history",
                (count > 0).then(|| format!("{count} runs")),
                theme,
                cx,
                |page, _, cx| {
                    page.history_open = false;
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
                                    .px(px(6.))
                                    .py(px(10.))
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
                                                    .text_size(px(13.))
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
                                                theme.chart_2,
                                            ))
                                            .child(reading_text(
                                                "Up",
                                                format!("{} Mbps", fmt_mbps(row.upload_mbps)),
                                                theme.chart_3,
                                            ))
                                            .child(reading_text(
                                                "Ping",
                                                format!("{} ms", fmt_ms(row.ping_ms)),
                                                theme.chart_1,
                                            ))
                                            .child(reading_text(
                                                "Jitter",
                                                format!("{} ms", fmt_ms(row.jitter_ms)),
                                                theme.chart_4,
                                            )),
                                    )
                                    .into_any_element()
                            }),
                        )),
                )
                .child(crate::ui::modal_footer(theme).child(stop_button(
                    "clear-speed-history",
                    icon_label("icons/delete.svg", "Clear history"),
                    theme,
                    cx,
                    |page, cx| {
                        page.history.clear();
                        save_history(&page.history);
                        cx.notify();
                    },
                )))
            })
    }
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
        let download = self.displayed_download();
        let upload = self.displayed_upload();
        let ping = self.progress.ping_ms;
        let jitter = self.progress.jitter_ms;
        let history_open = self.history_open;
        let phase = self.phase();

        let width = f32::from(crate::shell::workspace_width(window));
        let height = f32::from(window.viewport_size().height);
        let compact = width < 920. || height < 650.;
        // Reserve the title bar, page insets, toolbar, two gaps,
        // results and the controls below the dial before sizing its 270° arc.
        let metrics_height = if compact { 76. } else { 110. };
        let dial_space = height - 42. - 32. - 32. - 32. - metrics_height - 57.;
        let radius = ((dial_space - 32.) / 1.72).clamp(108., 174.);
        let controls = div()
            .id("speedtest-sidebar-scroll")
            .debug_selector(|| "speedtest-controls".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(16.))
            .h(px(32.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_1()
                    .min_w_0()
                    .max_w(px(328.))
                    .child(crate::ui::status_text("Adapter", theme.muted_foreground))
                    .child(
                        div()
                            .debug_selector(|| "speedtest-adapter-picker".into())
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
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
                                    .border_color(theme.control_border)
                                    .rounded(px(crate::ui::CONTROL_RADIUS))
                                    .h(px(32.))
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
                            .w(px(228.))
                            .h(px(32.))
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
                                    .border_color(theme.control_border)
                                    .rounded(px(crate::ui::CONTROL_RADIUS))
                                    .h(px(32.))
                                    .w_full(),
                            ),
                    ),
            )
            .child(
                window_action_button(
                    "toggle-speed-history",
                    icon_label("icons/clock.svg", "History"),
                    false,
                    theme,
                    cx,
                    |page, window, cx| {
                        page.history_open = !page.history_open;
                        if page.history_open {
                            page.history_focus.focus(window, cx);
                        }
                        cx.notify();
                    },
                )
                .debug_selector(|| "speedtest-history".into())
                .ml_auto()
                .tab_index(0)
                .focus_visible(|style| style.border_color(theme.ring))
                .h(px(32.)),
            );

        let metrics_bar = crate::ui::group_frame(theme)
            .debug_selector(|| "speedtest-metrics".into())
            .grid()
            .grid_cols(4)
            .gap(px(0.))
            .w_full()
            .flex_shrink_0()
            .child(self.metric_cell(
                "Download",
                fmt_mbps(download),
                "Mbps",
                theme.chart_2,
                phase == "download",
                &self.download_series,
                compact,
                theme,
            ))
            .child(self.metric_cell(
                "Upload",
                fmt_mbps(upload),
                "Mbps",
                theme.chart_3,
                phase == "upload",
                &self.upload_series,
                compact,
                theme,
            ))
            .child(self.metric_cell(
                "Ping",
                fmt_ms(ping),
                "ms",
                theme.chart_1,
                phase == "ping",
                &self.ping_series,
                compact,
                theme,
            ))
            .child(self.metric_cell(
                "Jitter",
                fmt_ms(jitter),
                "ms",
                theme.chart_4,
                phase == "ping",
                &self.jitter_series,
                compact,
                theme,
            ));

        let main_stage = page_frame("speedtest-scroll", theme)
            .p(px(0.))
            .gap(px(0.))
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .flex_grow(1.)
                    .flex_shrink_0()
                    .child(self.gauge(radius, theme, cx)),
            );

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .tab_group()
            .p(px(16.))
            .gap(px(16.))
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(controls)
            .child(main_stage)
            .child(metrics_bar)
            .when(history_open, |el| {
                el.child(crate::ui::fade_in_modal(
                    "fade-speedtest-history",
                    crate::ui::modal_overlay("speedtest-history-backdrop")
                        .track_focus(&self.history_focus)
                        .on_key_down(cx.listener(|page, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                page.history_open = false;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.history_open = false;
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
                    dial.bottom() < action.top() && action.size.height >= px(37.),
                    "{dial:?}, {action:?}"
                );
                assert!(action.bottom() < metrics.top(), "{action:?}, {metrics:?}");
                assert!(metrics.bottom() <= px(height - 23.), "{metrics:?}");
                let quads = cx.update(|window, _| window.painted_quads());
                let mut previous_right: Option<Pixels> = None;
                for selector in [
                    "speedtest-Download",
                    "speedtest-Upload",
                    "speedtest-Ping",
                    "speedtest-Jitter",
                ] {
                    let cell = cx.debug_bounds(selector).unwrap();
                    assert!(
                        cell.size.width >= px(150.) && cell.size.height >= px(64.),
                        "{cell:?}"
                    );
                    assert!(cell.left() >= metrics.left() && cell.right() <= metrics.right());
                    if let Some(right) = previous_right {
                        assert!((cell.left() - right).abs() < px(0.01));
                        assert!(
                            quads
                                .iter()
                                .any(|q| q.background == palette().control_border.into()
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
