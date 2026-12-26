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
    action_button, format_when, icon_label, muted, page_frame, stop_button, subscribe_events,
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
    if let Ok(payload) = serde_json::to_vec_pretty(history) {
        let _ = std::fs::write(history_path(), payload);
    }
}

fn adapter_label(adapter: &Adapter) -> String {
    let kind = match adapter.kind.as_str() {
        "wifi" => "Wi-Fi",
        "mobile" => "Mobile",
        "thunderbolt" => "Thunderbolt",
        _ => "Ethernet",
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
    adapters: Vec<Adapter>,
    disabled_adapters: Vec<String>,
    selected_adapter: Option<String>,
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
            page.disabled_adapters = prefs::snapshot().disabled_adapters;
            page.refresh_adapters(cx);
            cx.notify();
        });
        let history_focus = cx.focus_handle();
        let page = Self {
            state: InternetSpeedState::default(),
            progress: SpeedTestProgress::default(),
            adapters: Vec::new(),
            disabled_adapters: prefs::snapshot().disabled_adapters,
            selected_adapter: None,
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
        cx.spawn(async move |this, cx| {
            let adapters = cx
                .background_executor()
                .spawn(async { adapters::list().unwrap_or_default() })
                .await;
            this.update(cx, |page, cx| {
                let changed = page
                    .adapters
                    .iter()
                    .map(|a| (&a.id, &a.name, &a.ip))
                    .ne(adapters.iter().map(|a| (&a.id, &a.name, &a.ip)));
                page.adapters = adapters;
                let enabled = page.enabled_adapters();
                let mut selection_cleared = false;
                if let Some(selected) = page.selected_adapter.as_deref()
                    && !enabled.iter().any(|adapter| adapter.id == selected)
                {
                    page.selected_adapter = None;
                    selection_cleared = true;
                }
                if changed || selection_cleared {
                    cx.notify();
                }
            })
            .ok();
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

    fn enabled_adapters(&self) -> Vec<Adapter> {
        self.adapters
            .iter()
            .filter(|adapter| !adapters::is_disabled(adapter, &self.disabled_adapters))
            .cloned()
            .collect()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let enabled = self.enabled_adapters();
        let adapter = self
            .selected_adapter
            .as_ref()
            .and_then(|id| enabled.iter().find(|adapter| &adapter.id == id))
            .cloned();
        if self.selected_adapter.is_some() && adapter.is_none() {
            self.selected_adapter = None;
        }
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

    fn gauge(
        &self,
        radius: f32,
        compact: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pad = 24.0;
        let center = radius + pad;
        let label_radius = radius - 40.0;
        let fraction = self.gauge_fraction();
        let color = self.phase_color(theme);
        let (value, unit, caption) = self.gauge_value();
        let running = self.running();
        let phase = self.phase();

        let track_color = theme.muted;
        let tick_color = theme.muted_foreground;
        let ring_color = theme.border;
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

                            // 0. Subtle architectural halo rings around the dial.
                            let mut outer_halo = PathBuilder::stroke(px(1.0));
                            let mut inner_halo = PathBuilder::stroke(px(1.0));
                            for step in 0..=120 {
                                let angle =
                                    (START_DEG + SWEEP_DEG * step as f32 / 120.0).to_radians();
                                let p_out = pos(radius + 14.0, angle);
                                let p_in = pos((radius - 56.0).max(40.0), angle);
                                if step == 0 {
                                    outer_halo.move_to(p_out);
                                    inner_halo.move_to(p_in);
                                } else {
                                    outer_halo.line_to(p_out);
                                    inner_halo.line_to(p_in);
                                }
                            }
                            if let Ok(path) = outer_halo.build() {
                                window.paint_path(path, ring_color);
                            }
                            if let Ok(path) = inner_halo.build() {
                                window.paint_path(path, ring_color.opacity(0.65));
                            }

                            // 1. Track arc with round endcaps.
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

                            // 2. Graduated ticks illuminated up to the active fraction.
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

                            // 3. Soft glow + active arc + luminous tip indicator.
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
                    .font_weight(if reached {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if reached {
                        theme.foreground
                    } else {
                        theme.muted_foreground.opacity(0.75)
                    })
                    .child(format!("{stop:.0}"))
            })
            .collect();

        let value_size = (radius * 0.36)
            .min(56.)
            .min(radius * 0.90 / value.len().max(1) as f32 * 1.55);

        let phase_text = match phase {
            "ping" => "Measuring latency…",
            "download" => "Testing download…",
            "upload" => "Testing upload…",
            "done" => "Test complete",
            "cancelled" => "Cancelled",
            "error" => "Test failed",
            _ => "",
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_shrink_0()
            .gap(px(if compact { 8. } else { 14. }))
            .child(
                div()
                    .h(px(22.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if phase == "error" {
                        theme.destructive
                    } else {
                        theme.foreground
                    })
                    .child(phase_text),
            )
            .child(
                div()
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
                            .top(px(center - 40.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(value_size))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .child(value),
                            )
                            .child(muted(unit.to_string(), 14., theme))
                            .when_some(caption, |el, text| {
                                el.child(
                                    div()
                                        .pt(px(2.))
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
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "speedtest-action".into())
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
                        .h(px(38.))
                        .px(px(22.))
                        .into_any_element()
                    } else {
                        action_button(
                            "speedtest-start",
                            if phase == "idle" {
                                icon_label("icons/resume.svg", "Start speed test")
                            } else {
                                icon_label("icons/refresh.svg", "Run test again")
                            },
                            true,
                            theme,
                            cx,
                            |page, cx| page.start(cx),
                        )
                        .min_w(px(156.))
                        .h(px(38.))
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
            .rounded(px(2.))
            .overflow_hidden()
            .bg(theme.muted)
            .child(div().h_full().rounded(px(2.)).bg(color).with_spring(
                "speedtest-progress-fill",
                SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(fraction),
                |el, value| {
                    el.w(gpui::Length::Definite(gpui::DefiniteLength::Fraction(
                        value.clamp(0.0, 1.0),
                    )))
                },
            ))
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
            .gap(px(if compact { 4. } else { 8. }))
            .p(px(if compact { 8. } else { 14. }))
            .min_w_0()
            .child(
                div()
                    .text_size(px(13.))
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
                    .h(px(if compact { 24. } else { 28. }))
                    .when(placeholder, |el| el.items_center())
                    .when(!placeholder, |el| el.items_baseline())
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(if placeholder || compact { 16. } else { 22. }))
                            .line_height(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if placeholder {
                                theme.muted_foreground.opacity(0.65)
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

    fn adapter_picker(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let adapters = self.enabled_adapters();
        let selected = self.selected_adapter.clone();
        let running = self.running();
        let mut options = vec![(
            "auto".to_string(),
            "Auto".to_string(),
            "icons/networks.svg",
            selected.is_none(),
        )];
        options.extend(adapters.into_iter().map(|adapter| {
            let is_selected = selected.as_deref() == Some(adapter.id.as_str());
            let icon = match adapter.kind.as_str() {
                "wifi" => "icons/wifi.svg",
                "mobile" => "icons/mobile.svg",
                "thunderbolt" => "icons/thunderbolt.svg",
                _ => "icons/ethernet.svg",
            };
            (
                adapter.id.clone(),
                adapter_label(&adapter),
                icon,
                is_selected,
            )
        }));

        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(options.into_iter().map(|(id, label, icon, active)| {
                let is_auto = id == "auto";
                let id_owned = id.clone();
                crate::ui::sidebar_nav_row(
                    SharedString::from(format!("speed-adapter-{id}")),
                    SharedString::from(format!("spring-speed-adapter-{id}")),
                    Some(icon),
                    label,
                    None,
                    active,
                    running,
                    theme,
                    cx.listener(move |page, _, _, cx| {
                        page.selected_adapter = if is_auto {
                            None
                        } else {
                            Some(id_owned.clone())
                        };
                        cx.notify();
                    }),
                    None,
                )
            }))
    }

    fn history_card(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.history.len();
        crate::ui::card(theme)
            .id("speedtest-history-card")
            .rounded(px(12.))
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

        let width = f32::from(window.viewport_size().width);
        let height = f32::from(window.viewport_size().height);
        let compact = width < 920. || height < 650.;
        let radius = (height * 0.23).min((width - 260.) * 0.24).clamp(112., 158.);

        let sidebar = crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .id("speedtest-sidebar-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.))
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(crate::ui::sidebar_heading("Adapter", theme))
                            .child(self.adapter_picker(theme, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .pt(px(12.))
                            .border_t_1()
                            .border_color(theme.border)
                            .child(crate::ui::sidebar_heading("Server", theme))
                            .child(
                                div().w_full().h(px(29.)).child(
                                    Select::new(&self.server_picker)
                                        .id("test-server")
                                        .icon(
                                            gpui_component::Icon::empty()
                                                .path("icons/chevron-down.svg"),
                                        )
                                        .accessibility_label("Test server")
                                        .disabled(self.running())
                                        .bg(theme.muted)
                                        .h(px(29.))
                                        .w_full(),
                                ),
                            ),
                    ),
            )
            .child(
                crate::ui::sidebar_footer(theme).child(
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
                    .w_full(),
                ),
            );

        let metrics_bar = div()
            .debug_selector(|| "speedtest-metrics".into())
            .grid()
            .grid_cols(4)
            .border_t_1()
            .border_color(theme.border)
            .w_full()
            .flex_shrink_0()
            .px(px(if compact { 12. } else { 22. }))
            .pb(px(if compact { 12. } else { 18. }))
            .pt(px(if compact { 6. } else { 10. }))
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

        let main_stage = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_auto()
            .w_full()
            .items_center()
            .justify_center()
            .px(px(24.))
            .py(px(if compact { 10. } else { 20. }))
            .child(self.gauge(radius, compact, theme, cx));

        div()
            .relative()
            .size_full()
            .child(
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
                                        .px(px(24.))
                                        .pt(px(14.))
                                        .child(crate::ui::error_line(error, theme)),
                                )
                            })
                            .child(
                                page_frame("speedtest-scroll", theme)
                                    .p(px(0.))
                                    .gap(px(0.))
                                    .child(main_stage),
                            )
                            .child(metrics_bar),
                    ),
            )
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
