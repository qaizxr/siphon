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

fn window_options(bounds: Bounds<gpui::Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // GPUI removes the native Windows caption in transparent mode.
        // Keep the OS frame and put navigation at the top of the client area.
        titlebar: Some(TitlebarOptions {
            title: Some("Siphon".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(760.), px(520.))),
        ..Default::default()
    }
}

fn main() {
    let launch = siphon_core::platform::parse_launch_args(std::env::args_os().skip(1));

    // Only one Siphon may run per user session; a second launch forwards any
    // magnet:/torrent arguments and focuses the existing window instead.
    // The guard lives for the whole process.
    let Some(mut instance) = siphon_core::platform::acquire_single_instance_with_launch(&launch)
    else {
        return;
    };

    // The backend is Tokio-based; GPUI drives the UI on its own executor.
    let runtime = tokio::runtime::Runtime::new().expect("failed to start Tokio runtime");
    siphon_core::async_rt::init(runtime.handle().clone());
    instance.start_ipc_server(runtime.handle());

    let lan = siphon_core::lan::LanState::default();
    let backend = backend::Backend::new(lan.clone());
    let shutdown_backend = backend.clone();
    let initial_sources = launch.torrent_sources;
    let start_minimized = launch.start_minimized && initial_sources.is_empty();

    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            fonts::load(cx);
            gpui_component::Theme::update(cx, |theme| {
                theme.font_family = fonts::FAMILY.into();
            });
            theme::sync_component_theme(cx);

            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let backend = backend.clone();
            let lan = lan.clone();
            let initial_sources = initial_sources.clone();
            cx.open_window(window_options(bounds), move |window, cx| {
                if start_minimized {
                    window.minimize_window();
                }
                siphon_core::lan::start(lan.clone());
                cx.new(|cx| {
                    shell::Shell::new_with_backend(
                        window,
                        cx,
                        backend.clone(),
                        initial_sources.clone(),
                    )
                })
            })
            .detach_and_log_err(cx);
            if !start_minimized {
                cx.activate(true);
            }
        });

    instance.stop_ipc_server();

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
