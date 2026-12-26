use super::*;
use siphon_core::{
    async_rt,
    updater::{self, Update},
};
use std::time::Duration;

const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Owned by Settings for the lifetime of the window. The shell mounts just
/// the notice, so it can appear without changing routes or stealing focus.
#[derive(Default)]
pub(crate) struct Updater {
    available: Option<Update>,
    checking: bool,
    failed: bool,
    show_notice: bool,
    next_check: Option<gpui::Task<()>>,
}

impl Updater {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let mut updater = Self::default();
        updater.check(cx);
        updater
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        let Some(task) = async_rt::try_spawn(updater::check_update()) else {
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

    fn finish(&mut self, result: Result<Option<(Update, bool)>, String>, cx: &mut Context<Self>) {
        self.checking = false;
        self.failed = result.is_err();
        let delay = match result {
            Ok(latest) => {
                if let Some((update, dismissed)) = latest {
                    if self
                        .available
                        .as_ref()
                        .is_none_or(|old| old.version() != update.version())
                    {
                        self.show_notice = !dismissed;
                    }
                    self.available = Some(update);
                } else {
                    self.available = None;
                    self.show_notice = false;
                }
                CHECK_INTERVAL
            }
            Err(err) => {
                log::debug!("Could not check for Siphon updates: {err}");
                // Keep a previously verified link available while offline.
                RETRY_INTERVAL
            }
        };
        self.next_check = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, Self::check).ok();
        }));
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

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = &self.available {
            cx.open_url(update.url());
            self.dismiss(cx);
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
        .h(px(32.))
        .rounded_full()
        .tab_index(0)
        .focus_visible(|style| {
            style.border_color(theme.ring).shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), theme.ring)
                    .blur_radius(px(0.))
                    .spread_radius(px(2.)),
            ])
        })
}

impl Render for Updater {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(update) = self.available.as_ref().filter(|_| self.show_notice) else {
            return gpui::Empty.into_any_element();
        };
        let theme = palette();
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
            .rounded(px(18.))
            .shadow_lg()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .text_size(px(14.))
            .child(
                div()
                    .id("update-notice-text")
                    .role(gpui::Role::Status)
                    .child(format!("Siphon v{} is available", update.version())),
            )
            .child(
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
                        "update-open",
                        link_label(update),
                        true,
                        cx,
                        Self::open,
                    )),
            )
            .into_any_element()
    }
}

impl SettingsPage {
    pub(super) fn update_row(&self, theme: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let state = self.updater.read(cx);
        let status = if state.checking {
            "Checking for updates…".into()
        } else if state.failed {
            "Couldn’t check for updates".into()
        } else if let Some(update) = &state.available {
            format!("v{} available", update.version())
        } else {
            "Up to date".into()
        };
        let link = state.available.as_ref().map(link_label);
        let check_label = if state.failed { "Retry" } else { "Check now" };
        let checking = state.checking;
        Self::setting_row(
            concat!("Siphon v", env!("CARGO_PKG_VERSION")),
            Some(status),
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .when(!checking, |row| {
                    row.child(button(
                        "siphon-check",
                        check_label,
                        false,
                        cx,
                        |page, cx| {
                            page.updater.update(cx, Updater::check);
                        },
                    ))
                })
                .when_some(link, |row, label| {
                    row.child(button("siphon-open", label, true, cx, |page, cx| {
                        page.updater.update(cx, Updater::open);
                    }))
                }),
            theme,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;
    use gpui::{TestAppContext, VisualTestContext};

    fn release() -> Update {
        Update::from_metadata(br#"{
            "tag_name":"v99.0.0","draft":false,"prerelease":false,
            "assets":[{"name":"Siphon-99.0.0-Setup-x64.exe",
                "browser_download_url":"https://github.com/qaizxr/siphon/releases/download/v99.0.0/Siphon-99.0.0-Setup-x64.exe"}]
        }"#).unwrap().unwrap()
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
                    state.finish(Ok(Some((release(), false))), cx);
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
            state.finish(Ok(Some((release(), true))), cx);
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
            state.finish(Ok(Some((release(), false))), cx);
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
            state.finish(Ok(Some((release(), false))), cx);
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
}
