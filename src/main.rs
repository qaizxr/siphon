#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

mod assets;
mod backend;
mod brand;
mod downloads_page;
mod fonts;
mod library_page;
mod networks_page;
mod settings_page;
mod share_page;
mod shell;
mod speedtest_page;
mod theme;
mod transfer_page;
mod ui;

use gpui::{
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use gpui_platform::application;

fn main() {
    // Only one Siphon may run per user session; a second launch focuses the
    // existing window instead. The guard lives for the whole process.
    let Some(_instance) = siphon_core::platform::acquire_single_instance() else {
        return;
    };

    // The backend is Tokio-based; GPUI drives the UI on its own executor.
    let runtime = tokio::runtime::Runtime::new().expect("failed to start Tokio runtime");
    siphon_core::async_rt::init(runtime.handle().clone());

    let lan = siphon_core::lan::LanState::default();
    let backend = backend::Backend::new(lan.clone());
    let shutdown_backend = backend.clone();

    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            fonts::load(cx);
            gpui_component::Theme::update(cx, |theme| {
                theme.font_family = fonts::FAMILY.into();
            });
            theme::sync_component_theme(cx);

            let start_minimized = std::env::args().any(|arg| arg == "--minimized");
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let backend = backend.clone();
            let lan = lan.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Siphon".into()),
                        appears_transparent: cfg!(target_os = "windows"),
                        traffic_light_position: None,
                    }),
                    window_min_size: Some(size(px(760.), px(520.))),
                    ..Default::default()
                },
                move |window, cx| {
                    if start_minimized {
                        window.minimize_window();
                    }
                    siphon_core::lan::start(lan.clone());
                    cx.new(|cx| shell::Shell::new_with_backend(window, cx, backend.clone()))
                },
            )
            .detach_and_log_err(cx);
            if !start_minimized {
                cx.activate(true);
            }
        });

    // Flush active HTTP download checkpoints, unregister LAN mDNS discovery,
    // and stop the torrent session cleanly before tearing down the Tokio runtime.
    runtime.block_on(async {
        tokio::join!(
            shutdown_backend.downloads.shutdown(),
            shutdown_backend.torrents.shutdown(),
            shutdown_backend.lan.shutdown(),
        );
    });
    drop(runtime);
}
