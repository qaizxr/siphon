use super::*;
use siphon_core::{
    async_rt,
    format::format_bytes,
    updater::{self, DownloadProgress, StagedUpdate, Update},
};
use std::time::Duration;

const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, Default)]
enum InstallState {
    #[default]
    Idle,
    Downloading(DownloadProgress),
    Ready(StagedUpdate),
    Restarting,
    Failed,
}

type CheckOutcome = Result<Option<(Update, bool, Option<StagedUpdate>)>, String>;
type UpdaterAction = fn(&mut Updater, &mut Context<Updater>);

/// Owned by Settings for the lifetime of the window. The shell renders its
/// compact sidebar footer card without floating over page content or stealing focus.
#[derive(Default)]
pub(crate) struct Updater {
    available: Option<Update>,
    in_app_capable: bool,
    install: InstallState,
    download_gen: u64,
    checking: bool,
    failed: bool,
    show_notice: bool,
    next_check: Option<gpui::Task<()>>,
    download_task: Option<gpui::Task<()>>,
    progress_task: Option<gpui::Task<()>>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

impl Updater {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        if let Some(task) = async_rt::try_spawn(async {
            let _ = tokio::task::spawn_blocking(updater::cleanup_stale_updates).await;
        }) {
            drop(task);
        }
        let mut updater = Self::default();
        updater.check(cx);
        updater
    }

    fn is_busy_installing(&self) -> bool {
        matches!(
            self.install,
            InstallState::Downloading(_) | InstallState::Restarting
        )
    }

    fn schedule_next_check(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.next_check = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, Self::check).ok();
        }));
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        if self.is_busy_installing() {
            self.schedule_next_check(RETRY_INTERVAL, cx);
            return;
        }
        let Some(task) = async_rt::try_spawn(async {
            let Some((update, dismissed)) = updater::check_update().await? else {
                return Ok(None);
            };
            let staged = updater::find_staged_update(&update).await;
            Ok(Some((update, dismissed, staged)))
        }) else {
            return; // No backend runtime in GPUI tests.
        };
        self.checking = true;
        self.next_check = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
            this.update(cx, |state, cx| state.finish(result, cx)).ok();
        })
        .detach();
    }

    fn finish(&mut self, result: CheckOutcome, cx: &mut Context<Self>) {
        self.checking = false;
        if self.is_busy_installing() {
            let delay = if result.is_ok() {
                CHECK_INTERVAL
            } else {
                RETRY_INTERVAL
            };
            self.schedule_next_check(delay, cx);
            cx.notify();
            return;
        }

        self.failed = result.is_err();
        let delay = match result {
            Ok(latest) => {
                if let Some((update, dismissed, staged)) = latest {
                    let is_new_version = self
                        .available
                        .as_ref()
                        .is_none_or(|old| old.version() != update.version());
                    if is_new_version {
                        self.download_gen = self.download_gen.wrapping_add(1);
                        self.show_notice = !dismissed;
                        self.install = InstallState::Idle;
                        updater::cancel_scheduled_install();
                    }
                    self.in_app_capable = update.can_in_app_update();
                    if let Some(staged) = staged {
                        self.in_app_capable = true;
                        self.install = InstallState::Ready(staged);
                    } else if matches!(self.install, InstallState::Ready(_)) {
                        // Invalidate stale Ready state if the staged installer was
                        // deleted, quarantined, or failed re-verification on disk.
                        self.install = InstallState::Idle;
                        updater::cancel_scheduled_install();
                    }
                    self.available = Some(update);
                } else {
                    self.download_gen = self.download_gen.wrapping_add(1);
                    self.available = None;
                    self.in_app_capable = false;
                    self.install = InstallState::Idle;
                    self.show_notice = false;
                    updater::cancel_scheduled_install();
                }
                CHECK_INTERVAL
            }
            Err(err) => {
                log::debug!("Could not check for Siphon updates: {err}");
                // Keep a previously verified link or staged update available while offline.
                RETRY_INTERVAL
            }
        };
        self.schedule_next_check(delay, cx);
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.show_notice = false;
        if let Some(update) = self.available.clone() {
            async_rt::try_spawn(async move {
                if let Err(err) = update.dismiss() {
                    log::debug!("Could not save dismissed update: {err}");
                }
            });
        }
        cx.notify();
    }

    fn hide_notice(&mut self, cx: &mut Context<Self>) {
        self.show_notice = false;
        cx.notify();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = &self.available {
            cx.open_url(update.url());
            self.dismiss(cx);
        }
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        if !self.in_app_capable || self.checking || self.is_busy_installing() {
            return;
        }
        if matches!(self.install, InstallState::Ready(_)) {
            self.restart_to_update(cx);
            return;
        }
        let Some(update) = self.available.clone() else {
            return;
        };
        let expected_version = update.version().clone();
        let initial = DownloadProgress {
            downloaded: 0,
            total: update.signed_package().and_then(|pkg| pkg.size),
        };
        let (tx, mut rx) = tokio::sync::watch::channel(initial);
        let Some(task) = async_rt::try_spawn(async move {
            updater::download_update(&update, move |progress| {
                let _ = tx.send(progress);
            })
            .await
        }) else {
            return; // No backend runtime in GPUI tests.
        };
        self.download_gen = self.download_gen.wrapping_add(1);
        let gen_id = self.download_gen;
        self.abort_handle = Some(task.abort_handle());
        self.install = InstallState::Downloading(initial);
        self.failed = false;

        self.progress_task = Some(cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let progress = *rx.borrow();
                if this
                    .update(cx, |state, cx| {
                        if state.download_gen == gen_id
                            && matches!(state.install, InstallState::Downloading(_))
                        {
                            state.install = InstallState::Downloading(progress);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));

        self.download_task = Some(cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(outcome) => outcome,
                Err(err) if err.is_cancelled() => return,
                Err(err) => Err(err.to_string()),
            };
            this.update(cx, |state, cx| {
                state.finish_download(gen_id, &expected_version, result, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn finish_download(
        &mut self,
        gen_id: u64,
        expected_version: &semver::Version,
        result: Result<StagedUpdate, String>,
        cx: &mut Context<Self>,
    ) {
        if self.download_gen != gen_id
            || !matches!(self.install, InstallState::Downloading(_))
            || !self
                .available
                .as_ref()
                .is_some_and(|u| u.version() == expected_version)
        {
            return;
        }
        self.download_task = None;
        self.progress_task = None;
        self.abort_handle = None;
        match result {
            Ok(staged) if &staged.version == expected_version => {
                self.install = InstallState::Ready(staged);
                self.show_notice = true;
            }
            Ok(_) => {
                log::warn!("Discarded staged update whose version did not match active release");
                self.install = InstallState::Failed;
            }
            Err(err) => {
                log::warn!("Siphon update download failed: {err}");
                self.install = InstallState::Failed;
            }
        }
        cx.notify();
    }

    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.install, InstallState::Downloading(_)) {
            return;
        }
        self.download_gen = self.download_gen.wrapping_add(1);
        if let Some(handle) = self.abort_handle.take() {
            handle.abort();
        }
        self.download_task = None;
        self.progress_task = None;
        self.install = InstallState::Idle;
        cx.notify();
    }

    fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        let InstallState::Ready(staged) = self.install.clone() else {
            return;
        };
        let expected_version = staged.version.clone();
        self.download_gen = self.download_gen.wrapping_add(1);
        let gen_id = self.download_gen;
        let staged_for_check = staged.clone();
        let Some(task) = async_rt::try_spawn(async move {
            updater::verify_staged_before_restart(&staged_for_check).await
        }) else {
            // No backend runtime in GPUI tests.
            updater::schedule_install_on_exit(staged);
            cx.quit();
            return;
        };
        self.install = InstallState::Restarting;
        self.download_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
            this.update(cx, |state, cx| {
                state.finish_restart_check(gen_id, &expected_version, staged, result, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn finish_restart_check(
        &mut self,
        gen_id: u64,
        expected_version: &semver::Version,
        staged: StagedUpdate,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if self.download_gen != gen_id
            || !matches!(self.install, InstallState::Restarting)
            || !self
                .available
                .as_ref()
                .is_some_and(|u| u.version() == expected_version)
        {
            return;
        }
        self.download_task = None;
        match result {
            Ok(()) => {
                updater::schedule_install_on_exit(staged);
                cx.quit();
            }
            Err(err) => {
                log::warn!("Staged Siphon update failed pre-restart verification: {err}");
                updater::cancel_scheduled_install();
                self.install = InstallState::Failed;
                self.show_notice = true;
                cx.notify();
            }
        }
    }

    /// Renders the updater tucked into the sidebar footer above Settings.
    /// In compact rail mode, collapses to a single icon button with a status
    /// dot and descriptive tooltip.
    pub(crate) fn sidebar_widget(
        &self,
        entity: Entity<Self>,
        compact: bool,
        theme: &Palette,
    ) -> Option<gpui::AnyElement> {
        let update = self.available.as_ref()?;
        if !self.show_notice && !self.is_busy_installing() {
            return None;
        }
        let version = update.version();
        if compact {
            return Some(self.sidebar_rail_button(entity, update, theme));
        }

        let focus_shadow = crate::ui::focus_ring(theme);
        let close_btn =
            |id: &'static str, aria: &'static str, action: fn(&mut Self, &mut Context<Self>)| {
                let entity = entity.clone();
                let hover_bg = theme.surface_hover;
                let focus_shadow = focus_shadow.clone();
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .role(gpui::Role::Button)
                    .aria_label(aria)
                    .tab_index(0)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(20.))
                    .rounded(px(6.))
                    .text_color(theme.muted_foreground)
                    .hover(move |s| s.bg(hover_bg).text_color(theme.foreground))
                    .focus_visible(move |s| s.shadow(focus_shadow.clone()))
                    .on_click(move |_, _, cx| entity.update(cx, action))
                    .child(svg().path("icons/close.svg").size(px(11.)))
            };

        let card_btn = |id: &'static str,
                        label: &'static str,
                        primary: bool,
                        action: fn(&mut Self, &mut Context<Self>)| {
            let entity = entity.clone();
            let bg = if primary { theme.primary } else { theme.muted };
            let hover_bg = if primary {
                theme.primary_hover
            } else {
                theme.surface_hover
            };
            let fg = if primary {
                theme.primary_foreground
            } else {
                theme.foreground
            };
            let border = if primary {
                gpui::transparent_black()
            } else {
                theme.control_border
            };
            let focus_shadow = focus_shadow.clone();
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .role(gpui::Role::Button)
                .tab_index(0)
                .cursor_pointer()
                .w_full()
                .h(px(26.))
                .px(px(8.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
                .focus_visible(move |s| s.shadow(focus_shadow.clone()))
                .on_click(move |_, _, cx| entity.update(cx, action))
                .child(label)
        };

        let dot = |color: gpui::Hsla| {
            div()
                .size(px(7.))
                .rounded(px(99.))
                .flex_shrink_0()
                .bg(color)
        };

        let (header, progress_ratio, action_row): (gpui::Div, Option<f32>, Option<gpui::Div>) =
            match &self.install {
                InstallState::Idle => {
                    let action = if self.in_app_capable {
                        card_btn("update-download", "Update", true, Self::start_download)
                    } else {
                        card_btn("update-open", link_label(update), true, Self::open)
                    };
                    (
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(dot(theme.primary))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child(format!("v{version} available")),
                                    ),
                            )
                            .child(close_btn("update-dismiss", "Dismiss update", Self::dismiss)),
                        None,
                        Some(div().flex().items_center().child(action)),
                    )
                }
                InstallState::Downloading(progress) => {
                    let right_label = if let Some(total) = progress.total.filter(|&len| len > 0) {
                        let pct = (progress.downloaded.saturating_mul(100) / total).min(100);
                        format!("{pct}%")
                    } else if progress.downloaded > 0 {
                        format_bytes(progress.downloaded)
                    } else {
                        String::new()
                    };
                    let ratio = progress
                        .total
                        .filter(|&len| len > 0)
                        .map(|total| (progress.downloaded as f32 / total as f32).clamp(0.0, 1.0));
                    (
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Downloading…"),
                            )
                            .when(!right_label.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child(right_label),
                                )
                            }),
                        ratio,
                        Some(div().flex().items_center().child(card_btn(
                            "update-cancel",
                            "Cancel",
                            false,
                            Self::cancel_download,
                        ))),
                    )
                }
                InstallState::Ready(_) => (
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(dot(theme.success))
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(format!("v{version} ready")),
                                ),
                        )
                        .child(close_btn(
                            "update-later",
                            "Hide update notice",
                            Self::hide_notice,
                        )),
                    None,
                    Some(div().flex().items_center().child(card_btn(
                        "update-restart",
                        "Restart to update",
                        true,
                        Self::restart_to_update,
                    ))),
                ),
                InstallState::Restarting => (
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(dot(theme.success))
                        .child(
                            div()
                                .truncate()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(format!("Preparing v{version}…")),
                        ),
                    None,
                    None,
                ),
                InstallState::Failed => (
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(dot(theme.destructive))
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child("Update failed"),
                                ),
                        )
                        .child(close_btn("update-dismiss", "Dismiss update", Self::dismiss)),
                    None,
                    Some(div().flex().items_center().child(card_btn(
                        "update-retry",
                        "Retry",
                        true,
                        Self::start_download,
                    ))),
                ),
            };

        Some(
            div()
                .debug_selector(|| "update-notice".to_owned())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(7.))
                .p(px(10.))
                .mb(px(8.))
                .rounded(px(crate::ui::CARD_RADIUS))
                .bg(theme.card)
                .border_1()
                .border_color(theme.border)
                .text_color(theme.foreground)
                .text_size(px(12.))
                .child(
                    div()
                        .id("update-notice-text")
                        .role(gpui::Role::Status)
                        .child(header),
                )
                .when_some(progress_ratio, |card, ratio| {
                    card.child(
                        div()
                            .w_full()
                            .h(px(3.))
                            .rounded(px(2.))
                            .bg(theme.progress_track)
                            .overflow_hidden()
                            .child(div().h_full().w(gpui::relative(ratio)).bg(theme.primary)),
                    )
                })
                .when_some(action_row, |card, row| card.child(row))
                .into_any_element(),
        )
    }

    fn sidebar_rail_button(
        &self,
        entity: Entity<Self>,
        update: &Update,
        theme: &Palette,
    ) -> gpui::AnyElement {
        let version = update.version();
        let (id, icon, dot_color, tooltip_text, action): (
            &'static str,
            &'static str,
            gpui::Hsla,
            String,
            Option<UpdaterAction>,
        ) = match &self.install {
            InstallState::Idle if self.in_app_capable => (
                "update-download",
                "icons/download.svg",
                theme.primary,
                format!("Siphon v{version} available — click to download"),
                Some(Self::start_download),
            ),
            InstallState::Idle => (
                "update-open",
                "icons/download.svg",
                theme.primary,
                format!("Siphon v{version} available — {}", link_label(update)),
                Some(Self::open),
            ),
            InstallState::Downloading(progress) => (
                "update-cancel",
                "icons/download.svg",
                theme.primary,
                format!(
                    "{} — click to cancel",
                    format_download_progress(version, *progress)
                ),
                Some(Self::cancel_download),
            ),
            InstallState::Ready(_) => (
                "update-restart",
                "icons/refresh.svg",
                theme.success,
                format!("Siphon v{version} ready — click to restart and update"),
                Some(Self::restart_to_update),
            ),
            InstallState::Restarting => (
                "update-restarting",
                "icons/refresh.svg",
                theme.success,
                format!("Preparing Siphon v{version}…"),
                None,
            ),
            InstallState::Failed => (
                "update-retry",
                "icons/alert.svg",
                theme.destructive,
                format!("Couldn’t download Siphon v{version} — click to retry"),
                Some(Self::start_download),
            ),
        };

        let hover_bg = theme.sidebar_accent;
        let focus_shadow = crate::ui::focus_ring(theme);
        let aria = tooltip_text.clone();
        let mut btn = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .role(gpui::Role::Button)
            .aria_label(aria)
            .tab_index(0)
            .cursor_pointer()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(40.))
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .bg(theme.selection)
            .text_color(theme.sidebar_accent_foreground)
            .hover(move |s| s.bg(hover_bg))
            .focus_visible(move |s| s.shadow(focus_shadow.clone()))
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tooltip_text.clone()).build(window, cx)
            })
            .child(svg().path(icon).size(px(18.)))
            .child(
                div()
                    .absolute()
                    .top(px(7.))
                    .right(px(11.))
                    .size(px(7.))
                    .rounded(px(99.))
                    .bg(dot_color),
            );
        if let Some(action) = action {
            btn = btn.on_click(move |_, _, cx| entity.update(cx, action));
        }

        div()
            .debug_selector(|| "update-notice".to_owned())
            .flex_shrink_0()
            .mb(px(6.))
            .child(btn)
            .into_any_element()
    }
}

fn link_label(update: &Update) -> &'static str {
    if update.has_installer() {
        "Get installer"
    } else {
        "View release"
    }
}

fn format_download_progress(version: &semver::Version, progress: DownloadProgress) -> String {
    if let Some(total) = progress.total.filter(|&len| len > 0) {
        let pct = (progress.downloaded.saturating_mul(100) / total).min(100);
        format!("Downloading v{version}… {pct}%")
    } else if progress.downloaded > 0 {
        format!(
            "Downloading v{version}… {}",
            format_bytes(progress.downloaded)
        )
    } else {
        format!("Downloading v{version}…")
    }
}

fn button<T: 'static>(
    id: &'static str,
    label: &'static str,
    primary: bool,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = palette();
    action_button(id, label, primary, theme, cx, action)
        .debug_selector(move || id.to_string())
        .tab_index(0)
}

impl SettingsPage {
    pub(super) fn update_row(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let state = self.updater.read(cx);
        let checking = state.checking;
        let in_app = state.in_app_capable;
        let available = state.available.clone();
        let install = state.install.clone();
        let failed = state.failed;

        let status = if checking {
            "Checking for updates…".into()
        } else if let Some(update) = &available {
            match &install {
                InstallState::Downloading(progress) => {
                    format_download_progress(update.version(), *progress)
                }
                InstallState::Ready(_) => format!("v{} ready to install", update.version()),
                InstallState::Restarting => format!("Preparing v{}…", update.version()),
                InstallState::Failed => format!("Couldn’t download v{}", update.version()),
                InstallState::Idle if failed => "Couldn’t check for updates".into(),
                InstallState::Idle => format!("v{} available", update.version()),
            }
        } else if failed {
            "Couldn’t check for updates".into()
        } else {
            "Up to date".into()
        };

        let check_label = if failed { "Retry" } else { "Check now" };
        let controls = match (&available, &install) {
            (Some(_), InstallState::Downloading(_)) => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(button("siphon-cancel", "Cancel", false, cx, |page, cx| {
                    page.updater.update(cx, Updater::cancel_download);
                })),
            (Some(_), InstallState::Ready(_)) => {
                div().flex().items_center().gap(px(8.)).child(button(
                    "siphon-restart",
                    "Restart to update",
                    true,
                    cx,
                    |page, cx| {
                        page.updater.update(cx, Updater::restart_to_update);
                    },
                ))
            }
            (Some(_), InstallState::Restarting) => div().flex().items_center(),
            (Some(update), InstallState::Failed) => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(button(
                    "siphon-open",
                    link_label(update),
                    false,
                    cx,
                    |page, cx| {
                        page.updater.update(cx, Updater::open);
                    },
                ))
                .when(in_app, |row| {
                    row.child(button(
                        "siphon-retry-download",
                        "Retry",
                        true,
                        cx,
                        |page, cx| {
                            page.updater.update(cx, Updater::start_download);
                        },
                    ))
                }),
            (available_opt, InstallState::Idle) => {
                let link = available_opt.as_ref().map(link_label);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!checking, |row| {
                        row.child(
                            button("siphon-check", check_label, false, cx, |page, cx| {
                                page.updater.update(cx, Updater::check);
                            })
                            .min_w(px(96.)),
                        )
                    })
                    .when_some(link, |row, label| {
                        if in_app {
                            row.child(button(
                                "siphon-download",
                                "Download update",
                                true,
                                cx,
                                |page, cx| {
                                    page.updater.update(cx, Updater::start_download);
                                },
                            ))
                        } else {
                            row.child(button("siphon-open", label, true, cx, |page, cx| {
                                page.updater.update(cx, Updater::open);
                            }))
                        }
                    })
            }
            (None, _) => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .when(!checking, |row| {
                    row.child(
                        button("siphon-check", check_label, false, cx, |page, cx| {
                            page.updater.update(cx, Updater::check);
                        })
                        .min_w(px(96.)),
                    )
                }),
        };

        Self::setting_row("App updates", Some(status), controls, theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
    use gpui::{TestAppContext, VisualTestContext};
    use sha2::{Digest, Sha256};

    fn release() -> Update {
        Update::from_metadata(br#"{
            "tag_name":"v99.0.0","draft":false,"prerelease":false,
            "assets":[{"name":"Siphon-99.0.0-Setup-x64.exe",
                "browser_download_url":"https://github.com/qaizxr/siphon/releases/download/v99.0.0/Siphon-99.0.0-Setup-x64.exe"}]
        }"#).unwrap().unwrap()
    }

    fn signed_release() -> Update {
        Update::from_metadata(br#"{
            "tag_name":"v99.0.0","draft":false,"prerelease":false,
            "assets":[
                {"name":"Siphon-99.0.0-Setup-x64.exe",
                 "browser_download_url":"https://github.com/qaizxr/siphon/releases/download/v99.0.0/Siphon-99.0.0-Setup-x64.exe",
                 "size":10485760},
                {"name":"Siphon-99.0.0-Setup-x64.exe.sha256",
                 "browser_download_url":"https://github.com/qaizxr/siphon/releases/download/v99.0.0/Siphon-99.0.0-Setup-x64.exe.sha256"},
                {"name":"Siphon-99.0.0-Setup-x64.exe.sha256.sig",
                 "browser_download_url":"https://github.com/qaizxr/siphon/releases/download/v99.0.0/Siphon-99.0.0-Setup-x64.exe.sha256.sig"}
            ]
        }"#).unwrap().unwrap()
    }

    fn staged_release(dir: &std::path::Path, update: &Update) -> StagedUpdate {
        let filename = &update.signed_package().unwrap().filename;
        let installer_path = dir.join(filename);
        let payload = b"verified-installer-bytes";
        std::fs::write(&installer_path, payload).unwrap();
        let digest = format!("{:x}", Sha256::digest(payload));
        let checksum_bytes = format!("{digest} *{filename}\n").into_bytes();
        let kp = Ed25519KeyPair::generate().unwrap();
        let pubkey: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();
        let sig = BASE64_STANDARD.encode(kp.sign(&checksum_bytes).as_ref());
        std::fs::write(dir.join(format!("{filename}.sha256")), &checksum_bytes).unwrap();
        std::fs::write(dir.join(format!("{filename}.sha256.sig")), &sig).unwrap();
        updater::find_staged_in_dir_with_key(dir, update, &pubkey).unwrap()
    }

    struct SettingsWithSidebarCard {
        page: Entity<SettingsPage>,
        updater: Entity<Updater>,
    }

    impl Render for SettingsWithSidebarCard {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = palette();
            div()
                .flex()
                .size_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .w(px(226.))
                        .px(px(12.))
                        .pb(px(15.))
                        .bg(theme.sidebar)
                        .when_some(
                            self.updater.read(cx).sidebar_widget(
                                self.updater.clone(),
                                false,
                                theme,
                            ),
                            |el, widget| el.child(widget),
                        ),
                )
                .child(div().flex_1().min_w_0().child(self.page.clone()))
        }
    }

    #[gpui::test]
    async fn offers_installer_in_sidebar_on_startup_expanded_and_rail(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.observe_new::<Updater>(|state, _, cx| {
                    state.finish(Ok(Some((release(), false, None))), cx);
                })
                .detach();
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| Shell::new(window, cx, Default::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_scale_factor_change(1.25);

        // Expanded sidebar: card lives inside the 226px sidebar above Settings.
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("siphon-check").is_none());
        assert!(cx.opened_url().is_none());
        let notice = cx.debug_bounds("update-notice").unwrap();
        let workspace = cx.debug_bounds("workspace").unwrap();
        assert!(notice.right() <= workspace.left());
        assert!(cx.debug_bounds("update-dismiss").is_some());
        let open = cx.debug_bounds("update-open").unwrap();
        assert!(open.right() <= workspace.left() && open.bottom() <= px(760.));

        // Compact rail: collapses cleanly into the 78px rail and still opens the release.
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let rail_notice = cx.debug_bounds("update-notice").unwrap();
        let rail_workspace = cx.debug_bounds("workspace").unwrap();
        assert!(rail_notice.right() <= rail_workspace.left());
        let rail_open = cx.debug_bounds("update-open").unwrap();
        cx.simulate_click(rail_open.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.opened_url().as_deref(), Some(release().url()));
        assert!(cx.debug_bounds("update-open").is_none());
    }

    #[gpui::test]
    async fn dismissed_update_survives_failed_recheck_in_general(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        SettingsPage::new(
                            window,
                            cx,
                            crate::backend::Backend::new(Default::default()),
                        )
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        let updater = page.read_with(&cx, |page, _| page.updater.clone());
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((release(), true, None))), cx);
            assert!(!state.show_notice);
            state.finish(Err("offline".into()), cx);
            assert!(state.failed && !state.checking && state.next_check.is_some());
        });
        cx.simulate_scale_factor_change(1.25);
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let retry = cx.debug_bounds("siphon-check").unwrap();
        let open = cx.debug_bounds("siphon-open").unwrap();
        assert!(retry.right() < open.left() && open.right() <= px(760.));
        cx.simulate_click(open.center(), Default::default());
        assert_eq!(cx.opened_url().as_deref(), Some(release().url()));
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((release(), false, None))), cx);
            assert!(!state.show_notice);
            state.finish(Ok(None), cx);
            assert!(!state.failed && state.available.is_none());
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("siphon-open").is_none());
    }

    #[gpui::test]
    async fn sidebar_card_never_overlaps_settings_save_bar(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        let page = cx.new(|cx| {
                            SettingsPage::new(
                                window,
                                cx,
                                crate::backend::Backend::new(Default::default()),
                            )
                        });
                        let updater = page.read(cx).updater.clone();
                        SettingsWithSidebarCard { page, updater }
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut cx).unwrap();
        let page = root.read_with(&cx, |root, _| root.page.clone());
        let updater = root.read_with(&cx, |root, _| root.updater.clone());
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((release(), false, None))), cx);
        });
        page.update(&mut cx, |page, cx| {
            page.draft.start_with_windows = !page.saved.start_with_windows;
            cx.notify();
        });
        cx.simulate_scale_factor_change(1.25);
        cx.simulate_resize(gpui::size(px(980.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let notice = cx.debug_bounds("update-notice").unwrap();
        let save_bar = cx.debug_bounds("settings-save-bar").unwrap();
        assert!(!notice.intersects(&save_bar));
        assert!(notice.right() <= save_bar.left());
        assert!(save_bar.bottom() <= px(520.));
    }

    #[gpui::test]
    async fn renders_in_app_download_progress_and_restart_to_update_states(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let update = signed_release();
        let staged = staged_release(dir.path(), &update);

        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        let page = cx.new(|cx| {
                            SettingsPage::new(
                                window,
                                cx,
                                crate::backend::Backend::new(Default::default()),
                            )
                        });
                        let updater = page.read(cx).updater.clone();
                        SettingsWithSidebarCard { page, updater }
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut cx).unwrap();
        let updater = root.read_with(&cx, |root, _| root.updater.clone());

        // 1. In-app download button appears when signed & installed.
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((update.clone(), false, None))), cx);
            state.in_app_capable = true;
            cx.notify();
        });
        cx.simulate_scale_factor_change(1.25);
        cx.simulate_resize(gpui::size(px(980.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("update-download").is_some());
        assert!(cx.debug_bounds("siphon-download").is_some());

        // 2. Active download renders cancel controls without browser links,
        // and an in-flight recheck does not clobber active download state.
        let gen_id = updater.update(&mut cx, |state, cx| {
            state.download_gen = state.download_gen.wrapping_add(1);
            state.install = InstallState::Downloading(DownloadProgress {
                downloaded: 5_242_880,
                total: Some(10_485_760),
            });
            state.finish(Ok(None), cx);
            assert!(matches!(state.install, InstallState::Downloading(_)));
            assert!(state.available.is_some());
            state.download_gen
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("update-cancel").is_some());
        assert!(cx.debug_bounds("siphon-cancel").is_some());

        // 3. Stale download completion with an older generation is ignored;
        // matching generation transitions to Ready.
        updater.update(&mut cx, |state, cx| {
            state.finish_download(
                gen_id.wrapping_sub(1),
                update.version(),
                Err("stale".into()),
                cx,
            );
            assert!(matches!(state.install, InstallState::Downloading(_)));
            state.finish_download(gen_id, update.version(), Ok(staged.clone()), cx);
            // A queued cancel arriving after completion cannot clobber Ready.
            state.cancel_download(cx);
            assert!(matches!(state.install, InstallState::Ready(_)));
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let restart_notice = cx.debug_bounds("update-restart").unwrap();
        assert!(cx.debug_bounds("siphon-restart").is_some());
        assert!(restart_notice.right() <= px(226.) && restart_notice.bottom() <= px(520.));

        // Clicking close ("Later") hides the sidebar card while keeping Restart to update in Settings.
        let later = cx.debug_bounds("update-later").unwrap();
        cx.simulate_click(later.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("update-restart").is_none());
        assert!(cx.debug_bounds("siphon-restart").is_some());

        // Clicking "Restart to update" schedules the verified installer for exit.
        let restart_settings = cx.debug_bounds("siphon-restart").unwrap();
        cx.simulate_click(restart_settings.center(), Default::default());
        let scheduled = updater::take_scheduled_install().unwrap();
        assert_eq!(scheduled.version, staged.version);
        assert_eq!(scheduled.sha256, staged.sha256);
    }

    #[gpui::test]
    async fn invalidates_stale_ready_state_and_surfaces_pre_restart_failure(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let update = signed_release();
        let staged = staged_release(dir.path(), &update);

        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        let page = cx.new(|cx| {
                            SettingsPage::new(
                                window,
                                cx,
                                crate::backend::Backend::new(Default::default()),
                            )
                        });
                        let updater = page.read(cx).updater.clone();
                        SettingsWithSidebarCard { page, updater }
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut cx).unwrap();
        let updater = root.read_with(&cx, |root, _| root.updater.clone());

        // Start in Ready state, then recheck reports staged file missing -> resets to Idle.
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((update.clone(), false, Some(staged.clone())))), cx);
            assert!(matches!(state.install, InstallState::Ready(_)));
            state.finish(Ok(Some((update.clone(), false, None))), cx);
            assert!(matches!(state.install, InstallState::Idle));
            assert!(updater::take_scheduled_install().is_none());
        });

        // Pre-restart verification failure transitions to Failed and shows notice without scheduling.
        updater.update(&mut cx, |state, cx| {
            state.finish(Ok(Some((update.clone(), false, Some(staged.clone())))), cx);
            state.download_gen = state.download_gen.wrapping_add(1);
            let gen_id = state.download_gen;
            state.install = InstallState::Restarting;
            state.show_notice = false;
            state.finish_restart_check(
                gen_id,
                update.version(),
                staged.clone(),
                Err("hash mismatch".into()),
                cx,
            );
            assert!(matches!(state.install, InstallState::Failed));
            assert!(state.show_notice);
            assert!(updater::take_scheduled_install().is_none());
        });
    }
}
