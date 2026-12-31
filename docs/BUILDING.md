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

Setup installs for the current user, adds a Start menu shortcut, offers a desktop shortcut, and registers per-user `.torrent` file and `magnet:` URL protocol associations (cleaned up on uninstall). Uninstalling preserves downloads, preferences and managed media tools. The build script produces an unsigned installer.

## Project structure

```text
.github/workflows/       Windows CI checks (`ci.yml`) and tag releases (`release.yml`)
Cargo.toml               Package settings and dependencies
Cargo.lock               Locked dependencies
build.rs                 Generates embedded icons and the 19-size Windows ICO/resource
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
    files.rs             Filename handling, publishing, ZIP extraction, owned-folder cleanup
    published.rs         Published regular-file identity checks before deletion
  torrents.rs            librqbit torrent session management
  torrent_routes.rs      SOCKS5 relay for torrent peer routing
  lan.rs                 LAN state, TCP/TLS listener, and message framing
  lan/
    discovery.rs         UDP broadcast discovery, peer merging, and probing
    mdns.rs              mDNS / DNS-SD advertisement and discovery
    tls.rs               Persistent self-signed mTLS 1.3 identity and cert pinning
    pairing.rs           Device pairing, commitment flow, and confirmation codes
    transfer.rs          Encrypted file/folder transfer offers and streams
    text.rs              Encrypted LAN text snippets
    speed_test.rs        Local drive and loopback speed checks
  share.rs               Local sharing sessions
  share/                 HTTP routing, uploads and browser page rendering
  internet_speed.rs      Internet speed test backend
  ytdlp.rs               yt-dlp resolution, update checks, installation
  updater.rs             Non-blocking GitHub release update checker
  dependencies.rs        Media tool status and managed installs
  prefs.rs               Settings, paired peers, history, diagnostics
  adapters.rs            Windows network adapter enumeration
  platform.rs            Native dialogs, single-instance CLI/IPC forwarding, startup, open-in-explorer

  main.rs                Entry point, CLI launch args, and window setup
  shell.rs               Custom caption, sidebar, routing, keyboard shortcuts
  backend.rs             Shared download/torrent/LAN handles
  downloads_page.rs      Downloads and torrents
  downloads_page/        Link toolbar, dialogs, queue commands, rows and completion tracking
  transfer_page.rs       Nearby devices, pairing, offers, transfers, text
  share_page.rs          Local HTTP share and QR code
  networks_page.rs       Adapters, live throughput, enable/disable
  speedtest_page.rs      Speed gauge, readings, history
  library_page.rs        History records with stats, filters, search
  settings_page.rs       Preferences, pairing, media tools, diagnostics
  theme.rs               Light and dark palettes and GPUI component theme mapping
  ui.rs                  Shared building blocks and formatters
  ui/                    Layered desktop illustrations and live charts
assets/icons/            Bundled solid Fluent SVG icons and Siphon brand mark
assets/visuals/          Line icons and layered SVG artwork
assets/fonts/            Bundled IBM Plex Sans font faces and OFL license
assets/share/            Embedded browser templates and CSS
tests/                   Windows integration regression suite (recovery, sharing, native frame)
```
