# Building Siphon

To build from source on **64-bit Windows 10 or 11**, install [Git](https://git-scm.com/download/win), [Rust with the MSVC toolchain](https://rustup.rs/), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload and Windows SDK. The interface uses [GPUI](https://www.gpui.rs/) and requires a compatible graphics driver.

```powershell
git clone https://github.com/qaizxr/siphon.git
cd siphon
cargo run --locked
```

## Development

The package contains a backend library (`src/lib.rs`) and a GPUI application
(`src/main.rs`). The application uses `siphon_core::events` for change notifications
and `siphon_core::async_rt` for background work.

Conventions:

- Backend async work must run on the Tokio runtime: use
  `ui::run_async` / `ui::run_async_in` instead of awaiting backend futures
  on the UI executor.
- Prefer the shared helpers in `src/ui.rs` (page frame, cards,
  segmented groups, formatters) over new one-off copies.
- Set the version, Rust edition and dependencies in the root `Cargo.toml`.

## Quality checks

Run these before opening a pull request or tagging a release:

```powershell
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings

# Run only the library tests
cargo test --lib
```

GPUI views render headlessly in tests via `#[gpui::test]`, so the desktop
suite covers the shell and every page without a display.

## Build and release

```powershell
cargo build --release --locked
```

The executable is written to `target/release/siphon-desktop.exe`.

### Windows installer

Use the Windows x64 MSVC toolchain, Visual Studio C++ build tools and Inno Setup 6. Run the following from the project root. GPUI records the element bounds used by the layout tests only with debug assertions enabled. The override below applies to GPUI for the test command alone.

```powershell
cargo test --release --locked `
    --config 'profile.release.package.gpui.debug-assertions=true' `
    --config 'profile.release.package.gpui-macros.debug-assertions=true'
.\installer\build.ps1
```

The script builds the release and writes `Siphon-<version>-Setup-x64.exe` to the current user's Desktop. Pass `-OutputDir` to select an existing output folder. Use `-Compiler` and `-RuntimeDll` to specify full paths to `ISCC.exe` and the x64 Visual C++ redistributable `vcruntime140.dll` if automatic discovery fails.

Setup installs for the current user, adds a Start menu shortcut and offers a desktop shortcut. Uninstalling preserves downloads, preferences and managed media tools. The build script produces an unsigned installer.

## Project structure

```text
Cargo.toml               Package settings and dependencies
Cargo.lock               Locked dependencies
build.rs                 Generates the embedded icon table
src/                     Application and library sources
  lib.rs                 Backend library entry point
  downloads.rs           Download orchestration
  downloads/
    task.rs              Download lifecycle and worker identity
    worker.rs            Queue admission, execution and publication
    checkpoint.rs        Saved ranges and mirror compatibility
    recovery.rs          Locked recovery records
    http.rs              Resumable segmented/single-stream HTTP engine
    media.rs             yt-dlp media downloads
    files.rs             Filename handling, publishing, ZIP extraction
  torrents.rs            librqbit torrent session management
  torrent_routes.rs      SOCKS5 relay for torrent peer routing
  lan.rs                 LAN state, TCP listener, and message framing
  lan/
    discovery.rs         UDP broadcast discovery and probing
    pairing.rs           Device pairing and confirmation codes
    transfer.rs          File/folder transfer offers and streams
    text.rs              LAN text snippets
    speed_test.rs        Local drive and loopback speed checks
  share.rs               Local sharing sessions
  share/                 HTTP routing, uploads and browser page rendering
  internet_speed.rs      Internet speed test backend
  ytdlp.rs               yt-dlp resolution, update checks, installation
  dependencies.rs        Media tool status and managed installs
  prefs.rs               Settings, paired peers, history, diagnostics
  adapters.rs            Windows network adapter enumeration
  platform.rs            Native dialogs, startup, open-in-explorer

  main.rs                Entry point and window setup
  shell.rs               Titlebar, sidebar, routing, keyboard shortcuts
  backend.rs             Shared download/torrent/LAN handles
  downloads_page.rs      Downloads and torrents
  downloads_page/        Dialogs, commands, rows and completion tracking
  transfer_page.rs       Nearby devices, pairing, offers, transfers, text
  share_page.rs          Local HTTP share and QR code
  networks_page.rs       Adapters, live throughput, enable/disable
  speedtest_page.rs      Speed gauge, readings, history
  library_page.rs        History records with stats, filters, search
  settings_page.rs       Preferences, pairing, media tools, diagnostics
  theme.rs               Design tokens (light and dark)
  ui.rs                  Shared building blocks and formatters
assets/icons/            Bundled SVG icons
assets/fonts/            Bundled fonts
assets/share/            Embedded browser templates and CSS
```
