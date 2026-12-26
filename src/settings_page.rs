//! Settings page: preferences form.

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
    action_button, error_line, format_when, item_list, muted, page_frame, run_async,
    subscribe_events, toggle, window_action_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Downloads,
    Torrents,
    Transfers,
    Advanced,
}

const SECTIONS: [(Section, &str, &str, &str); 5] = [
    (
        Section::General,
        "General",
        "icons/settings.svg",
        "settings-general",
    ),
    (
        Section::Downloads,
        "Downloads",
        "icons/download.svg",
        "settings-downloads",
    ),
    (
        Section::Torrents,
        "Torrents",
        "icons/magnet.svg",
        "settings-torrents",
    ),
    (
        Section::Transfers,
        "Transfers",
        "icons/transfer.svg",
        "settings-transfers",
    ),
    (
        Section::Advanced,
        "Advanced",
        "icons/thunderbolt.svg",
        "settings-advanced",
    ),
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
    let value = kbps as f64 / unit.factor();
    let mut text = format!("{value:.6}");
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
    saved_message: Option<SharedString>,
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
        let saved = prefs::snapshot();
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

        cx.subscribe(&device_name, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.draft.device_name = page.device_name.read(cx).value().to_string();
                page.saved_message = None;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&port, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.port_text = page.port.read(cx).value().to_string();
                page.saved_message = None;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&max_concurrent, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.max_text = page.max_concurrent.read(cx).value().to_string();
                page.saved_message = None;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&speed_limit, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.speed_text = page.speed_limit.read(cx).value().to_string();
                page.saved_message = None;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&upload_limit, |page, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                page.upload_text = page.upload_limit.read(cx).value().to_string();
                page.saved_message = None;
                cx.notify();
            }
        })
        .detach();

        subscribe_events(
            cx,
            &["prefs-updated", "peers-updated"],
            |page, _payload, cx| {
                page.saved = prefs::snapshot();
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
            saved_message: None,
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

    fn is_dirty(&self) -> bool {
        let saved = &self.saved;
        self.draft != Settings::from(saved)
            || self.port_text != saved.port.to_string()
            || self.max_text != saved.max_concurrent_downloads.to_string()
            || self.speed_text != format_limit(saved.speed_limit_kbps, self.speed_unit)
            || self.upload_text != format_limit(saved.upload_limit_kbps, self.upload_unit)
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.saved.clone();
        self.device_name.update(cx, |state, cx| {
            state.set_value(saved.device_name.clone(), window, cx)
        });
        self.port.update(cx, |state, cx| {
            state.set_value(saved.port.to_string(), window, cx)
        });
        self.max_concurrent.update(cx, |state, cx| {
            state.set_value(saved.max_concurrent_downloads.to_string(), window, cx)
        });
        self.speed_text = format_limit(saved.speed_limit_kbps, self.speed_unit);
        self.upload_text = format_limit(saved.upload_limit_kbps, self.upload_unit);
        let speed_text = self.speed_text.clone();
        self.speed_limit
            .update(cx, |state, cx| state.set_value(speed_text, window, cx));
        let upload_text = self.upload_text.clone();
        self.upload_limit
            .update(cx, |state, cx| state.set_value(upload_text, window, cx));
        self.port_text = saved.port.to_string();
        self.max_text = saved.max_concurrent_downloads.to_string();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = Settings::from(&self.saved);
        self.sync_inputs(window, cx);
        self.error = None;
        self.saved_message = None;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fail = |page: &mut Self, cx: &mut Context<Self>, message: String| {
            page.error = Some(message.into());
            page.saved_message = None;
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

        if let Err(message) = std::fs::create_dir_all(&next.download_dir) {
            return fail(
                self,
                cx,
                format!("Cannot create download folder: {message}"),
            );
        }

        let previous = prefs::snapshot();
        let startup_changed = next.start_with_windows != previous.start_with_windows;
        if startup_changed
            && let Err(err) = platform::set_start_with_windows(next.start_with_windows)
        {
            return fail(self, cx, err);
        }
        let result = prefs::update(|current| next.apply(current));
        if result.is_err()
            && startup_changed
            && let Err(rollback) = platform::set_start_with_windows(previous.start_with_windows)
        {
            eprintln!("Failed to roll back start_with_windows: {rollback}");
        }

        match result {
            Ok(saved) => {
                if saved.port != previous.port {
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
                self.saved = saved.clone();
                self.draft = Settings::from(&saved);
                self.sync_inputs(window, cx);
                self.error = None;
                self.saved_message = Some("Settings saved.".into());
                window.refresh();
            }
            Err(message) => {
                self.error = Some(message.into());
                self.saved_message = None;
            }
        }
        cx.notify();
    }

    fn set_speed_unit(&mut self, unit: SpeedUnit, window: &mut Window, cx: &mut Context<Self>) {
        let kbps = parse_limit(&self.speed_text, self.speed_unit).unwrap_or(0);
        self.speed_unit = unit;
        self.speed_text = format_limit(kbps, unit);
        let text = self.speed_text.clone();
        self.speed_limit
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn set_upload_unit(&mut self, unit: SpeedUnit, window: &mut Window, cx: &mut Context<Self>) {
        let kbps = parse_limit(&self.upload_text, self.upload_unit).unwrap_or(0);
        self.upload_unit = unit;
        self.upload_text = format_limit(kbps, unit);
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
        }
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
        let heading = title.into();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(2.))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(heading),
                    )
                    .when_some(trailing, |el, right| el.child(right)),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(item_list(theme, rows)),
            )
    }

    fn setting_row(
        title: &'static str,
        description: Option<String>,
        control: impl IntoElement,
        theme: &Palette,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .min_h(px(52.))
            .px(px(2.))
            .py(px(11.))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .when_some(description, |el, desc| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(desc),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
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
            page.saved_message = None;
            cx.notify();
        };
        div()
            .id(SharedString::from(format!("setting-row-{title}")))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .min_h(px(48.))
            .px(px(2.))
            .py(px(11.))
            .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
            .on_click(cx.listener(move |page, _, _, cx| change(page, cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .when_some(description, |el, desc| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(desc),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("setting-toggle-wrap-{title}")))
                    .flex_shrink_0()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(toggle(
                        format!("setting-{title}"),
                        checked,
                        theme,
                        cx,
                        change,
                    )),
            )
            .into_any_element()
    }

    fn option_button(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let seg = crate::ui::segment(id, selected, theme)
            .on_click(cx.listener(move |page, _, window, cx| {
                action(page, window, cx);
                page.saved_message = None;
                cx.notify();
            }))
            .child(crate::ui::label(label));
        crate::ui::animated_segment(
            seg,
            SharedString::from(format!("spring-{id}")),
            selected,
            theme,
        )
    }

    fn sidebar(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let version = env!("CARGO_PKG_VERSION");

        crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.))
                    .p(px(12.))
                    .child(crate::ui::sidebar_heading("Preferences", theme))
                    .children(
                        SECTIONS
                            .into_iter()
                            .map(|(section, label, icon, selector)| {
                                let active = self.section == section;
                                crate::ui::sidebar_nav_row(
                                    SharedString::from(format!("settings-tab-{label}")),
                                    ("spring-settings-nav", section as usize),
                                    Some(icon),
                                    label,
                                    None,
                                    active,
                                    false,
                                    theme,
                                    cx.listener(move |page, _, _, cx| {
                                        if page.section != section {
                                            page.section = section;
                                            cx.notify();
                                        }
                                    }),
                                    Some(selector),
                                )
                            }),
                    ),
            )
            .child(
                crate::ui::sidebar_footer(theme)
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(crate::ui::label(format!("Siphon Desktop {version}"))),
            )
    }
}
mod updates;
mod views;
impl Render for SettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let dirty = self.is_dirty();

        div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(self.sidebar(theme, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(
                        page_frame("settings-scroll", theme)
                            .px(px(28.))
                            .py(px(22.))
                            .gap(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .w_full()
                                    .max_w(px(740.))
                                    .gap(px(18.))
                                    .when_some(self.error.clone(), |el, error| {
                                        el.child(error_line(error, theme))
                                    })
                                    .child(crate::ui::fade_in_view(
                                        ("settings-section", self.section as usize),
                                        div().child(match self.section {
                                            Section::General => {
                                                self.general_section(theme, cx).into_any_element()
                                            }
                                            Section::Downloads => {
                                                self.downloads_section(theme, cx).into_any_element()
                                            }
                                            Section::Torrents => {
                                                self.torrents_section(theme, cx).into_any_element()
                                            }
                                            Section::Transfers => {
                                                self.transfers_section(theme, cx).into_any_element()
                                            }
                                            Section::Advanced => {
                                                self.advanced_section(theme, cx).into_any_element()
                                            }
                                        }),
                                    )),
                            ),
                    )
                    .when(dirty || self.saved_message.is_some(), |el| {
                        el.child(
                            div()
                                .debug_selector(|| "settings-save-bar".to_owned())
                                .flex()
                                .items_center()
                                .justify_between()
                                .flex_shrink_0()
                                .h(px(52.))
                                .px(px(28.))
                                .bg(theme.card)
                                .border_t_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .text_size(px(12.))
                                        .when(dirty, |el| {
                                            el.font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.warning)
                                                .child(crate::ui::label("Unsaved changes"))
                                        })
                                        .when(!dirty, |el| {
                                            el.when_some(self.saved_message.clone(), |el, msg| {
                                                el.gap(px(6.))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.success)
                                                    .child(
                                                        svg()
                                                            .path("icons/check.svg")
                                                            .size(px(13.))
                                                            .text_color(theme.success),
                                                    )
                                                    .child(crate::ui::label(msg.to_string()))
                                            })
                                        }),
                                )
                                .child(div().flex().items_center().h(px(29.)).gap(px(8.)).when(
                                    dirty,
                                    |el| {
                                        el.child(window_action_button(
                                            "discard-settings",
                                            "Discard",
                                            false,
                                            theme,
                                            cx,
                                            |page, window, cx| page.discard(window, cx),
                                        ))
                                        .child(
                                            window_action_button(
                                                "save-settings",
                                                "Save changes",
                                                true,
                                                theme,
                                                cx,
                                                |page, window, cx| page.save(window, cx),
                                            ),
                                        )
                                    },
                                )),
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

    #[gpui::test]
    async fn renders_every_section(cx: &mut TestAppContext) {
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

        let tab_bounds = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            SECTIONS.map(|(_, _, _, selector)| cx.debug_bounds(selector).unwrap())
        };
        let initial = tab_bounds(&mut cx);
        for section in [
            Section::General,
            Section::Downloads,
            Section::Torrents,
            Section::Transfers,
            Section::Advanced,
        ] {
            page.update_in(&mut cx, |page, _window, cx| {
                page.section = section;
                cx.notify();
            });
            assert_eq!(tab_bounds(&mut cx), initial, "settings tabs shifted");
        }
    }
}
