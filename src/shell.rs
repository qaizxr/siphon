//! Window sidebar, content and global keyboard shortcuts.

use gpui::{
    AnimationExt as _, AppContext as _, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, SharedString, SpringAnimation,
    StatefulInteractiveElement, Styled, Window, WindowControlArea, div, prelude::FluentBuilder, px,
    svg,
};
use gpui_component::InteractiveElementExt as _;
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
        OpenTorrentFile,
        DownloadHistory,
        ToggleSidebar,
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

const RAIL_WIDTH: f32 = 78.;
const SIDEBAR_WIDTH: f32 = 226.;
const TAB_HEIGHT: f32 = 41.;
const RAIL_TAB_HEIGHT: f32 = 46.;
const CAPTION_HEIGHT: f32 = 35.;
const TITLEBAR_ICON_SIZE: f32 = 16.;
const RAIL_BRAND_HEIGHT: f32 = 58.;
const RAIL_BRAND_ICON_SIZE: f32 = 40.;

const SIDEBAR_BREAKPOINT: f32 = 1060.;
const ACTIVITY_HEIGHT: f32 = 690.;

pub(crate) fn shows_sidebar_activity(window: &Window, cx: &gpui::App) -> bool {
    window.viewport_size().height >= px(ACTIVITY_HEIGHT)
        && window.root::<Shell>().flatten().is_some_and(|shell| {
            nav_width(window, shell.read(cx).sidebar_collapsed) == SIDEBAR_WIDTH
        })
}

fn nav_width(window: &Window, collapsed: bool) -> f32 {
    if collapsed || window.viewport_size().width < px(SIDEBAR_BREAKPOINT) {
        RAIL_WIDTH
    } else {
        SIDEBAR_WIDTH
    }
}

/// Pages also render standalone in the visual test harness.
pub(crate) fn workspace_width(window: &Window, cx: &gpui::App) -> gpui::Pixels {
    let width = window.viewport_size().width;
    if let Some(shell) = window.root::<Shell>().flatten() {
        width - px(nav_width(window, shell.read(cx).sidebar_collapsed))
    } else {
        width
    }
}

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
        Route::Library,
        Route::Networks,
        Route::SpeedTest,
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
            Route::Downloads => "visuals/downloads.svg",
            Route::Transfer => "visuals/transfer.svg",
            Route::Share => "visuals/share.svg",
            Route::Networks => "visuals/networks.svg",
            Route::SpeedTest => "visuals/speed.svg",
            Route::Library => "visuals/library.svg",
            Route::Settings => "visuals/settings.svg",
        }
    }
}

pub struct Shell {
    backend: Backend,
    focus_handle: FocusHandle,
    navigation_focus: FocusHandle,
    sidebar_activity_focus: FocusHandle,
    sidebar_collapsed: bool,
    tab_focus: [FocusHandle; Route::ALL.len()],
    route: Route,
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

        let sidebar_collapsed = false;
        let mut active = downloads.read(cx).active_count();
        cx.observe(&downloads, move |shell, page, cx| {
            let count = page.read(cx).active_count();
            if count != active || !shell.sidebar_collapsed {
                active = count;
                cx.notify();
            }
        })
        .detach();
        let mut sharing = {
            let page = share.read(cx);
            (page.running(), page.pending_upload_count())
        };
        cx.observe(&share, move |_, page, cx| {
            let page = page.read(cx);
            let state = (page.running(), page.pending_upload_count());
            if state != sharing {
                sharing = state;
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
        let updater = settings.read(cx).updater.clone();
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();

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
            KeyBinding::new("ctrl-o", OpenTorrentFile, None),
            KeyBinding::new("ctrl-h", DownloadHistory, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
        ]);

        window
            .observe_window_appearance(move |window, cx| {
                #[cfg(windows)]
                crate::theme::sync_motion(cx);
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
            sidebar_activity_focus: cx.focus_handle(),
            sidebar_collapsed,
            tab_focus: Route::ALL.map(|_| cx.focus_handle()),
            route: Route::Downloads,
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
            self.networks
                .update(cx, |page, cx| page.set_active(route == Route::Networks, cx));
            if route == Route::SpeedTest {
                self.speedtest
                    .update(cx, |page, cx| page.refresh_adapters(cx));
            }
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.viewport_size().width >= px(SIDEBAR_BREAKPOINT) {
            self.sidebar_collapsed = !self.sidebar_collapsed;
            cx.notify();
        }
    }

    fn sidebar(
        &self,
        window: &Window,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let width = nav_width(window, self.sidebar_collapsed);
        let compact = width == RAIL_WIDTH;
        let forced_rail = window.viewport_size().width < px(SIDEBAR_BREAKPOINT);
        let expanded_target = !self.sidebar_collapsed;
        let tall = window.viewport_size().height >= px(ACTIVITY_HEIGHT);
        let group = |name: &'static str| {
            div()
                .pl(px(12.))
                .text_size(px(12.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.sidebar_dim)
                .mb(px(4.))
                .child(name)
        };
        let can_toggle = window.viewport_size().width >= px(SIDEBAR_BREAKPOINT);
        let collapsed = self.sidebar_collapsed;
        let toggle_label = if collapsed {
            "Expand sidebar"
        } else {
            "Collapse sidebar"
        };
        let toggle_icon = if collapsed {
            "visuals/sidebar-right.svg"
        } else {
            "visuals/sidebar-left.svg"
        };
        let toggle_ink = theme.sidebar_icon;
        let toggle_accent = theme.sidebar_accent_foreground;
        let toggle_wash = theme.sidebar_accent;
        let focus_shadow = crate::ui::focus_ring(theme);
        let sidebar_toggle = div()
            .id("toggle-sidebar")
            .debug_selector(|| "toggle-sidebar".into())
            .role(gpui::Role::Button)
            .aria_label(toggle_label)
            .aria_expanded(!collapsed)
            .tab_index(0)
            .cursor_pointer()
            .group("sidebar-toggle")
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .when(compact, |el| el.w_full().h(px(RAIL_TAB_HEIGHT)))
            .when(!compact, |el| el.size(px(TAB_HEIGHT)))
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .hover(move |style| style.bg(toggle_wash))
            .active(move |style| style.bg(toggle_wash))
            .focus_visible(move |style| style.shadow(focus_shadow.clone()))
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(format!("{toggle_label}   Ctrl+B"))
                    .build(window, cx)
            })
            .on_click(cx.listener(|shell, _, window, cx| shell.toggle_sidebar(window, cx)))
            .child(
                svg()
                    .path(toggle_icon)
                    .size(px(20.))
                    .text_color(toggle_ink)
                    .group_hover("sidebar-toggle", move |style| {
                        style.text_color(toggle_accent)
                    }),
            );
        let brand = div()
            .id("brand-drag")
            .debug_selector(|| "sidebar-brand".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .w_full()
            .h(px(if compact {
                RAIL_BRAND_HEIGHT
            } else {
                CAPTION_HEIGHT
            }))
            .gap(px(8.))
            .when(compact, |el| el.justify_center().pt(px(12.)).pb(px(6.)))
            .when(!compact, |el| el.px(px(12.)))
            .window_control_area(WindowControlArea::Drag)
            .when(cfg!(not(target_os = "windows")), |el| {
                el.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                    window.start_window_move();
                })
                .on_double_click(|_, window, _| window.zoom_window())
            })
            .child(titlebar_icon(compact))
            .when(!compact, |el| {
                el.child(
                    div()
                        .debug_selector(|| "titlebar-title".into())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme.caption_foreground)
                        .font_weight(gpui::FontWeight::NORMAL)
                        .child("Siphon"),
                )
            });
        let navigation = div()
            .id("navigation")
            .role(gpui::Role::TabList)
            .aria_label("Navigation")
            .track_focus(&self.navigation_focus)
            .tab_group()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(brand)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(if compact { 9. } else { 12. }))
                    .pt(px(if compact {
                        8.
                    } else if !tall {
                        12.
                    } else {
                        16.
                    }))
                    .pb(px(15.))
                    .gap(px(3.))
                    .when(!compact && tall, |el| el.child(group("Files")))
                    .children(
                        Route::ALL
                            .into_iter()
                            .filter(|r| *r != Route::Settings)
                            .map(|r| {
                                let tab = self.tab(r, compact, theme, cx);
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_shrink_0()
                                    .when(r == Route::Networks, |el| {
                                        if compact || !tall {
                                            el.child(
                                                div()
                                                    .h(px(1.))
                                                    .mx(px(8.))
                                                    .my(px(10.))
                                                    .bg(theme.border),
                                            )
                                        } else {
                                            el.child(group("Tools").mt(px(18.)))
                                        }
                                    })
                                    .child(tab)
                            }),
                    )
                    .child(div().flex_1())
                    .when(!compact && tall, |el| {
                        el.child(
                            self.downloads
                                .read(cx)
                                .sidebar_activity(theme, &self.sidebar_activity_focus),
                        )
                    })
                    .when_some(
                        {
                            let updater = self.settings.read(cx).updater.clone();
                            updater
                                .read(cx)
                                .sidebar_widget(updater.clone(), compact, theme)
                        },
                        |el, widget| el.child(widget),
                    )
                    .child(div().h(px(1.)).mx(px(8.)).mb(px(10.)).bg(theme.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .when(compact, |el| el.flex_col())
                            .child(
                                div()
                                    .min_w_0()
                                    .when(!compact, |el| el.flex_1())
                                    .when(compact, |el| el.w_full())
                                    .child(self.tab(Route::Settings, compact, theme, cx)),
                            )
                            .when(can_toggle, |el| el.child(sidebar_toggle)),
                    ),
            );
        navigation.with_spring(
            "sidebar-spring",
            SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(expanded_target),
            move |el, phase| {
                let expanded = if forced_rail {
                    0.0
                } else {
                    phase.0.clamp(0.0, 1.0)
                };
                let width = RAIL_WIDTH + (SIDEBAR_WIDTH - RAIL_WIDTH) * expanded;
                el.w(px(width))
            },
        )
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
            Route::Share => self.share.read(cx).pending_upload_count(),
            _ => 0,
        };
        let live = (route == Route::Share && self.share.read(cx).running())
            || (route == Route::Networks && self.networks.read(cx).enabled_count() >= 2);
        let active_bg = theme.sidebar_accent;
        let fg_off = theme.sidebar_foreground;
        let fg_on = theme.sidebar_accent_foreground;
        let icon_off = theme.sidebar_icon;
        let icon_on = theme.sidebar_accent_foreground;
        let tab = div()
            .id(SharedString::from(route.label()))
            .debug_selector(|| route.label().to_owned())
            .role(gpui::Role::Tab)
            .aria_label(match route {
                Route::Downloads if count > 0 => format!("Downloads, {count} active"),
                Route::Transfer if count > 0 => format!("Transfer, {count} pending"),
                Route::Share if count > 0 => format!("Share, {count} pending uploads"),
                Route::Share if live => "Share, server running".to_owned(),
                Route::Networks if live => "Networks, merging".to_owned(),
                _ => route.label().to_owned(),
            })
            .aria_selected(active)
            .track_focus(&self.tab_focus[Route::ALL.iter().position(|r| *r == route).unwrap()])
            .tab_index(0)
            .on_key_down(
                cx.listener(move |shell, event: &gpui::KeyDownEvent, window, cx| {
                    let index = Route::ALL.iter().position(|r| *r == route).unwrap();
                    let last = Route::ALL.len() - 1;
                    match event.keystroke.key.as_str() {
                        "up" => {
                            shell.tab_focus[index.checked_sub(1).unwrap_or(last)].focus(window, cx)
                        }
                        "down" => shell.tab_focus[(index + 1) % Route::ALL.len()].focus(window, cx),
                        "home" => shell.tab_focus[0].focus(window, cx),
                        "end" => shell.tab_focus[last].focus(window, cx),
                        "enter" | "space" if !event.is_held => shell.navigate(route, window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
            .cursor_pointer()
            .relative()
            .flex()
            .items_center()
            .gap(px(11.))
            .w_full()
            .when(compact, |el| el.justify_center())
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(format!(
                    "{}   Ctrl+{}",
                    route.label(),
                    route as usize + 1
                ))
                .build(window, cx)
            })
            .when(!compact, |el| el.px(px(12.)))
            .h(px(if compact { RAIL_TAB_HEIGHT } else { TAB_HEIGHT }))
            .flex_shrink_0()
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .text_size(px(15.))
            .font_weight(if active {
                gpui::FontWeight::BOLD
            } else {
                gpui::FontWeight::NORMAL
            })
            .whitespace_nowrap()
            .when(!active, |el| {
                el.hover(|style| {
                    style
                        .bg(theme.sidebar_accent)
                        .text_color(theme.sidebar_accent_foreground)
                })
                .active(|style| {
                    style
                        .bg(theme.sidebar_accent)
                        .text_color(theme.sidebar_accent_foreground)
                })
            })
            .on_click(cx.listener(move |shell, _, window, cx| shell.navigate(route, window, cx)));

        let badge = if active {
            theme.primary
        } else {
            theme.selection
        };
        let label = if active {
            theme.primary_foreground
        } else {
            theme.sidebar_foreground
        };
        tab.with_spring(
            ("tab-spring", route as usize),
            SpringAnimation::new(crate::ui::SNAPPY_SPRING).to(active),
            move |el, phase| {
                let p = phase.0.clamp(0.0, 1.0);
                el.bg(crate::ui::blend_color(active_bg.opacity(0.0), active_bg, p))
                    .text_color(crate::ui::blend_color(fg_off, fg_on, p))
                    .child(
                        svg()
                            .path(route.icon())
                            .size(px(20.))
                            .flex_shrink_0()
                            .text_color(crate::ui::blend_color(icon_off, icon_on, p)),
                    )
                    .when(!compact, |el| el.child(crate::ui::label(route.label())))
                    .when(count > 0 && compact, |el| {
                        el.child(
                            div()
                                .absolute()
                                .right(px(3.))
                                .top(px(3.))
                                .size(px(5.))
                                .rounded_full()
                                .bg(icon_on),
                        )
                    })
                    .when(count > 0 && !compact, |el| {
                        el.child(div().flex_1()).child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .px(px(7.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(badge)
                                .text_color(label)
                                .child(if count > 99 {
                                    "99+".to_owned()
                                } else {
                                    count.to_string()
                                }),
                        )
                    })
            },
        )
    }
}

fn brand_rgb([r, g, b]: [u8; 3]) -> gpui::Hsla {
    gpui::rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into()
}

/// Renders Siphon's flat Windows app icon (`#227AF3` tile + white mark) at
/// 16 DIP in the expanded title bar, or at a button-sized 40 DIP rounded tile
/// in the collapsed navigation rail.
fn titlebar_icon(compact: bool) -> impl IntoElement {
    let size = if compact {
        RAIL_BRAND_ICON_SIZE
    } else {
        TITLEBAR_ICON_SIZE
    };
    let radius = if compact {
        crate::ui::CONTROL_RADIUS
    } else {
        4.
    };
    div()
        .debug_selector(|| "titlebar-icon".into())
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(size))
        .when(compact, |el| el.p(px(4.)))
        .rounded(px(radius))
        .bg(brand_rgb(crate::brand::PRIMARY))
        .child(
            svg()
                .path("icons/brand.svg")
                .size_full()
                .text_color(brand_rgb(crate::brand::PRIMARY_FOREGROUND)),
        )
}

/// Native Windows 11 caption buttons are 48 × 32 DIP rectangles flush to the
/// top-right corner, so Siphon fills its 35 DIP strip edge-to-edge instead of
/// using inset pills.
const CAPTION_BUTTON_WIDTH: f32 = 48.;
const CAPTION_GLYPH_SIZE: f32 = 10.;

#[derive(Clone, Copy)]
enum CaptionAction {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy)]
enum CaptionGlyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl CaptionGlyph {
    /// Private-use codepoints shared by Segoe Fluent Icons and Segoe MDL2 Assets.
    fn icon(self) -> &'static str {
        match self {
            CaptionGlyph::Minimize => "\u{e921}",
            CaptionGlyph::Maximize => "\u{e922}",
            CaptionGlyph::Restore => "\u{e923}",
            CaptionGlyph::Close => "\u{e8bb}",
        }
    }

    fn asset(self) -> &'static str {
        match self {
            CaptionGlyph::Minimize => "visuals/caption-min.svg",
            CaptionGlyph::Maximize => "visuals/caption-max.svg",
            CaptionGlyph::Restore => "visuals/caption-restore.svg",
            CaptionGlyph::Close => "visuals/caption-close.svg",
        }
    }
}

/// Renders one caption glyph with the native Windows icon font when present,
/// falling back to the bundled 10 DIP SVG outlines elsewhere.
fn caption_glyph(
    glyph: CaptionGlyph,
    ink: gpui::Hsla,
    hover_ink: Option<gpui::Hsla>,
    group: &'static str,
) -> gpui::AnyElement {
    if let Some(family) = crate::fonts::caption_icon_font() {
        let layer = |color: gpui::Hsla| {
            div()
                .font_family(family)
                .text_size(px(CAPTION_GLYPH_SIZE))
                .line_height(px(CAPTION_GLYPH_SIZE))
                .text_color(color)
                .child(glyph.icon())
        };
        // Shaped text fixes its color during layout, so a `group_hover` color
        // refinement never reaches it. Stack a pre-colored hover layer and
        // reveal it with a paint-time opacity refinement instead.
        div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(layer(ink))
            .when_some(hover_ink, move |el, hover_ink| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover(group, |style| style.opacity(1.))
                        .child(layer(hover_ink)),
                )
            })
            .into_any_element()
    } else {
        svg()
            .path(glyph.asset())
            .size(px(CAPTION_GLYPH_SIZE))
            .text_color(ink)
            .when_some(hover_ink, move |el, hover_ink| {
                el.group_hover(group, move |style| style.text_color(hover_ink))
            })
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn caption_control(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    glyph: CaptionGlyph,
    group: &'static str,
    action: CaptionAction,
    theme: &Palette,
) -> impl IntoElement {
    let close = matches!(glyph, CaptionGlyph::Close);
    let hover_bg = if close {
        theme.caption_close_hover
    } else {
        theme.caption_hover
    };
    let active_bg = if close {
        theme.caption_close_pressed
    } else {
        theme.caption_pressed
    };
    let hover_ink = close.then_some(theme.caption_close_foreground);
    div()
        .id(id)
        .debug_selector(move || label.to_owned())
        .role(gpui::Role::Button)
        .aria_label(label)
        .group(group)
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(CAPTION_BUTTON_WIDTH))
        .h_full()
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .active(move |style| style.bg(active_bg))
        .when(cfg!(not(target_os = "windows")), |el| {
            el.on_click(move |_, window, _| match action {
                CaptionAction::Minimize => window.minimize_window(),
                CaptionAction::Maximize => window.zoom_window(),
                CaptionAction::Close => window.remove_window(),
            })
        })
        .child(caption_glyph(
            glyph,
            theme.caption_foreground,
            hover_ink,
            group,
        ))
}

impl Shell {
    fn caption(&self, window: &Window, theme: &Palette) -> impl IntoElement {
        let maximized = window.is_maximized();
        div()
            .id("caption")
            .debug_selector(|| "caption".into())
            .flex()
            .items_center()
            .justify_end()
            .flex_shrink_0()
            .w_full()
            .h(px(CAPTION_HEIGHT))
            .child(
                div()
                    .id("titlebar-drag")
                    .debug_selector(|| "titlebar-drag".into())
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .when(cfg!(not(target_os = "windows")), |el| {
                        el.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.start_window_move();
                        })
                        .on_double_click(|_, window, _| window.zoom_window())
                    }),
            )
            .child(caption_control(
                "caption-minimize",
                "Minimize",
                WindowControlArea::Min,
                CaptionGlyph::Minimize,
                "caption-minimize-btn",
                CaptionAction::Minimize,
                theme,
            ))
            .child(caption_control(
                "caption-toggle-maximize",
                if maximized { "Restore" } else { "Maximize" },
                WindowControlArea::Max,
                if maximized {
                    CaptionGlyph::Restore
                } else {
                    CaptionGlyph::Maximize
                },
                "caption-maximize-btn",
                CaptionAction::Maximize,
                theme,
            ))
            .child(caption_control(
                "caption-close",
                "Close",
                WindowControlArea::Close,
                CaptionGlyph::Close,
                "caption-close-btn",
                CaptionAction::Close,
                theme,
            ))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();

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
                    if key.key == "v"
                        && key.modifiers == gpui::Modifiers::control()
                        && shell.route == Route::Downloads
                        && shell.focus_handle.is_focused(window)
                    {
                        shell
                            .downloads
                            .update(cx, |page, cx| page.paste_from_keyboard(window, cx));
                        cx.stop_propagation();
                        return;
                    }
                    if key.key == "tab"
                        && key.modifiers.is_subset_of(&gpui::Modifiers::shift())
                        && (shell.focus_handle.is_focused(window)
                            || shell.navigation_focus.contains_focused(window, cx)
                            || shell.sidebar_activity_focus.is_focused(window))
                    {
                        let shift = key.modifiers.shift;
                        let index = shell
                            .tab_focus
                            .iter()
                            .position(|handle| handle.is_focused(window));
                        let speedtest = Route::ALL
                            .iter()
                            .position(|route| *route == Route::SpeedTest)
                            .expect("SpeedTest is a route");
                        let settings = Route::ALL
                            .iter()
                            .position(|route| *route == Route::Settings)
                            .expect("Settings is a route");
                        let activity_visible = !shell.sidebar_collapsed
                            && window.viewport_size().width >= px(SIDEBAR_BREAKPOINT)
                            && window.viewport_size().height >= px(ACTIVITY_HEIGHT);
                        if shell.sidebar_activity_focus.is_focused(window) {
                            let target = if shift { speedtest } else { settings };
                            shell.tab_focus[target].focus(window, cx);
                        } else if shell.focus_handle.is_focused(window) && !shift {
                            shell.tab_focus[0].focus(window, cx);
                        } else if let Some(index) = index {
                            if activity_visible
                                && ((!shift && index == speedtest) || (shift && index == settings))
                            {
                                shell.sidebar_activity_focus.focus(window, cx);
                            } else if let Some(next) = index
                                .checked_add_signed(if shift { -1 } else { 1 })
                                .and_then(|i| shell.tab_focus.get(i))
                            {
                                next.focus(window, cx);
                            } else if shift {
                                window.focus_prev(cx);
                            } else {
                                window.focus_next(cx);
                            }
                        } else if shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(cx.listener(|shell, _: &ToggleSidebar, window, cx| {
                shell.toggle_sidebar(window, cx);
            }))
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
            .on_action(cx.listener(|shell, _: &DownloadHistory, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
                shell
                    .downloads
                    .update(cx, |page, cx| page.open_history(window, cx));
            }))
            .on_action(cx.listener(|shell, _: &OpenTorrentFile, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
                shell
                    .downloads
                    .update(cx, |page, cx| page.open_from_keyboard(window, cx));
            }))
            .on_action(cx.listener(|shell, _: &FocusLinkInput, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
                shell
                    .downloads
                    .update(cx, |page, cx| page.focus_link(window, cx));
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(window, theme, cx))
                    .child(
                        div()
                            .debug_selector(|| "workspace".to_owned())
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .bg(theme.background)
                            .text_color(theme.foreground)
                            .child(self.caption(window, theme))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(crate::ui::fade_in_view(
                                        ("route-stage", self.route as usize),
                                        div().size_full().child(match self.route {
                                            Route::Downloads => {
                                                self.downloads.clone().into_any_element()
                                            }
                                            Route::Transfer => {
                                                self.transfer.clone().into_any_element()
                                            }
                                            Route::Share => self.share.clone().into_any_element(),
                                            Route::Networks => {
                                                self.networks.clone().into_any_element()
                                            }
                                            Route::SpeedTest => {
                                                self.speedtest.clone().into_any_element()
                                            }
                                            Route::Library => {
                                                self.library.clone().into_any_element()
                                            }
                                            Route::Settings => {
                                                self.settings.clone().into_any_element()
                                            }
                                        }),
                                    )),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn step_sidebar(cx: &mut VisualTestContext, millis: u64) {
        draw(cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(millis));
        draw(cx);
    }

    fn settle_sidebar(cx: &mut VisualTestContext) {
        step_sidebar(cx, 800);
    }

    #[test]
    fn main_window_uses_custom_caption_and_keeps_resize_controls() {
        let options = crate::window_options(gpui::Bounds::default());
        let caption = options.titlebar.unwrap();
        assert!(caption.appears_transparent);
        assert_eq!(caption.title.as_deref(), Some("Siphon"));
        assert!(options.app_owns_titlebar_drag);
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
        cx.simulate_keystrokes("home");
        cx.simulate_keystrokes("down");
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
            let close_to =
                |actual: gpui::Pixels, expected: f32| (f32::from(actual) - expected).abs() <= 0.5;
            assert!(close_to(workspace.left(), RAIL_WIDTH));
            assert!(close_to(workspace.top(), 0.));
            assert!(close_to(workspace.size.width, 760. - RAIL_WIDTH));
            assert!(close_to(workspace.bottom(), 520.));
            assert!(close_to(workspace.right(), 760.));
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

        for (width, height) in [
            (760., 520.),
            (920., 520.),
            (1020., 650.),
            (1180., 760.),
            (1320., 760.),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let landing = cx.debug_bounds("download-landing").unwrap();
            let composer = cx.debug_bounds("link-composer").unwrap();
            let paste = cx.debug_bounds("empty-link").unwrap();
            let submit = cx.debug_bounds("download-button").unwrap();
            assert!(composer.bottom() <= landing.top());
            assert!(composer.left() >= landing.left() && composer.right() <= landing.right());
            assert!(submit.right() <= composer.right() && submit.bottom() <= composer.bottom());
            assert!(landing.contains(&paste.center()));
            let clipboard = cx.debug_bounds("paste-link").unwrap();
            assert!(composer.contains(&clipboard.center()) && clipboard.right() < submit.left());
            assert!(cx.debug_bounds("queue-File name").is_none());
            assert!(cx.debug_bounds("downloads-filters").is_none());

            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::SpeedTest, window, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let action = cx.debug_bounds("speedtest-action").unwrap();
            let metrics = cx.debug_bounds("speedtest-metrics").unwrap();
            assert!(action.size.height >= px(32.));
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

        cx.simulate_keystrokes("ctrl-h");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            shell.read_with(&cx, |shell, cx| shell.route == Route::Downloads
                && shell.downloads.read(cx).is_history_open_for_test())
        );
        cx.simulate_keystrokes("escape");
        assert!(!shell.read_with(&cx, |shell, cx| {
            shell.downloads.read(cx).is_history_open_for_test()
        }));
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
        let caption = cx.debug_bounds("caption").unwrap();
        // The custom caption owns the top strip of the workspace; click just
        // inside the page scrim beneath it.
        cx.simulate_click(
            gpui::point(workspace.left() + px(20.), caption.bottom() + px(18.)),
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
    async fn layout_and_appearance_switch_independently(cx: &mut TestAppContext) {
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
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        draw(&mut cx);
        let initial_mode = crate::theme::dark_mode();
        assert_eq!(
            cx.debug_bounds("workspace").unwrap().left(),
            px(SIDEBAR_WIDTH)
        );
        assert!(cx.debug_bounds("toggle-theme").is_none());

        let toggle = cx.debug_bounds("toggle-sidebar").unwrap();
        cx.simulate_click(toggle.center(), Default::default());
        settle_sidebar(&mut cx);
        assert_eq!(cx.debug_bounds("workspace").unwrap().left(), px(RAIL_WIDTH));
        assert_eq!(crate::theme::dark_mode(), initial_mode);

        let toggle = cx.debug_bounds("toggle-sidebar").unwrap();
        cx.simulate_click(toggle.center(), Default::default());
        settle_sidebar(&mut cx);
        assert_eq!(
            cx.debug_bounds("workspace").unwrap().left(),
            px(SIDEBAR_WIDTH)
        );
        assert_eq!(crate::theme::dark_mode(), initial_mode);

        shell.update_in(&mut cx, |shell, window, cx| {
            shell.navigate(Route::Settings, window, cx);
        });
        draw(&mut cx);
        let switch = cx.debug_bounds("settings-control-Dark mode").unwrap();
        cx.simulate_click(switch.center(), Default::default());
        draw(&mut cx);
        assert_eq!(crate::theme::dark_mode(), !initial_mode);
        assert_eq!(
            cx.debug_bounds("workspace").unwrap().left(),
            px(SIDEBAR_WIDTH)
        );
        let switch = cx.debug_bounds("settings-control-Dark mode").unwrap();
        cx.simulate_click(switch.center(), Default::default());
        draw(&mut cx);
        assert_eq!(crate::theme::dark_mode(), initial_mode);
        assert_eq!(
            cx.debug_bounds("workspace").unwrap().left(),
            px(SIDEBAR_WIDTH)
        );
    }

    #[gpui::test]
    async fn sidebar_collapse_animates_between_rail_and_sidebar(cx: &mut TestAppContext) {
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
        // Shell syncs the OS animation preference when the window appears. Pin
        // motion on so this test exercises interpolation even on runners with
        // Windows animations disabled.
        cx.update(|_, cx| cx.set_reduce_motion(false));
        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        draw(&mut cx);
        let expanded = cx.debug_bounds("workspace").unwrap();
        assert_eq!(expanded.left(), px(SIDEBAR_WIDTH));

        let toggle = cx.debug_bounds("toggle-sidebar").unwrap();
        cx.simulate_click(toggle.center(), Default::default());
        step_sidebar(&mut cx, 40);
        let mid = cx.debug_bounds("workspace").unwrap().left();
        assert!(
            mid > px(RAIL_WIDTH) && mid < px(SIDEBAR_WIDTH),
            "collapsed abruptly to {mid:?}"
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(800));
        draw(&mut cx);
        assert_eq!(cx.debug_bounds("workspace").unwrap().left(), px(RAIL_WIDTH));
        let rail_brand = cx.debug_bounds("sidebar-brand").unwrap();
        let rail_icon = cx.debug_bounds("titlebar-icon").unwrap();
        let rail_toggle = cx.debug_bounds("toggle-sidebar").unwrap();
        let rail_settings = cx.debug_bounds(Route::Settings.label()).unwrap();
        assert_eq!(rail_brand.size.height, px(RAIL_BRAND_HEIGHT));
        assert_eq!(rail_brand.top(), px(0.));
        assert_eq!(rail_brand.left(), px(0.));
        assert!(rail_brand.right() <= px(RAIL_WIDTH));
        assert_eq!(
            rail_icon.size,
            gpui::size(px(RAIL_BRAND_ICON_SIZE), px(RAIL_BRAND_ICON_SIZE))
        );
        assert!(rail_brand.contains(&rail_icon.center()));
        assert!(cx.debug_bounds("titlebar-title").is_none());
        assert_eq!(rail_toggle.bottom(), px(745.));
        assert_eq!(rail_toggle.size.width, rail_settings.size.width);
        assert_eq!(rail_toggle.size.height, rail_settings.size.height);
        assert_eq!(rail_toggle.size.height, px(RAIL_TAB_HEIGHT));
        assert!(rail_toggle.top() >= rail_settings.bottom());
        assert!(rail_toggle.left() >= px(0.) && rail_toggle.right() <= px(RAIL_WIDTH));

        let toggle = cx.debug_bounds("toggle-sidebar").unwrap();
        cx.simulate_click(toggle.center(), Default::default());
        step_sidebar(&mut cx, 40);
        let mid = cx.debug_bounds("workspace").unwrap().left();
        assert!(
            mid > px(RAIL_WIDTH) && mid < px(SIDEBAR_WIDTH),
            "expanded abruptly to {mid:?}"
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(800));
        draw(&mut cx);
        assert_eq!(cx.debug_bounds("workspace").unwrap(), expanded);
    }

    #[gpui::test]
    async fn sidebar_keeps_routes_aligned_and_caption_clear(cx: &mut TestAppContext) {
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

        for width in [
            760., 920., 939., 940., 1020., 1059., 1060., 1079., 1080., 1180., 1920.,
        ] {
            cx.simulate_resize(gpui::size(px(width), px(640.)));
            draw(&mut cx);

            let bounds = Route::ALL.map(|route| cx.debug_bounds(route.label()).unwrap());
            let workspace = cx.debug_bounds("workspace").unwrap();
            let settings_rect = cx.debug_bounds(Route::Settings.label()).unwrap();
            assert_eq!(
                workspace.left(),
                px(if width < SIDEBAR_BREAKPOINT {
                    RAIL_WIDTH
                } else {
                    SIDEBAR_WIDTH
                })
            );
            let rail = width < SIDEBAR_BREAKPOINT;
            let brand = cx.debug_bounds("sidebar-brand").unwrap();
            let icon = cx.debug_bounds("titlebar-icon").unwrap();
            assert_eq!(
                brand.size.height,
                px(if rail {
                    RAIL_BRAND_HEIGHT
                } else {
                    CAPTION_HEIGHT
                })
            );
            assert_eq!(brand.top(), px(0.));
            assert_eq!(brand.left(), px(0.));
            assert!(brand.right() <= workspace.left());
            let expected_icon = if rail {
                RAIL_BRAND_ICON_SIZE
            } else {
                TITLEBAR_ICON_SIZE
            };
            assert_eq!(icon.size, gpui::size(px(expected_icon), px(expected_icon)));
            assert!(brand.contains(&icon.center()));
            assert!(bounds[0].top() > brand.bottom());
            assert!(brand.top() < settings_rect.top());
            let toggle = cx.debug_bounds("toggle-sidebar");
            assert_eq!(toggle.is_some(), width >= SIDEBAR_BREAKPOINT);
            if let Some(toggle) = toggle {
                assert_eq!(toggle.size, gpui::size(px(TAB_HEIGHT), px(TAB_HEIGHT)));
                assert_eq!(toggle.size.height, settings_rect.size.height);
                assert!(toggle.right() <= brand.right() && toggle.right() < workspace.left());
                assert!(toggle.top() >= settings_rect.top());
                assert!(toggle.left() >= settings_rect.right());
                assert!(toggle.bottom() <= workspace.bottom() - px(12.));
            }
            let title = cx.debug_bounds("titlebar-title");
            assert_eq!(title.is_some(), !rail);
            if let Some(title) = title {
                assert!(brand.contains(&title.center()));
                assert!(title.left() > icon.right());
                assert_eq!(icon.left(), px(12.));
            }
            for rect in bounds {
                assert_eq!(
                    rect.size.height,
                    px(if rail { RAIL_TAB_HEIGHT } else { TAB_HEIGHT })
                );
                assert_eq!(rect.left(), px(if rail { 9. } else { 12. }));
                assert!(rect.right() < workspace.left());
            }
            let caption = cx.debug_bounds("caption").unwrap();
            assert_eq!(caption.top(), workspace.top());
            assert_eq!(caption.top(), brand.top());
            if !rail {
                assert_eq!(caption.bottom(), brand.bottom());
            }
            assert_eq!(caption.left(), workspace.left());
            assert_eq!(caption.right(), workspace.right());
            assert_eq!(caption.size.height, px(CAPTION_HEIGHT));
            for selector in ["titlebar-drag", "Minimize", "Maximize", "Close"] {
                let control = cx.debug_bounds(selector).unwrap();
                assert!(caption.contains(&control.center()), "{selector} at {width}");
            }
            let drag = cx.debug_bounds("titlebar-drag").unwrap();
            let minimize = cx.debug_bounds("Minimize").unwrap();
            let maximize = cx.debug_bounds("Maximize").unwrap();
            let close = cx.debug_bounds("Close").unwrap();
            assert_eq!(drag.left(), caption.left());
            assert!(drag.left() >= caption.left() && drag.right() <= minimize.left());
            // Native caption controls are flush 48 DIP rectangles with no gaps
            // between them and the window edge.
            assert_eq!(minimize.size.width, px(CAPTION_BUTTON_WIDTH));
            assert_eq!(maximize.size.width, px(CAPTION_BUTTON_WIDTH));
            assert_eq!(close.size.width, px(CAPTION_BUTTON_WIDTH));
            assert_eq!(minimize.right(), maximize.left());
            assert_eq!(maximize.right(), close.left());
            assert_eq!(close.right(), caption.right());
            for control in [minimize, maximize, close] {
                assert_eq!(control.top(), caption.top());
                assert_eq!(control.bottom(), caption.bottom());
            }
            for pair in bounds.windows(2) {
                assert!(pair[0].bottom() < pair[1].top());
            }
            assert!(settings_rect.bottom() <= workspace.bottom() - px(12.));
            if let Some(button) = toggle {
                cx.simulate_click(button.center(), Default::default());
                settle_sidebar(&mut cx);
                assert_eq!(cx.debug_bounds("workspace").unwrap().left(), px(RAIL_WIDTH));
                cx.simulate_keystrokes("ctrl-b");
                settle_sidebar(&mut cx);
                assert_eq!(cx.debug_bounds("workspace").unwrap(), workspace);
            }
            // Switching active tab never shifts sidebar geometry at this width.
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Settings, window, cx);
            });
            draw(&mut cx);
            let after_nav = Route::ALL.map(|route| cx.debug_bounds(route.label()).unwrap());
            assert_eq!(after_nav, bounds, "tabs shifted on navigate at {width}");
            shell.update_in(&mut cx, |shell, window, cx| {
                shell.navigate(Route::Downloads, window, cx);
            });
        }

        cx.simulate_resize(gpui::size(px(1180.), px(760.)));
        draw(&mut cx);
        let brand = cx.debug_bounds("sidebar-brand").unwrap();
        let caption = cx.debug_bounds("caption").unwrap();
        let first = cx.debug_bounds(Route::Downloads.label()).unwrap();
        assert_eq!(brand.size.height, px(CAPTION_HEIGHT));
        assert_eq!(brand.top(), px(0.));
        assert_eq!(brand.bottom(), caption.bottom());
        assert!(first.top() > brand.bottom());
        assert_eq!(
            cx.debug_bounds("workspace").unwrap().left(),
            px(SIDEBAR_WIDTH)
        );
    }
}
