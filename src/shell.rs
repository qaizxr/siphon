//! Window tabs, content and global keyboard shortcuts.

use gpui::{
    AnimationExt as _, AppContext as _, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, Window, WindowControlArea, div, prelude::FluentBuilder, px,
    svg,
};
#[cfg(test)]
use siphon_core::lan::LanState;

gpui::actions!(
    siphon,
    [
        NavigateDownloads,
        NavigateTransfer,
        NavigateShare,
        NavigateNetworks,
        NavigateSpeedTest,
        NavigateLibrary,
        NavigateSettings,
        FocusLinkInput,
        FocusSearch,
    ]
);

use crate::backend::Backend;
use crate::downloads_page::DownloadsPage;
use crate::library_page::LibraryPage;
use crate::networks_page::NetworksPage;
use crate::settings_page::SettingsPage;
use crate::share_page::SharePage;
use crate::speedtest_page::SpeedTestPage;
use crate::theme::{Palette, palette};
use crate::transfer_page::TransferPage;

const WORKSPACE_RADIUS: f32 = crate::ui::CARD_RADIUS;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    Downloads,
    Transfer,
    Share,
    Networks,
    SpeedTest,
    Library,
    Settings,
}

impl Route {
    pub const ALL: [Route; 7] = [
        Route::Downloads,
        Route::Transfer,
        Route::Share,
        Route::Networks,
        Route::SpeedTest,
        Route::Library,
        Route::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Route::Downloads => "Downloads",
            Route::Transfer => "Transfer",
            Route::Share => "Share",
            Route::Networks => "Networks",
            Route::SpeedTest => "Speed Test",
            Route::Library => "Library",
            Route::Settings => "Settings",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Route::Downloads => "icons/download.svg",
            Route::Transfer => "icons/transfer.svg",
            Route::Share => "icons/share.svg",
            Route::Networks => "icons/networks.svg",
            Route::SpeedTest => "icons/speedtest.svg",
            Route::Library => "icons/library.svg",
            Route::Settings => "icons/settings.svg",
        }
    }
}

pub struct Shell {
    backend: Backend,
    focus_handle: FocusHandle,
    navigation_focus: FocusHandle,
    tab_focus: [FocusHandle; Route::ALL.len()],
    route: Route,
    last_titlebar_dark: Option<bool>,
    pending_transfers: usize,
    downloads: Entity<DownloadsPage>,
    library: Entity<LibraryPage>,
    networks: Entity<NetworksPage>,
    share: Entity<SharePage>,
    speedtest: Entity<SpeedTestPage>,
    transfer: Entity<TransferPage>,
    settings: Entity<SettingsPage>,
}

impl Shell {
    #[cfg(test)]
    pub fn new(window: &mut Window, cx: &mut Context<Self>, lan_state: LanState) -> Self {
        Self::new_with_backend(window, cx, Backend::new(lan_state), Vec::new())
    }

    pub fn new_with_backend(
        window: &mut Window,
        cx: &mut Context<Self>,
        backend: Backend,
        initial_sources: Vec<String>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let downloads = cx.new(|cx| DownloadsPage::new(window, cx, backend.clone()));
        let library = cx.new(|cx| LibraryPage::new(window, cx));
        let networks = cx.new(|cx| NetworksPage::new(window, cx));
        let share = cx.new(|cx| SharePage::new(window, cx));
        let speedtest = cx.new(|cx| SpeedTestPage::new(window, cx));
        let transfer = cx.new(|cx| TransferPage::new(window, cx, backend.lan.clone()));
        let settings = cx.new(|cx| SettingsPage::new(window, cx, backend.clone()));

        let mut active = downloads.read(cx).active_count();
        cx.observe(&downloads, move |_, page, cx| {
            let count = page.read(cx).active_count();
            if count != active {
                active = count;
                cx.notify();
            }
        })
        .detach();
        let mut sharing = share.read(cx).running();
        cx.observe(&share, move |_, page, cx| {
            let running = page.read(cx).running();
            if running != sharing {
                sharing = running;
                cx.notify();
            }
        })
        .detach();
        let mut merged_networks = networks.read(cx).enabled_count();
        cx.observe(&networks, move |_, page, cx| {
            let count = page.read(cx).enabled_count();
            if count != merged_networks {
                merged_networks = count;
                cx.notify();
            }
        })
        .detach();

        cx.bind_keys([
            KeyBinding::new("ctrl-1", NavigateDownloads, None),
            KeyBinding::new("ctrl-2", NavigateTransfer, None),
            KeyBinding::new("ctrl-3", NavigateShare, None),
            KeyBinding::new("ctrl-4", NavigateNetworks, None),
            KeyBinding::new("ctrl-5", NavigateSpeedTest, None),
            KeyBinding::new("ctrl-6", NavigateLibrary, None),
            KeyBinding::new("ctrl-7", NavigateSettings, None),
            KeyBinding::new("ctrl-f", FocusSearch, None),
            KeyBinding::new("ctrl-l", FocusLinkInput, None),
        ]);

        let weak_shell = cx.weak_entity();
        window
            .observe_window_appearance(move |window, cx| {
                // GPUI unconditionally calls configure_dwm_dark_mode after this
                // observer on WM_SETTINGCHANGE, which can flip caption glyphs
                // when Siphon forces dark mode. Force re-tint.
                let _ = weak_shell.update(cx, |shell, _| {
                    shell.last_titlebar_dark = None;
                });
                window.refresh();
            })
            .detach();

        // Pending pairing requests and incoming offers appear in the navigation count.
        let pending_transfers = siphon_core::lan::pairs_list(&backend.lan).len()
            + siphon_core::lan::offers_list(&backend.lan).len();
        crate::ui::subscribe_events(
            cx,
            &["pairing-updated", "offers-updated"],
            move |shell, _payload, cx| {
                shell.pending_transfers = siphon_core::lan::pairs_list(&shell.backend.lan).len()
                    + siphon_core::lan::offers_list(&shell.backend.lan).len();
                cx.notify();
            },
        );

        crate::ui::subscribe_events_in(
            window,
            cx,
            &["incoming-launch"],
            move |shell, _payload, window, cx| {
                shell.process_pending_launches(window, cx);
            },
        );

        let mut shell = Self {
            backend,
            focus_handle,
            navigation_focus: cx.focus_handle(),
            tab_focus: Route::ALL.map(|_| cx.focus_handle()),
            route: Route::Downloads,
            last_titlebar_dark: None,
            pending_transfers,
            downloads,
            library,
            networks,
            share,
            speedtest,
            transfer,
            settings,
        };
        if !initial_sources.is_empty() {
            shell.handle_incoming_torrents(initial_sources, window, cx);
        }
        shell.process_pending_launches(window, cx);
        shell
    }

    pub fn handle_incoming_torrents(
        &mut self,
        sources: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        self.navigate(Route::Downloads, window, cx);
        self.downloads.update(cx, |page, cx| {
            page.enqueue_incoming_torrents(sources, window, cx)
        });
    }

    fn process_pending_launches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = siphon_core::platform::take_pending_launches();
        if pending.focus_requested || !pending.torrent_sources.is_empty() {
            window.activate_window();
            #[cfg(not(test))]
            siphon_core::platform::focus_current_process_window();
        }
        if !pending.torrent_sources.is_empty() {
            self.handle_incoming_torrents(pending.torrent_sources, window, cx);
        }
    }

    fn navigate(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != route {
            self.route = route;
            if route == Route::SpeedTest {
                self.speedtest
                    .update(cx, |page, cx| page.refresh_adapters(cx));
            }
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    fn navigation(
        &self,
        window: &Window,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = theme.surface_hover;
        let controls = cfg!(windows) && !window.is_fullscreen();
        let compact = window.viewport_size().width < px(if controls { 1080. } else { 940. });
        div()
            .id("navigation")
            .role(gpui::Role::TabList)
            .aria_label("Navigation")
            .track_focus(&self.navigation_focus)
            .tab_group()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(46.))
            .when(!controls, |bar| bar.pr(px(8.)))
            .child(
                div()
                    .debug_selector(|| "titlebar-brand".to_owned())
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .h_full()
                    .flex_shrink_0()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .size(px(24.))
                            .rounded(px(5.5))
                            .bg(theme.primary)
                            .child(
                                svg()
                                    .path("icons/brand.svg")
                                    .size_full()
                                    .text_color(theme.primary_foreground),
                            ),
                    ),
            )
            .child(
                div().flex().items_center().gap(px(8.)).children(
                    Route::ALL
                        .into_iter()
                        .filter(|route| *route != Route::Settings)
                        .map(|route| self.tab(route, compact, theme, cx).into_any_element()),
                ),
            )
            .child(
                div()
                    .debug_selector(|| "titlebar-drag".to_owned())
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(self.tab(Route::Settings, compact, theme, cx))
            .when(controls, |bar| {
                // Windows caption glyphs at their native 10-DIP size. GPUI maps
                // these regions to HTMINBUTTON, HTMAXBUTTON and HTCLOSE.
                let maximize = if window.is_maximized() {
                    ("Restore", "\u{e923}", WindowControlArea::Max)
                } else {
                    ("Maximize", "\u{e922}", WindowControlArea::Max)
                };
                bar.child(
                    div()
                        .w(px(8.))
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
                .children(
                    [
                        ("Minimize", "\u{e921}", WindowControlArea::Min),
                        maximize,
                        ("Close", "\u{e8bb}", WindowControlArea::Close),
                    ]
                    .into_iter()
                    .map(|(label, glyph, area)| {
                        let close = matches!(area, WindowControlArea::Close);
                        div()
                            .id(label)
                            .debug_selector(move || label.to_owned())
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .window_control_area(area)
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .w(px(46.))
                            .h_full()
                            .font_family("Segoe MDL2 Assets")
                            .text_size(px(10.))
                            .line_height(px(10.))
                            .text_color(theme.foreground)
                            .hover(move |style| {
                                style.bg(if close {
                                    gpui::rgb(0xc42b1c).into()
                                } else {
                                    hover
                                })
                            })
                            .child(glyph)
                    }),
                )
            })
    }

    fn tab(
        &self,
        route: Route,
        compact: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = route == self.route;
        let count = match route {
            Route::Transfer => self.pending_transfers,
            Route::Downloads => self.downloads.read(cx).active_count(),
            _ => 0,
        };
        let live = (route == Route::Share && self.share.read(cx).running())
            || (route == Route::Networks && self.networks.read(cx).enabled_count() >= 2);
        let active_bg = theme.control_selected;
        let icon_only = compact && route == Route::Settings;
        let fg_off = if live {
            theme.success
        } else if count > 0 {
            theme.accent_text
        } else {
            theme.muted_foreground
        };
        let fg_on = theme.foreground;
        let icon_off = fg_off;
        let icon_on = if live {
            theme.success
        } else {
            theme.accent_text
        };
        let tab = div()
            .id(SharedString::from(route.label()))
            .debug_selector(|| route.label().to_owned())
            .role(gpui::Role::Tab)
            .aria_label(match route {
                Route::Downloads if count > 0 => format!("Downloads, {count} active"),
                Route::Transfer if count > 0 => format!("Transfer, {count} pending"),
                Route::Share if live => "Share, server running".to_owned(),
                Route::Networks if live => "Networks, merging".to_owned(),
                _ => route.label().to_owned(),
            })
            .aria_selected(active)
            .track_focus(&self.tab_focus[route as usize])
            .tab_index(0)
            .on_key_down(
                cx.listener(move |shell, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") && !event.is_held {
                        shell.navigate(route, window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .focus_visible(|style| {
                style.shadow(vec![
                    gpui::BoxShadow::new(px(0.), px(0.), theme.ring).spread_radius(px(2.)),
                ])
            })
            .cursor_pointer()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .when(icon_only, |el| el.w(px(32.)))
            .when(!icon_only, |el| el.px(px(if compact { 10. } else { 12. })))
            .h(px(32.))
            .flex_shrink_0()
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .text_size(px(13.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .whitespace_nowrap()
            .when(!active, |el| {
                el.hover(|style| style.bg(theme.surface_hover).text_color(theme.foreground))
                    .active(|style| style.bg(theme.muted))
            })
            .on_click(cx.listener(move |shell, _, window, cx| shell.navigate(route, window, cx)));

        tab.with_spring(
            ("tab-spring", route as usize),
            SpringAnimation::new(crate::ui::SNAPPY_SPRING).to(active),
            move |el, phase| {
                let p = phase.0.clamp(0.0, 1.0);
                el.bg(crate::ui::blend_color(active_bg.opacity(0.0), active_bg, p))
                    .text_color(crate::ui::blend_color(fg_off, fg_on, p))
                    .when(!compact && count > 0, |el| {
                        el.child(
                            div()
                                .w(px(16.))
                                .text_center()
                                .text_size(px(11.))
                                .text_color(icon_on)
                                .child(if count > 99 {
                                    "99+".to_owned()
                                } else {
                                    count.to_string()
                                }),
                        )
                    })
                    .when((!compact && count == 0) || route == Route::Settings, |el| {
                        el.child(
                            svg()
                                .path(route.icon())
                                .size(px(16.))
                                .flex_shrink_0()
                                .text_color(crate::ui::blend_color(icon_off, icon_on, p)),
                        )
                    })
                    .when(!icon_only, |el| el.child(crate::ui::label(route.label())))
            },
        )
    }
}

#[cfg(not(test))]
fn color_to_rgb(color: gpui::Hsla) -> (u8, u8, u8) {
    let rgba = color.to_rgb();
    (
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

// GPUI's overflow mask is rectangular. Paint the gutter over the four corners
// after the page and its scrim, using an empty canvas so input passes through.
// The stroke sits outside the workspace and only its rounded inside edge shows.
fn workspace_corners(color: gpui::Hsla) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let outset = px(12.);
            window.paint_quad(
                gpui::outline(bounds.dilate(outset), color, Default::default())
                    .border_widths(outset)
                    .corner_radii(px(WORKSPACE_RADIUS) + outset),
            );
        },
    )
    .absolute()
    .inset_0()
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        if self.last_titlebar_dark != Some(true) {
            self.last_titlebar_dark = Some(true);
            #[cfg(not(test))]
            siphon_core::platform::style_native_titlebar(
                true,
                color_to_rgb(theme.sidebar),
                color_to_rgb(theme.sidebar_foreground),
            );
        }

        div()
            .id("shell-root")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .font_family(crate::fonts::FAMILY)
            .overflow_hidden()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "tab"
                        && key.modifiers.is_subset_of(&gpui::Modifiers::shift())
                        && (shell.focus_handle.is_focused(window)
                            || shell.navigation_focus.contains_focused(window, cx))
                    {
                        let index = shell
                            .tab_focus
                            .iter()
                            .position(|handle| handle.is_focused(window));
                        if shell.focus_handle.is_focused(window) && !key.modifiers.shift {
                            shell.tab_focus[0].focus(window, cx);
                        } else if let Some(next) = index
                            .and_then(|i| {
                                i.checked_add_signed(if key.modifiers.shift { -1 } else { 1 })
                            })
                            .and_then(|i| shell.tab_focus.get(i))
                        {
                            next.focus(window, cx);
                        } else if key.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(|shell, _: &NavigateDownloads, window, cx| {
                shell.navigate(Route::Downloads, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateTransfer, window, cx| {
                shell.navigate(Route::Transfer, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateShare, window, cx| {
                shell.navigate(Route::Share, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateNetworks, window, cx| {
                shell.navigate(Route::Networks, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateSpeedTest, window, cx| {
                shell.navigate(Route::SpeedTest, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateLibrary, window, cx| {
                shell.navigate(Route::Library, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &NavigateSettings, window, cx| {
                shell.navigate(Route::Settings, window, cx)
            }))
            .on_action(cx.listener(|shell, _: &FocusSearch, window, cx| {
                match shell.route {
                    Route::Downloads => shell
                        .downloads
                        .update(cx, |page, cx| page.focus_search(window, cx)),
                    Route::Library => shell
                        .library
                        .update(cx, |page, cx| page.focus_search(window, cx)),
                    _ => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|shell, _: &FocusLinkInput, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
                shell
                    .downloads
                    .update(cx, |page, cx| page.focus_link(window, cx));
            }))
            .child(self.navigation(window, theme, cx))
            .child(
                div()
                    .debug_selector(|| "workspace".to_owned())
                    .relative()
                    .mx(px(8.))
                    .mb(px(8.))
                    .rounded(px(WORKSPACE_RADIUS))
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .child(crate::ui::fade_in_view(
                        ("route-stage", self.route as usize),
                        div().size_full().child(match self.route {
                            Route::Downloads => self.downloads.clone().into_any_element(),
                            Route::Transfer => self.transfer.clone().into_any_element(),
                            Route::Share => self.share.clone().into_any_element(),
                            Route::Networks => self.networks.clone().into_any_element(),
                            Route::SpeedTest => self.speedtest.clone().into_any_element(),
                            Route::Library => self.library.clone().into_any_element(),
                            Route::Settings => self.settings.clone().into_any_element(),
                        }),
                    ))
                    .child(workspace_corners(theme.sidebar)),
            )
            .child(self.settings.read(cx).updater.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn main_window_integrates_windows_caption_and_keeps_resize_controls() {
        let options = crate::window_options(gpui::Bounds::default());
        let caption = options.titlebar.unwrap();
        assert_eq!(caption.appears_transparent, cfg!(windows));
        assert_eq!(caption.title.as_deref(), Some("Siphon"));
        assert!(options.is_movable && options.is_minimizable && options.is_resizable);
        assert_eq!(
            options.window_min_size,
            Some(gpui::size(px(760.), px(520.)))
        );
    }

    #[gpui::test]
    async fn workspace_and_keyboard_navigation_at_125_percent(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                let bounds = gpui::Bounds::centered(None, gpui::size(px(760.), px(520.)), cx);
                cx.open_window(crate::window_options(bounds), |window, cx| {
                    cx.new(|cx| Shell::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let shell = window.root(&mut cx).unwrap();
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.simulate_scale_factor_change(1.25);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for _ in 0..2 {
            cx.simulate_keystrokes("tab");
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Transfer
        );

        for route in Route::ALL {
            let tab = cx.debug_bounds(route.label()).unwrap();
            cx.simulate_click(tab.center(), Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(shell.read_with(&cx, |shell, _| shell.route), route);
            let workspace = cx.debug_bounds("workspace").unwrap();
            // 46 DIPs spans 57.5 device pixels at 125% DPI.
            assert_eq!(workspace.left(), px(8.));
            assert!((workspace.top() - px(46.)).abs() <= px(0.41));
            assert_eq!(workspace.size.width, px(744.));
            assert_eq!(workspace.bottom(), px(512.));
            // The mask's inner curve matches WORKSPACE_RADIUS at device scale.
            let quads = cx.update(|window, _| window.painted_quads());
            assert!(
                quads.iter().any(|q| {
                    q.border_color == palette().sidebar
                        && q.border_widths.top.0 > 0.
                        && q.corner_radii.top_left.0 - q.border_widths.top.0
                            == WORKSPACE_RADIUS * 1.25
                        && q.bounds.left().0 + q.border_widths.left.0 == 8. * 1.25
                        && q.bounds.top().0 + q.border_widths.top.0
                            == f32::from(workspace.top()) * 1.25
                }),
                "missing corner mask on {route:?}"
            );
        }
    }

    #[gpui::test]
    async fn queue_and_speed_test_fit_small_windows(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| Shell::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let shell = window.root(&mut cx).unwrap();

        for (width, height) in [(760., 520.), (920., 520.), (1020., 650.), (1180., 760.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let name = cx.debug_bounds("queue-Name").unwrap();
            assert!(
                name.size.width >= px(150.),
                "name column at {width}: {name:?}"
            );
            assert!(cx.debug_bounds("queue-Download").unwrap().right() <= px(width));
            assert_eq!(cx.debug_bounds("queue-Upload").is_some(), width == 1180.);

            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::SpeedTest, window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let action = cx.debug_bounds("speedtest-action").unwrap();
            let metrics = cx.debug_bounds("speedtest-metrics").unwrap();
            assert!(action.size.height >= px(38.));
            assert!(
                action.bottom() <= metrics.top(),
                "action at {height}: {action:?}, {metrics:?}"
            );
            assert!(metrics.bottom() <= px(height));
        }
    }

    #[gpui::test]
    async fn every_route_renders_and_navigates(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| Shell::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let shell = window.root(&mut cx).unwrap();

        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Downloads
        );

        let tab_bounds = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            Route::ALL.map(|route| cx.debug_bounds(route.label()).unwrap())
        };
        let initial = tab_bounds(&mut cx);
        for route in Route::ALL {
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(route, window, cx);
            });
            assert_eq!(shell.read_with(&cx, |shell, _| shell.route), route);
            assert_eq!(tab_bounds(&mut cx), initial, "tabs shifted on {route:?}");
        }
        shell.update(&mut cx, |shell, cx| {
            shell.pending_transfers = 12;
            cx.notify();
        });
        assert_eq!(tab_bounds(&mut cx), initial, "tabs shifted with activity");

        shell.update_in(&mut cx, |shell, window, cx| {
            shell.navigate(Route::Downloads, window, cx);
        });
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Downloads
        );

        // Keyboard shortcuts work even without focusing an inner input,
        // and continue working after switching pages.
        cx.simulate_keystrokes("ctrl-7");
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Settings
        );
        cx.simulate_keystrokes("ctrl-2");
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Transfer
        );
        cx.simulate_keystrokes("ctrl-6");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let before = cx.update(|window, cx| window.focused(cx));
        cx.simulate_keystrokes("ctrl-f");
        let after = cx.update(|window, cx| window.focused(cx));
        assert!(after.is_some() && after != before);
    }

    #[gpui::test]
    async fn incoming_torrents_switch_to_downloads_and_queue_cleanly(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let torrent_file = dir.path().join("distro.torrent");
        std::fs::write(&torrent_file, b"d8:announce0:e").unwrap();
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Distro";

        // Cold-start intake: initial CLI magnet link passed into Shell::new_with_backend.
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        Shell::new_with_backend(
                            window,
                            cx,
                            Backend::new(LanState::default()),
                            vec![magnet.to_string()],
                        )
                    })
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let shell = window.root(&mut cx).unwrap();

        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Downloads
        );
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                shell
                    .downloads
                    .read(cx)
                    .active_torrent_dialog_source()
                    .map(str::to_string)
            }),
            Some(magnet.to_string())
        );

        // The corner mask must leave the modal interactive at minimum size.
        cx.simulate_resize(gpui::size(px(760.), px(520.)));
        cx.simulate_scale_factor_change(1.25);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let workspace = cx.debug_bounds("workspace").unwrap();
        cx.simulate_click(
            workspace.origin + gpui::point(px(20.), px(20.)),
            Default::default(),
        );
        assert!(shell.read_with(&cx, |shell, cx| {
            shell
                .downloads
                .read(cx)
                .active_torrent_dialog_source()
                .is_none()
        }));

        // Reopen and dismiss with Escape, then switch away to Settings.
        shell.update_in(&mut cx, |shell, window, cx| {
            shell.handle_incoming_torrents(vec![magnet.to_owned()], window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                shell
                    .downloads
                    .read(cx)
                    .active_torrent_dialog_source()
                    .map(str::to_string)
            }),
            None
        );

        shell.update_in(&mut cx, |shell, window, cx| {
            shell.navigate(Route::Settings, window, cx);
        });
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Settings
        );

        // Warm-start intake with two sources (plus duplicate of active source) while
        // history modal was open: switches back to Downloads, closes history modal,
        // opens the first immediately, and queues the second until the first closes.
        shell.update(&mut cx, |shell, cx| {
            shell
                .downloads
                .update(cx, |dl, _| dl.set_history_open_for_test(true));
        });
        let torrent_raw = torrent_file.to_string_lossy().into_owned();
        let expected_torrent = siphon_core::platform::sanitize_incoming_source(&torrent_raw)
            .expect("valid torrent file");
        shell.update_in(&mut cx, |shell, window, cx| {
            shell.handle_incoming_torrents(
                vec![
                    "MAGNET:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98".to_string(),
                    "magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98".to_string(),
                    expected_torrent.clone(),
                ],
                window,
                cx,
            );
        });
        assert_eq!(
            shell.read_with(&cx, |shell, _| shell.route),
            Route::Downloads
        );
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                let dl = shell.downloads.read(cx);
                (
                    dl.active_torrent_dialog_source().map(str::to_string),
                    dl.queued_incoming_torrent_count(),
                    dl.is_history_open_for_test(),
                )
            }),
            (
                Some("magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98".to_string()),
                1,
                false
            )
        );

        // Sending the currently active magnet again does not duplicate it in the queue.
        shell.update_in(&mut cx, |shell, window, cx| {
            shell.handle_incoming_torrents(
                vec!["magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98".to_string()],
                window,
                cx,
            );
        });
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                shell.downloads.read(cx).queued_incoming_torrent_count()
            }),
            1
        );

        // Closing the first modal automatically opens the queued .torrent file.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                let dl = shell.downloads.read(cx);
                (
                    dl.active_torrent_dialog_source().map(str::to_string),
                    dl.queued_incoming_torrent_count(),
                )
            }),
            (Some(expected_torrent), 0)
        );

        // Closing the second modal leaves no dialog open.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(
            shell.read_with(&cx, |shell, cx| {
                shell
                    .downloads
                    .read(cx)
                    .active_torrent_dialog_source()
                    .map(str::to_string)
            }),
            None
        );
    }

    #[gpui::test]
    async fn floating_tabs_stay_centered_and_fit_compact_and_full_widths(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| Shell::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let shell = window.root(&mut cx).unwrap();

        let main_routes: Vec<Route> = Route::ALL
            .into_iter()
            .filter(|route| *route != Route::Settings)
            .collect();

        for width in [760., 920., 939., 940., 1020., 1079., 1080., 1180., 1920.] {
            cx.simulate_resize(gpui::size(px(width), px(640.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let brand = cx.debug_bounds("titlebar-brand").unwrap();
            let bounds = Route::ALL.map(|route| cx.debug_bounds(route.label()).unwrap());
            let main_bounds: Vec<_> = main_routes
                .iter()
                .map(|route| cx.debug_bounds(route.label()).unwrap())
                .collect();
            let settings_rect = cx.debug_bounds(Route::Settings.label()).unwrap();
            let first_top = bounds[0].top();
            let first_bottom = bounds[0].bottom();
            for (route, rect) in Route::ALL.into_iter().zip(bounds) {
                assert_eq!(
                    rect.size.height,
                    px(32.),
                    "{route:?} height at {width}: {rect:?}"
                );
                let top_margin = rect.top();
                let bottom_margin = px(46.) - rect.bottom();
                assert!(
                    top_margin > px(0.)
                        && bottom_margin > px(0.)
                        && (top_margin - bottom_margin).abs() <= px(1.),
                    "{route:?} should be vertically centered inside 46px bar at {width}: {rect:?}"
                );
                assert_eq!(
                    rect.top(),
                    first_top,
                    "{route:?} top misaligned at {width}: {rect:?}"
                );
                assert_eq!(
                    rect.bottom(),
                    first_bottom,
                    "{route:?} bottom misaligned at {width}: {rect:?}"
                );
            }

            // Brand mark does not overlap the first navigation tab.
            assert!(
                brand.right() <= main_bounds[0].left(),
                "brand overlapped first tab at {width}: brand={brand:?}, first={:?}",
                main_bounds[0]
            );

            // Main nav tabs stay strictly ordered without overlap.
            for pair in main_bounds.windows(2) {
                assert!(
                    pair[0].right() < pair[1].left(),
                    "main tabs overlapped at {width}: {:?} vs {:?}",
                    pair[0],
                    pair[1]
                );
            }

            // Drag spacer preserves positive draggable width between main tabs and Settings.
            let drag = cx.debug_bounds("titlebar-drag").unwrap();
            let last_main = *main_bounds.last().unwrap();
            assert!(
                drag.size.width > px(0.),
                "drag spacer collapsed at {width}: {drag:?}"
            );
            assert!(
                last_main.right() <= drag.left() && drag.right() <= settings_rect.left(),
                "drag spacer out of order at {width}: last={last_main:?}, drag={drag:?}, settings={settings_rect:?}"
            );
            assert!(
                settings_rect.right() <= px(width),
                "settings tab clipped at {width}: {settings_rect:?}"
            );

            #[cfg(windows)]
            {
                let buttons =
                    ["Minimize", "Maximize", "Close"].map(|name| cx.debug_bounds(name).unwrap());
                assert!(settings_rect.right() <= buttons[0].left());
                assert_eq!(buttons[2].right(), px(width));
                for (i, button) in buttons.iter().enumerate() {
                    assert_eq!(button.size, gpui::size(px(46.), px(46.)));
                    assert_eq!(button.left(), px(width - (3 - i) as f32 * 46.));
                }
            }
            // Switching active tab never shifts floating tab geometry at this width.
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Settings, window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let after_nav = Route::ALL.map(|route| cx.debug_bounds(route.label()).unwrap());
            assert_eq!(after_nav, bounds, "tabs shifted on navigate at {width}");
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
            });
        }
    }
}
