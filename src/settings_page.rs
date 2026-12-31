//! Settings page: preferences form.

use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use siphon_core::adapters::{self, Adapter};
use siphon_core::dependencies::{self, MediaDependencies};
use siphon_core::platform;
use siphon_core::prefs::{self, ConflictPolicy, Prefs, Settings};
use siphon_core::ytdlp::{self, YtDlpStatus};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, error_line, format_when, muted, page_frame, run_async, subscribe_events,
    toggle_visual, window_action_button,
};

const TEXT_SAVE_DELAY: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Downloads,
    Torrents,
    Transfers,
    Advanced,
    Licenses,
    About,
}

const SECTIONS: [(Section, &str, &str, &str); 7] = [
    (
        Section::General,
        "General",
        "visuals/settings.svg",
        "settings-general",
    ),
    (
        Section::Downloads,
        "Downloads",
        "visuals/downloads.svg",
        "settings-downloads",
    ),
    (
        Section::Torrents,
        "Torrents",
        "visuals/magnet.svg",
        "settings-torrents",
    ),
    (
        Section::Transfers,
        "Transfers",
        "visuals/transfer.svg",
        "settings-transfers",
    ),
    (
        Section::Advanced,
        "Advanced",
        "visuals/controls.svg",
        "settings-advanced",
    ),
    (
        Section::Licenses,
        "Licenses",
        "visuals/file.svg",
        "settings-licenses",
    ),
    (Section::About, "About", "icons/info.svg", "settings-about"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpeedUnit {
    Kb,
    Mb,
    Gb,
}

impl SpeedUnit {
    fn factor(self) -> f64 {
        match self {
            Self::Kb => 1.0,
            Self::Mb => 1024.0,
            Self::Gb => 1024.0 * 1024.0,
        }
    }
}

fn format_limit(kbps: u64, unit: SpeedUnit) -> String {
    if kbps == 0 {
        return "0".into();
    }
    if unit == SpeedUnit::Kb {
        return kbps.to_string();
    }
    let value = kbps as f64 / unit.factor();
    let mut text = format!("{value:.12}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn parse_limit(text: &str, unit: SpeedUnit) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    let value: f64 = text
        .parse()
        .map_err(|_| "Speed limits must be numbers.".to_string())?;
    if !value.is_finite() || value < 0.0 {
        return Err("Speed limits must be non-negative numbers.".to_string());
    }
    if value == 0.0 {
        return Ok(0);
    }
    Ok((value * unit.factor()).round().max(1.0) as u64)
}

fn version_label(version: &str) -> String {
    if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    }
}

pub struct SettingsPage {
    pub(crate) updater: Entity<updates::Updater>,
    backend: crate::backend::Backend,
    saved: Prefs,
    draft: Settings,
    adapters: Vec<Adapter>,
    section: Section,
    device_name: Entity<InputState>,
    port: Entity<InputState>,
    max_concurrent: Entity<InputState>,
    speed_limit: Entity<InputState>,
    upload_limit: Entity<InputState>,
    port_text: String,
    max_text: String,
    speed_text: String,
    upload_text: String,
    speed_unit: SpeedUnit,
    upload_unit: SpeedUnit,
    ytdlp: Option<YtDlpStatus>,
    ytdlp_busy: bool,
    deps: Option<MediaDependencies>,
    deps_busy: bool,
    installing: Option<&'static str>,
    pending_text_save: Option<gpui::Task<()>>,
    tool_message: Option<SharedString>,
    tool_error: Option<SharedString>,
    error: Option<SharedString>,
}

impl SettingsPage {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        backend: crate::backend::Backend,
    ) -> Self {
        #[cfg(not(test))]
        let saved = prefs::snapshot();
        #[cfg(test)]
        let saved = Prefs::default();
        let draft = Settings::from(&saved);
        let device_name =
            cx.new(|cx| InputState::new(window, cx).default_value(saved.device_name.clone()));
        let port = cx.new(|cx| InputState::new(window, cx).default_value(saved.port.to_string()));
        let max_concurrent = cx.new(|cx| {
            InputState::new(window, cx).default_value(saved.max_concurrent_downloads.to_string())
        });
        let speed_limit = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_limit(saved.speed_limit_kbps, SpeedUnit::Mb))
        });
        let upload_limit = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(format_limit(saved.upload_limit_kbps, SpeedUnit::Mb))
        });

        cx.subscribe(
            &device_name,
            |page, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    page.draft.device_name = page.device_name.read(cx).value().to_string();
                    page.schedule_text_save(cx);
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => page.autosave(cx),
                InputEvent::Focus => {}
            },
        )
        .detach();
        cx.subscribe(&port, |page, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                page.port_text = page.port.read(cx).value().to_string();
                page.schedule_text_save(cx);
                cx.notify();
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => page.autosave(cx),
            InputEvent::Focus => {}
        })
        .detach();
        cx.subscribe(
            &max_concurrent,
            |page, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    page.max_text = page.max_concurrent.read(cx).value().to_string();
                    page.schedule_text_save(cx);
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => page.autosave(cx),
                InputEvent::Focus => {}
            },
        )
        .detach();
        cx.subscribe(
            &speed_limit,
            |page, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    page.speed_text = page.speed_limit.read(cx).value().to_string();
                    page.schedule_text_save(cx);
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => page.autosave(cx),
                InputEvent::Focus => {}
            },
        )
        .detach();
        cx.subscribe(
            &upload_limit,
            |page, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    page.upload_text = page.upload_limit.read(cx).value().to_string();
                    page.schedule_text_save(cx);
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => page.autosave(cx),
                InputEvent::Focus => {}
            },
        )
        .detach();

        subscribe_events(
            cx,
            &["prefs-updated", "peers-updated"],
            |page, _payload, cx| {
                #[cfg(not(test))]
                {
                    page.saved = prefs::snapshot();
                }
                page.refresh_adapters(cx);
                cx.notify();
            },
        );

        let updater = cx.new(updates::Updater::new);
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();
        let mut page = Self {
            updater,
            backend,
            saved,
            draft,
            adapters: Vec::new(),
            section: Section::General,
            device_name,
            port,
            max_concurrent,
            speed_limit,
            upload_limit,
            port_text: String::new(),
            max_text: String::new(),
            speed_text: String::new(),
            upload_text: String::new(),
            speed_unit: SpeedUnit::Mb,
            upload_unit: SpeedUnit::Mb,
            ytdlp: None,
            ytdlp_busy: false,
            deps: None,
            deps_busy: false,
            installing: None,
            pending_text_save: None,
            tool_message: None,
            tool_error: None,
            error: None,
        };
        page.port_text = page.saved.port.to_string();
        page.max_text = page.saved.max_concurrent_downloads.to_string();
        page.speed_text = format_limit(page.saved.speed_limit_kbps, page.speed_unit);
        page.upload_text = format_limit(page.saved.upload_limit_kbps, page.upload_unit);
        page.refresh_dependencies(cx);
        page.refresh_adapters(cx);
        page
    }

    fn refresh_adapters(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async { adapters::list().unwrap_or_default() })
                .await;
            this.update(cx, |page, cx| {
                page.adapters = list;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn merge_summary(&self) -> String {
        let enabled: Vec<&Adapter> = self
            .adapters
            .iter()
            .filter(|a| !adapters::is_disabled(a, &self.saved.disabled_adapters))
            .collect();
        match enabled.len() {
            0 if self.adapters.is_empty() => "No connected adapters detected.".into(),
            0 => "All adapters excluded — enable at least one in Networks.".into(),
            1 => format!(
                "1 adapter active ({}) — connect a second network to merge speeds.",
                enabled[0].name
            ),
            count => {
                let names: Vec<&str> = enabled.iter().take(3).map(|a| a.name.as_str()).collect();
                let suffix = if count > 3 {
                    format!(" +{} more", count - 3)
                } else {
                    String::new()
                };
                format!("Merging {count} adapters ({}{suffix}).", names.join(", "))
            }
        }
    }

    fn schedule_text_save(&mut self, cx: &mut Context<Self>) {
        self.pending_text_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TEXT_SAVE_DELAY).await;
            this.update(cx, |page, cx| {
                page.autosave(cx);
            })
            .ok();
        }));
    }

    fn persist_settings(&mut self, next: Settings) -> Result<Prefs, String> {
        #[cfg(test)]
        {
            let mut saved = self.saved.clone();
            next.apply(&mut saved);
            Ok(saved)
        }
        #[cfg(not(test))]
        {
            if let Err(message) = std::fs::create_dir_all(&next.download_dir) {
                return Err(format!("Cannot create download folder: {message}"));
            }
            let previous = prefs::snapshot();
            let startup_changed = next.start_with_windows != previous.start_with_windows;
            if startup_changed
                && let Err(err) = platform::set_start_with_windows(next.start_with_windows)
            {
                return Err(err);
            }
            let result = prefs::update(|current| next.apply(current));
            if result.is_err()
                && startup_changed
                && let Err(rollback) = platform::set_start_with_windows(previous.start_with_windows)
            {
                eprintln!("Failed to roll back start_with_windows: {rollback}");
            }
            result
        }
    }

    fn autosave(&mut self, cx: &mut Context<Self>) {
        self.pending_text_save = None;

        let fail = |page: &mut Self, cx: &mut Context<Self>, message: String| {
            page.error = Some(message.into());
            cx.notify();
        };

        let port = match self.port_text.trim().parse::<u16>() {
            Ok(port) if port >= 1024 => port,
            _ => {
                return fail(
                    self,
                    cx,
                    "Port must be a whole number between 1024 and 65535.".into(),
                );
            }
        };
        let max = match self.max_text.trim() {
            "" => 0,
            text => match text.parse::<usize>() {
                Ok(value) => value,
                Err(_) => {
                    return fail(
                        self,
                        cx,
                        "Max simultaneous downloads must be a whole number.".into(),
                    );
                }
            },
        };
        let speed_kbps = match parse_limit(&self.speed_text, self.speed_unit) {
            Ok(value) => value,
            Err(message) => return fail(self, cx, message),
        };
        let upload_kbps = match parse_limit(&self.upload_text, self.upload_unit) {
            Ok(value) => value,
            Err(message) => return fail(self, cx, message),
        };

        let mut next = self.draft.clone();
        next.port = port;
        next.max_concurrent_downloads = max;
        next.speed_limit_kbps = speed_kbps;
        next.upload_limit_kbps = upload_kbps;
        if let Err(message) = prefs::normalize_for_save(&mut next) {
            return fail(self, cx, message);
        }
        if next == Settings::from(&self.saved) {
            self.error = None;
            cx.notify();
            return;
        }

        #[cfg(not(test))]
        let previous_port = self.saved.port;
        match self.persist_settings(next) {
            Ok(saved) => {
                #[cfg(not(test))]
                if saved.port != previous_port {
                    siphon_core::lan::start(self.backend.lan.clone());
                }
                let torrents = self.backend.torrents.clone();
                let (download_limit, upload_limit) =
                    (saved.speed_limit_kbps, saved.upload_limit_kbps);
                run_async(
                    cx,
                    async move { torrents.apply_limits(download_limit, upload_limit).await },
                    |_page, (), _cx| {},
                );
                self.saved = saved;
                self.draft = Settings::from(&self.saved);
                self.error = None;
            }
            Err(message) => {
                self.error = Some(message.into());
            }
        }
        cx.notify();
    }

    fn set_speed_unit(&mut self, unit: SpeedUnit, window: &mut Window, cx: &mut Context<Self>) {
        let kbps = match parse_limit(&self.speed_text, self.speed_unit) {
            Ok(kbps) => kbps,
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        self.speed_unit = unit;
        self.speed_text = format_limit(kbps, unit);
        self.error = None;
        let text = self.speed_text.clone();
        self.speed_limit
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn set_upload_unit(&mut self, unit: SpeedUnit, window: &mut Window, cx: &mut Context<Self>) {
        let kbps = match parse_limit(&self.upload_text, self.upload_unit) {
            Ok(kbps) => kbps,
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        self.upload_unit = unit;
        self.upload_text = format_limit(kbps, unit);
        self.error = None;
        let text = self.upload_text.clone();
        self.upload_limit
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn refresh_dependencies(&mut self, cx: &mut Context<Self>) {
        if self.deps_busy {
            return;
        }
        self.deps_busy = true;
        cx.notify();
        crate::ui::run_async(cx, dependencies::media_dependencies(), |page, deps, cx| {
            page.deps = Some(deps);
            page.deps_busy = false;
            cx.notify();
        });
    }

    fn check_ytdlp(&mut self, cx: &mut Context<Self>) {
        if self.ytdlp_busy {
            return;
        }
        self.ytdlp_busy = true;
        self.tool_error = None;
        cx.notify();
        crate::ui::run_async(cx, ytdlp::check_update(), |page, result, cx| {
            page.ytdlp_busy = false;
            match result {
                Ok(status) => page.ytdlp = Some(status),
                Err(message) => page.tool_error = Some(message.into()),
            }
            cx.notify();
        });
    }

    fn update_ytdlp(&mut self, cx: &mut Context<Self>) {
        if self.ytdlp_busy {
            return;
        }
        self.ytdlp_busy = true;
        self.tool_error = None;
        cx.notify();
        crate::ui::run_async(cx, ytdlp::update(), |page, result, cx| {
            page.ytdlp_busy = false;
            match result {
                Ok(status) => {
                    page.ytdlp = Some(status);
                    page.tool_message = Some("yt-dlp updated.".into());
                    page.refresh_dependencies(cx);
                }
                Err(message) => page.tool_error = Some(message.into()),
            }
            cx.notify();
        });
    }

    fn install_media_tool(&mut self, tool: &'static str, cx: &mut Context<Self>) {
        if self.installing.is_some() {
            return;
        }
        self.installing = Some(tool);
        self.tool_error = None;
        self.tool_message = None;
        cx.notify();
        match tool {
            "ffmpeg" => crate::ui::run_async(
                cx,
                dependencies::install_ffmpeg(),
                Self::apply_media_install,
            ),
            _ => crate::ui::run_async(cx, dependencies::install_node(), Self::apply_media_install),
        };
    }

    fn apply_media_install(
        page: &mut Self,
        result: Result<MediaDependencies, String>,
        cx: &mut Context<Self>,
    ) {
        let tool = page.installing.take().unwrap_or("tool");
        match result {
            Ok(deps) => {
                page.deps = Some(deps);
                page.tool_message = Some(format!("{tool} installed.").into());
            }
            Err(message) => page.tool_error = Some(message.into()),
        }
        cx.notify();
    }

    fn export_diagnostics(&mut self, cx: &mut Context<Self>) {
        let report = prefs::diagnostics_report();
        crate::ui::run_async(
            cx,
            async move {
                let path = platform::pick_save_file_async(
                    "Export Siphon diagnostics",
                    "siphon-diagnostics.txt",
                )
                .await?;
                Some(
                    tokio::fs::write(&path, report)
                        .await
                        .map(|()| path)
                        .map_err(|err| format!("Could not save diagnostics: {err}")),
                )
            },
            |page, saved, cx| {
                if let Some(result) = saved {
                    match result {
                        Ok(path) => {
                            page.tool_message = Some(format!("Saved to {path}").into());
                            page.tool_error = None;
                        }
                        Err(err) => {
                            page.tool_error = Some(err.into());
                            page.tool_message = None;
                        }
                    }
                    cx.notify();
                }
            },
        );
    }

    fn ytdlp_summary(&self) -> String {
        match &self.ytdlp {
            Some(status) => {
                if status.update_available {
                    match (&status.latest_version, &status.installed_version) {
                        (Some(latest), Some(installed)) => format!(
                            "{} available, {} installed",
                            version_label(latest),
                            version_label(installed)
                        ),
                        (Some(latest), None) => {
                            format!("{} available, not installed", version_label(latest))
                        }
                        _ => "Update available".into(),
                    }
                } else if let Some(installed) = &status.installed_version {
                    format!("Up to date, {}", version_label(installed))
                } else {
                    "Up to date".into()
                }
            }
            None if self.ytdlp_busy => "Checking for updates…".into(),
            None => "Not checked yet".into(),
        }
    }

    fn ffmpeg_summary(&self) -> String {
        let Some(deps) = &self.deps else {
            return if self.deps_busy {
                "Checking…".into()
            } else {
                "Status unavailable".into()
            };
        };
        if deps.ffmpeg.available && deps.ffprobe.available {
            let managed = if deps.ffmpeg.managed && deps.ffprobe.managed {
                " (managed)"
            } else {
                " (system)"
            };
            format!(
                "{}{managed}",
                deps.ffmpeg.version.as_deref().unwrap_or("Installed")
            )
        } else if deps.ffmpeg.available {
            "ffprobe not found".into()
        } else if deps.ffprobe.available {
            "ffmpeg not found".into()
        } else {
            "Not installed".into()
        }
    }

    fn node_summary(&self) -> String {
        let Some(deps) = &self.deps else {
            return if self.deps_busy {
                "Checking…".into()
            } else {
                "Status unavailable".into()
            };
        };
        if deps.node.available {
            format!(
                "{}{}",
                deps.node.version.as_deref().unwrap_or("Installed"),
                if deps.node.managed {
                    " (managed)"
                } else {
                    " (system)"
                }
            )
        } else {
            "Not installed".into()
        }
    }

    fn group(
        title: impl Into<SharedString>,
        trailing: Option<gpui::AnyElement>,
        rows: Vec<gpui::AnyElement>,
        theme: &Palette,
    ) -> impl IntoElement {
        let title = title.into();
        let selector = format!("settings-panel-{title}");
        let heading = title.clone();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w(px(0.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .min_w(px(0.))
                    .min_h(px(25.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(18.))
                            .line_height(px(24.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(heading),
                    )
                    .when_some(trailing, |el, right| el.child(div().flex_1()).child(right)),
            )
            .child(
                crate::ui::group_frame(theme)
                    .debug_selector(move || selector.clone())
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .min_w(px(0.))
                    .px(px(14.))
                    .children(rows.into_iter().enumerate().map(|(index, row)| {
                        div()
                            .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                            .child(row)
                    })),
            )
    }

    fn row_badge(title: &str) -> Option<(&'static str, u32)> {
        match title {
            "App updates" => Some(("icons/refresh.svg", 0x227af3)),
            "Device name" => Some(("visuals/transfer.svg", 0x0d9488)),
            "Start with Windows" => Some(("visuals/power.svg", 0x16a34a)),
            "Dark mode" => Some(("visuals/moon.svg", 0x4f46e5)),
            "Watch clipboard for links" => Some(("visuals/clipboard.svg", 0xea580c)),
            "Notify when download completes" => Some(("visuals/done.svg", 0xe11d48)),
            "Download folder" => Some(("visuals/folder.svg", 0x0284c7)),
            "Duplicate files" => Some(("icons/copy.svg", 0x7c3aed)),
            "Extract ZIP files automatically" => Some(("visuals/archive.svg", 0xd97706)),
            "Network merging" => Some(("visuals/networks.svg", 0x0d9488)),
            "Max simultaneous downloads" => Some(("visuals/downloads.svg", 0x2563eb)),
            "Download speed limit" => Some(("visuals/speed.svg", 0x0891b2)),
            "Upload speed limit" => Some(("icons/up.svg", 0x059669)),
            "Don't seed torrents" => Some(("visuals/magnet.svg", 0x9333ea)),
            "Remove torrent after completion" => Some(("icons/delete.svg", 0xdc2626)),
            "Auto-accept files from paired devices" => Some(("icons/link.svg", 0x16a34a)),
            "Transfer port" => Some(("visuals/networks.svg", 0x0891b2)),
            "yt-dlp" => Some(("icons/download.svg", 0xe11d48)),
            "FFmpeg" => Some(("visuals/media.svg", 0x7c3aed)),
            "Node.js" => Some(("visuals/controls.svg", 0x15803d)),
            "Diagnostics report" => Some(("visuals/file.svg", 0x475569)),
            "Version" => Some(("icons/brand.svg", 0x227af3)),
            "License" => Some(("visuals/file.svg", 0x059669)),
            "Source code" => Some(("icons/link.svg", 0x4f46e5)),
            _ => None,
        }
    }

    fn row(title: &'static str, description: Option<String>, theme: &Palette) -> gpui::Div {
        div()
            .debug_selector(move || format!("settings-row-{title}"))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.))
            .flex_shrink_0()
            .min_w(px(0.))
            .min_h(px(68.))
            .py(px(14.))
            .when_some(Self::row_badge(title), |el, (icon, color)| {
                el.child(crate::ui::solid_icon_badge(
                    icon,
                    41.,
                    gpui::rgb(color).into(),
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.5))
                            .line_height(px(21.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .when_some(description, |el, desc| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .text_color(theme.muted_foreground)
                                .child(desc),
                        )
                    }),
            )
    }

    fn setting_row(
        title: &'static str,
        description: Option<String>,
        control: impl IntoElement,
        theme: &Palette,
    ) -> gpui::AnyElement {
        Self::row(title, description, theme)
            .id(SharedString::from(format!("setting-row-{title}")))
            .role(gpui::Role::Group)
            .aria_label(title)
            .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
            .child(
                div()
                    .debug_selector(move || format!("settings-control-{title}"))
                    .flex_shrink_0()
                    .child(control),
            )
            .into_any_element()
    }

    fn toggle_setting_row(
        &self,
        title: &'static str,
        description: Option<&'static str>,
        checked: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
        set: fn(&mut Settings, bool),
    ) -> gpui::AnyElement {
        let change = move |page: &mut Self, cx: &mut Context<Self>| {
            set(&mut page.draft, !checked);
            page.autosave(cx);
        };
        Self::row(title, description.map(str::to_owned), theme)
            .id(SharedString::from(format!("setting-row-{title}")))
            .role(gpui::Role::Switch)
            .aria_label(title)
            .aria_toggled(checked.into())
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
            .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
            .on_click(cx.listener(move |page, _, _, cx| change(page, cx)))
            .child(
                div()
                    .debug_selector(move || format!("settings-control-{title}"))
                    .flex_shrink_0()
                    .child(toggle_visual(format!("setting-{title}"), checked, theme)),
            )
            .into_any_element()
    }

    fn appearance_setting_row(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let checked = crate::theme::dark_mode();
        let change = move |_page: &mut Self, cx: &mut Context<Self>| {
            let enabled = !crate::theme::dark_mode();
            crate::theme::set_dark_mode(enabled, cx);
            #[cfg(not(test))]
            if let Err(error) = prefs::update(|p| p.dark_mode = enabled) {
                log::warn!("Could not save appearance: {error}");
            }
            cx.notify();
        };
        Self::row(
            "Dark mode",
            Some("Use the dark interface and caption.".into()),
            theme,
        )
        .id("setting-row-Dark mode")
        .role(gpui::Role::Switch)
        .aria_label("Dark mode")
        .aria_toggled(checked.into())
        .tab_index(0)
        .cursor_pointer()
        .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
        .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
        .on_click(cx.listener(move |page, _, _, cx| change(page, cx)))
        .child(
            div()
                .debug_selector(|| "settings-control-Dark mode".into())
                .flex_shrink_0()
                .child(toggle_visual(
                    "setting-Dark mode".to_string(),
                    checked,
                    theme,
                )),
        )
        .into_any_element()
    }

    fn control_focus(control: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
        control
            .tab_index(0)
            .focus_visible(|style| style.shadow(crate::ui::focus_ring(palette())))
    }

    fn options<T: Copy + PartialEq + 'static>(
        &self,
        label: &'static str,
        choices: [(&'static str, &'static str, T); 3],
        current: T,
        theme: &Palette,
        cx: &mut Context<Self>,
        select: fn(&mut Self, T, &mut Window, &mut Context<Self>),
    ) -> impl IntoElement {
        crate::ui::segment_strip(theme)
            .id(label)
            .debug_selector(move || format!("settings-group-{label}"))
            .role(gpui::Role::RadioGroup)
            .aria_label(label)
            .flex_shrink_0()
            .children(choices.map(|(id, text, value)| {
                let selected = value == current;
                let seg = crate::ui::segment(id, selected, theme)
                    .map(Self::control_focus)
                    .role(gpui::Role::RadioButton)
                    .aria_label(text)
                    .aria_toggled(selected.into())
                    .debug_selector(move || id.to_owned())
                    .on_click(cx.listener(move |page, _, window, cx| {
                        select(page, value, window, cx);
                        page.autosave(cx);
                    }))
                    .child(crate::ui::active_label(text));
                crate::ui::animated_segment(
                    seg,
                    SharedString::from(format!("spring-{id}")),
                    selected,
                    theme,
                )
            }))
    }

    fn section_tabs(
        &self,
        show_icons: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div().flex().flex_shrink_0().child(
            crate::ui::segment_strip(theme)
                .id("settings-tabs")
                .debug_selector(|| "settings-tabs".into())
                .role(gpui::Role::TabList)
                .aria_label("Settings")
                .flex_shrink_0()
                .max_w_full()
                .children(
                    SECTIONS
                        .into_iter()
                        .map(|(section, label, icon, selector)| {
                            let active = self.section == section;
                            let tab = crate::ui::segment(
                                SharedString::from(format!("settings-tab-{label}")),
                                active,
                                theme,
                            )
                            .map(Self::control_focus)
                            .debug_selector(move || selector.to_owned())
                            .role(gpui::Role::Tab)
                            .aria_label(label)
                            .aria_selected(active)
                            .gap(px(7.))
                            .text_size(px(13.))
                            .px(px(if show_icons { 11. } else { 6. }))
                            .when(show_icons, |el| {
                                el.child(svg().path(icon).size(px(16.)).flex_shrink_0().text_color(
                                    if active {
                                        theme.accent_text
                                    } else {
                                        theme.muted_foreground
                                    },
                                ))
                            })
                            .child(crate::ui::active_label(label))
                            .on_click(cx.listener(
                                move |page, _, _, cx| {
                                    page.section = section;
                                    cx.notify();
                                },
                            ));
                            crate::ui::animated_segment(
                                tab,
                                ("spring-settings-nav", section as usize),
                                active,
                                theme,
                            )
                        }),
                ),
        )
    }
}
mod updates;
mod views;

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let section = match self.section {
            Section::General => self.general_section(theme, cx).into_any_element(),
            Section::Downloads => self.downloads_section(theme, cx).into_any_element(),
            Section::Torrents => self.torrents_section(theme, cx).into_any_element(),
            Section::Transfers => self.transfers_section(theme, cx).into_any_element(),
            Section::Advanced => self.advanced_section(theme, cx).into_any_element(),
            Section::Licenses => self.licenses_section(theme).into_any_element(),
            Section::About => self.about_section(theme, cx).into_any_element(),
        };

        div()
            .flex()
            .justify_center()
            .size_full()
            .min_h_0()
            .p(px(16.))
            .px(crate::ui::page_inset(window, cx))
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(12.))
            .child(
                div()
                    .tab_group()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(960.))
                    .min_w_0()
                    .min_h_0()
                    .gap(px(16.))
                    .child(crate::ui::page_header_row("Settings", "", div(), theme))
                    .child(self.section_tabs(
                        crate::shell::workspace_width(window, cx) >= px(820.),
                        theme,
                        cx,
                    ))
                    .child(
                        page_frame(("settings-scroll", self.section as usize), theme)
                            .role(gpui::Role::TabPanel)
                            .aria_label(SECTIONS[self.section as usize].1)
                            .debug_selector(|| "settings-scroll".into())
                            .p(px(0.))
                            .pr(px(16.))
                            .child(crate::ui::fade_in_view(
                                ("settings-section", self.section as usize),
                                div().flex_shrink_0().child(section),
                            ))
                            .map(|frame| crate::ui::with_scrollbar(frame, window, cx)),
                    )
                    .when_some(self.error.clone(), |el, message| {
                        el.child(
                            div()
                                .id("settings-error")
                                .debug_selector(|| "settings-error".into())
                                .role(gpui::Role::Alert)
                                .flex_shrink_0()
                                .max_h(px(60.))
                                .overflow_y_scroll()
                                .text_color(theme.destructive)
                                .child(message),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn speed_limit_units_round_trip() {
        for unit in [SpeedUnit::Kb, SpeedUnit::Mb, SpeedUnit::Gb] {
            for kbps in [0u64, 1, 512, 1536, 10_240] {
                let text = format_limit(kbps, unit);
                assert_eq!(
                    parse_limit(&text, unit).unwrap(),
                    kbps,
                    "{unit:?} {kbps} -> {text}"
                );
            }
        }
        assert_eq!(parse_limit("", SpeedUnit::Mb).unwrap(), 0);
        assert!(parse_limit("-1", SpeedUnit::Mb).is_err());
        assert!(parse_limit("abc", SpeedUnit::Mb).is_err());
    }

    async fn settings_window(cx: &mut TestAppContext) -> (Entity<SettingsPage>, VisualTestContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        SettingsPage::new(
                            window,
                            cx,
                            crate::backend::Backend::new(siphon_core::lan::LanState::default()),
                        )
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        (page, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
        draw(cx);
    }

    #[gpui::test]
    async fn settings_controls_stay_in_their_own_divided_rows(cx: &mut TestAppContext) {
        let (_page, mut cx) = settings_window(cx).await;
        for width in [592., 1180.] {
            cx.simulate_resize(gpui::size(px(width), px(760.)));
            draw(&mut cx);
            let form = cx.debug_bounds("settings-scroll").unwrap();
            let panel = cx.debug_bounds("settings-panel-Application").unwrap();
            let field = cx.debug_bounds("settings-row-Device name").unwrap();
            let startup = cx.debug_bounds("settings-row-Start with Windows").unwrap();
            let dark = cx.debug_bounds("settings-row-Dark mode").unwrap();
            // Reserve the 16 px scrollbar gutter outside the panel.
            assert!(panel.right() <= form.right() - px(16.));
            assert_eq!(startup.top() - field.bottom(), px(1.));
            assert_eq!(dark.top() - startup.bottom(), px(1.));
            let (scale, quads) =
                cx.update(|window, _| (window.scale_factor(), window.painted_quads()));
            // The section fades in. Verify the visible divider geometry during the fade.
            assert!(quads.iter().any(|q| q.border_color.a > 0.
                && q.content_mask.bounds.size.height.0 == scale
                && (q.content_mask.bounds.top().0 - f32::from(field.bottom()) * scale).abs() < 1.
                && q.content_mask.bounds.size.width.0 >= f32::from(field.size.width) * scale - 1.));
            for (row, selector) in [
                (field, "settings-control-Device name"),
                (startup, "settings-control-Start with Windows"),
                (dark, "settings-control-Dark mode"),
            ] {
                let control = cx.debug_bounds(selector).unwrap();
                assert!(panel.top() < row.top() && row.bottom() < panel.bottom());
                assert!(row.top() < control.top() && control.bottom() < row.bottom());
                assert_eq!(row.right(), control.right());
                // 1 px panel border + 14 px panel padding on both sides.
                assert_eq!(row.left() - panel.left(), px(15.));
                assert_eq!(panel.right() - control.right(), px(15.));
            }
        }
    }

    #[gpui::test]
    async fn section_tabs_stay_in_one_row_above_the_form(cx: &mut TestAppContext) {
        let (page, mut cx) = settings_window(cx).await;
        let tab_bounds = |cx: &mut VisualTestContext| {
            SECTIONS.map(|(_, _, _, selector)| cx.debug_bounds(selector).unwrap())
        };
        // Usable space after the title bar and gutters, including 760x520 at 125%.
        for (width, height) in [
            (592., 356.),
            (744., 460.),
            (760., 520.),
            (1180., 760.),
            (1424., 848.),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            draw(&mut cx);
            let initial = tab_bounds(&mut cx);
            let track = cx.debug_bounds("settings-tabs").unwrap();
            let form = cx.debug_bounds("settings-scroll").unwrap();
            assert!(form.left() >= px(16.) && form.right() <= px(width - 16.));
            assert!(
                track.left() >= form.left()
                    && track.right() <= form.right()
                    && track.bottom() < form.top(),
                "settings tab track at {width}: {track:?} vs {form:?}"
            );
            assert!(
                track.left() < initial[0].left()
                    && initial[SECTIONS.len() - 1].right() < track.right()
            );
            assert!(track.top() < initial[0].top() && initial[0].bottom() < track.bottom());
            assert!(cx.debug_bounds("settings-save-bar").is_none());
            assert!(cx.debug_bounds("settings-version").is_none());
            assert!(cx.debug_bounds("save-settings").is_none());
            if width >= 1180. {
                assert!(
                    track.size.width < form.size.width - px(100.),
                    "settings tab track stretched awkwardly at {width}: {track:?}"
                );
            }
            for pair in initial.windows(2) {
                assert_eq!(pair[0].top(), pair[1].top());
                assert!(pair[0].right() < pair[1].left());
            }
            for (section, _, _, selector) in SECTIONS {
                click(&mut cx, selector);
                assert!(page.read_with(&cx, |page, _| page.section == section));
                assert_eq!(tab_bounds(&mut cx), initial, "settings tabs shifted");
                let tab = cx.debug_bounds(selector).unwrap();
                assert_eq!(tab.size.height, px(29.));
                assert!(tab.left() >= form.left() && tab.right() <= form.right());
                assert!(tab.bottom() < form.top());
                assert!(form.bottom() <= px(height));
            }
        }
    }

    #[gpui::test]
    async fn edits_autosave_across_navigation_and_errors_stay_visible(cx: &mut TestAppContext) {
        let (page, mut cx) = settings_window(cx).await;
        cx.simulate_resize(gpui::size(px(592.), px(356.)));
        draw(&mut cx);
        assert!(cx.debug_bounds("save-settings").is_none());
        assert!(cx.debug_bounds("discard-settings").is_none());
        assert!(cx.debug_bounds("settings-save-bar").is_none());
        assert!(cx.debug_bounds("settings-version").is_none());
        let form = cx.debug_bounds("settings-scroll").unwrap();
        cx.simulate_event(gpui::ScrollEvent {
            position: form.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
            ..Default::default()
        });
        draw(&mut cx);
        click(&mut cx, "settings-row-Watch clipboard for links");
        assert!(page.read_with(&cx, |page, _| page.saved.clipboard_watcher));
        assert!(page.read_with(&cx, |page, _| page.draft == Settings::from(&page.saved)));
        click(&mut cx, "settings-downloads");
        let policy_track = cx.debug_bounds("settings-group-Duplicate files").unwrap();
        let keep_both = cx.debug_bounds("policy-keep-both").unwrap();
        let skip = cx.debug_bounds("policy-skip").unwrap();
        assert!(policy_track.left() < keep_both.left() && skip.right() < policy_track.right());
        assert!(policy_track.top() < keep_both.top() && skip.bottom() < policy_track.bottom());
        assert_eq!(keep_both.top(), skip.top());
        click(&mut cx, "policy-skip");
        assert_eq!(
            page.read_with(&cx, |page, _| page.saved.conflict_policy),
            ConflictPolicy::Skip
        );
        let form = cx.debug_bounds("settings-scroll").unwrap();
        cx.simulate_event(gpui::ScrollEvent {
            position: form.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
            ..Default::default()
        });
        draw(&mut cx);
        let unit = cx.debug_bounds("speed-unit-gb").unwrap();
        assert!(unit.right() <= form.right() && unit.bottom() <= form.bottom());
        click(&mut cx, "speed-unit-gb");
        assert_eq!(
            page.read_with(&cx, |page, _| page.speed_unit),
            SpeedUnit::Gb
        );
        click(&mut cx, "settings-advanced");
        page.update_in(&mut cx, |page, window, cx| {
            assert_eq!(page.saved.conflict_policy, ConflictPolicy::Skip);
            assert_eq!(page.speed_unit, SpeedUnit::Gb);
            page.port.update(cx, |input, cx| {
                input.set_value("80", window, cx);
                cx.emit(InputEvent::Change);
            });
        });
        draw(&mut cx);
        assert!(page.read_with(&cx, |page, _| page.port_text == "80"));
        assert!(page.read_with(&cx, |page, _| page.error.is_none()));
        cx.executor().advance_clock(Duration::from_millis(399));
        draw(&mut cx);
        assert!(page.read_with(&cx, |page, _| page.error.is_none()));
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        draw(&mut cx);
        let error = cx.debug_bounds("settings-error").unwrap();
        let form = cx.debug_bounds("settings-scroll").unwrap();
        assert!(error.top() >= form.bottom());
        assert!(error.bottom() <= px(356. - 16.));
        assert!(!page.read_with(&cx, |page, _| page.saved.port == 80));

        // Blur or Enter flushes a pending edit immediately and clears the error
        // once the value is valid.
        page.update_in(&mut cx, |page, window, cx| {
            page.port.update(cx, |input, cx| {
                input.set_value("8080", window, cx);
                cx.emit(InputEvent::Change);
                cx.emit(InputEvent::Blur);
            });
        });
        draw(&mut cx);
        assert_eq!(page.read_with(&cx, |page, _| page.saved.port), 8080);
        assert!(cx.debug_bounds("settings-error").is_none());
        assert!(page.read_with(&cx, |page, _| page.port_text == "8080"));

        // The 400 ms debounce saves valid text without needing a blur.
        page.update_in(&mut cx, |page, window, cx| {
            page.port.update(cx, |input, cx| {
                input.set_value("9090", window, cx);
                cx.emit(InputEvent::Change);
            });
        });
        draw(&mut cx);
        assert_eq!(page.read_with(&cx, |page, _| page.saved.port), 8080);
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        draw(&mut cx);
        assert_eq!(page.read_with(&cx, |page, _| page.saved.port), 9090);
    }

    #[gpui::test]
    async fn dark_mode_switch_applies_immediately_without_touching_settings(
        cx: &mut TestAppContext,
    ) {
        let (page, mut cx) = settings_window(cx).await;
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        draw(&mut cx);
        let initial = crate::theme::dark_mode();
        let row = cx.debug_bounds("settings-row-Dark mode").unwrap();
        let panel = cx.debug_bounds("settings-panel-Application").unwrap();
        assert!(panel.contains(&row.center()));
        assert!(cx.debug_bounds("settings-control-Dark mode").is_some());

        click(&mut cx, "settings-row-Dark mode");
        assert_eq!(crate::theme::dark_mode(), !initial);
        assert!(page.read_with(&cx, |page, _| page.draft == Settings::from(&page.saved)));
        click(&mut cx, "settings-control-Dark mode");
        assert_eq!(crate::theme::dark_mode(), initial);
        assert!(page.read_with(&cx, |page, _| page.draft == Settings::from(&page.saved)));
    }

    #[test]
    fn settings_row_icons_use_distinct_solid_colors() {
        let general = [
            "App updates",
            "Device name",
            "Start with Windows",
            "Dark mode",
            "Watch clipboard for links",
            "Notify when download completes",
        ];
        let colors: std::collections::HashSet<u32> = general
            .iter()
            .map(|title| {
                let (_, color) = SettingsPage::row_badge(title).unwrap();
                let hsla: gpui::Hsla = gpui::rgb(color).into();
                assert_eq!(hsla.a, 1.0, "{title} badge must be solid");
                color
            })
            .collect();
        assert_eq!(colors.len(), general.len());
    }

    #[gpui::test]
    async fn about_and_licenses_tabs_are_separate_and_hammerscale_logo_opens_site(
        cx: &mut TestAppContext,
    ) {
        let (_page, mut cx) = settings_window(cx).await;
        cx.simulate_resize(gpui::size(px(1180.), px(1000.)));
        draw(&mut cx);
        click(&mut cx, "settings-about");
        let version = cx.debug_bounds("about-version").unwrap();
        let license = cx.debug_bounds("about-license").unwrap();
        let source = cx.debug_bounds("open-source-code").unwrap();
        let version_row = cx.debug_bounds("settings-row-Version").unwrap();
        let license_row = cx.debug_bounds("settings-row-License").unwrap();
        let source_row = cx.debug_bounds("settings-row-Source code").unwrap();
        assert!(version_row.contains(&version.center()));
        assert!(license_row.contains(&license.center()));
        assert!(source_row.contains(&source.center()));
        assert!(version.top() > version_row.top() && version.bottom() < version_row.bottom());
        assert!(license.top() > license_row.top() && license.bottom() < license_row.bottom());
        assert!(cx.debug_bounds("settings-license-Tokio").is_none());
        assert!(cx.debug_bounds("about-hammerscale-link").is_none());

        let attribution = cx.debug_bounds("about-hammerscale").unwrap();
        let logo = cx.debug_bounds("about-hammerscale-logo").unwrap();
        let form = cx.debug_bounds("settings-scroll").unwrap();
        assert!(logo.top() > attribution.top() && logo.bottom() <= attribution.bottom());
        assert!(attribution.right() <= form.right() && attribution.bottom() <= form.bottom());

        cx.simulate_click(source.center(), Default::default());
        draw(&mut cx);
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/qaizxr/siphon")
        );
        cx.simulate_click(logo.center(), Default::default());
        draw(&mut cx);
        assert_eq!(cx.opened_url().as_deref(), Some("https://hammerscale.net"));

        click(&mut cx, "settings-licenses");
        assert!(cx.debug_bounds("settings-license-Tokio").is_some());
        assert!(
            cx.debug_bounds("settings-license-Fluent System Icons")
                .is_some()
        );
        assert!(cx.debug_bounds("about-hammerscale").is_none());
    }

    #[gpui::test]
    async fn section_tabs_accept_keyboard_activation(cx: &mut TestAppContext) {
        let (page, mut cx) = settings_window(cx).await;
        draw(&mut cx);
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
        });
        draw(&mut cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert!(page.read_with(&cx, |page, _| page.section == Section::Downloads));
    }
}
