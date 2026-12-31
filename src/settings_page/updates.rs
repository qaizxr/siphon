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

/// Owned by Settings for the lifetime of the window. The shell mounts just
/// the notice, so it can appear without changing routes or stealing focus.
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

impl Render for Updater {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(update) = self.available.as_ref().filter(|_| self.show_notice) else {
            return gpui::Empty.into_any_element();
        };
        let theme = palette();
        let version = update.version();

        let (message, progress_ratio, buttons) = match &self.install {
            InstallState::Idle => {
                let text = format!("Siphon v{version} is available");
                let primary = if self.in_app_capable {
                    button(
                        "update-download",
                        "Download update",
                        true,
                        cx,
                        Self::start_download,
                    )
                } else {
                    button("update-open", link_label(update), true, cx, Self::open)
                };
                (
                    text,
                    None,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(button(
                            "update-dismiss",
                            "Dismiss",
                            false,
                            cx,
                            Self::dismiss,
                        ))
                        .child(primary),
                )
            }
            InstallState::Downloading(progress) => {
                let text = format_download_progress(version, *progress);
                let ratio = progress
                    .total
                    .filter(|&len| len > 0)
                    .map(|total| (progress.downloaded as f32 / total as f32).clamp(0.0, 1.0));
                (
                    text,
                    ratio,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(button(
                            "update-cancel",
                            "Cancel",
                            false,
                            cx,
                            Self::cancel_download,
                        ))
                        .child(button("update-hide", "Hide", false, cx, Self::hide_notice)),
                )
            }
            InstallState::Ready(_) => (
                format!("Siphon v{version} is ready to install"),
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(button(
                        "update-later",
                        "Later",
                        false,
                        cx,
                        Self::hide_notice,
                    ))
                    .child(button(
                        "update-restart",
                        "Restart to update",
                        true,
                        cx,
                        Self::restart_to_update,
                    )),
            ),
            InstallState::Restarting => (
                format!("Preparing Siphon v{version}…"),
                None,
                div().flex().items_center(),
            ),
            InstallState::Failed => (
                format!("Couldn’t download Siphon v{version}"),
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(button(
                        "update-dismiss",
                        "Dismiss",
                        false,
                        cx,
                        Self::dismiss,
                    ))
                    .child(button(
                        "update-retry",
                        "Retry",
                        true,
                        cx,
                        Self::start_download,
                    )),
            ),
        };

        div()
            .debug_selector(|| "update-notice".to_owned())
            .absolute()
            // Clear the 52px Settings save bar (and the shell's lower gutter).
            .bottom(px(68.))
            .right(px(24.))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(16.))
            .rounded(px(crate::ui::CARD_RADIUS))
            .shadow_lg()
            .bg(theme.card)
            .text_color(theme.foreground)
            .text_size(px(12.))
            .child(
                div()
                    .id("update-notice-text")
                    .role(gpui::Role::Status)
                    .child(message),
            )
            .when_some(progress_ratio, |card, ratio| {
                card.child(
                    div()
                        .w_full()
                        .h(px(3.))
                        .rounded(px(2.))
                        .bg(theme.border)
                        .overflow_hidden()
                        .child(div().h_full().w(gpui::relative(ratio)).bg(theme.primary)),
                )
            })
            .child(buttons)
            .into_any_element()
    }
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

    struct SettingsWithNotice {
        page: Entity<SettingsPage>,
        updater: Entity<Updater>,
    }

    impl Render for SettingsWithNotice {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(self.page.clone())
                .child(self.updater.clone())
        }
    }

    #[gpui::test]
    async fn offers_installer_on_startup_without_opening_settings(cx: &mut TestAppContext) {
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
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("siphon-check").is_none());
        assert!(cx.opened_url().is_none());
        let open = cx.debug_bounds("update-open").unwrap();
        let dismiss = cx.debug_bounds("update-dismiss").unwrap();
        assert!(dismiss.left() > px(0.) && dismiss.right() < open.left());
        assert!(open.right() <= px(760.) && open.bottom() <= px(520.));
        cx.simulate_click(open.center(), Default::default());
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
    async fn notice_stays_clear_of_settings_save_bar(cx: &mut TestAppContext) {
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
                        SettingsWithNotice { page, updater }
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
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let notice = cx.debug_bounds("update-notice").unwrap();
        let save_bar = cx.debug_bounds("settings-save-bar").unwrap();
        assert!(!notice.intersects(&save_bar));
        assert!(notice.bottom() <= save_bar.top());
        assert!(notice.right() <= px(760.));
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
                        SettingsWithNotice { page, updater }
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
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("update-download").is_some());
        assert!(cx.debug_bounds("siphon-download").is_some());

        // 2. Active download renders cancel/hide controls without browser links,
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
        assert!(cx.debug_bounds("update-hide").is_some());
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
        assert!(restart_notice.right() <= px(760.) && restart_notice.bottom() <= px(520.));

        // Clicking "Later" hides the toast while keeping Restart to update in Settings.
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
                        SettingsWithNotice { page, updater }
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
