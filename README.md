# Siphon

**A native Windows download manager with local file sharing.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4)
![Rust](https://img.shields.io/badge/Rust-2024-93450a)

Siphon brings direct downloads, torrents, and media links into one queue. Send a folder to another PC or scan a QR code to download files on your phone. Browser sharing works without installing Siphon on the receiving device.

[Quick start](#quick-start) · [Windows installer](#windows-installer) · [Security and limitations](#security-and-limitations) · [Contributing](#contributing)

## Features

| Task | What you can do |
| --- | --- |
| Direct downloads | Pause and resume HTTP or HTTPS downloads, retry failed transfers, and replace expired links. |
| Torrents | Open magnet links or torrent files, select files, manage trackers, and control seeding. |
| Media | Choose formats, quality, subtitles, and playlist items with yt-dlp. |
| Networking | Use multiple adapters for segmented downloads, or test a single connection for speed, latency, and jitter. |
| Local transfers | Pair two devices with a six-digit code to send files, folders, or text. |
| Browser sharing | Share a local HTTP link or QR code and optionally accept uploads. Use this feature on trusted networks. |
| Library | Search download and transfer history, open containing folders, and extract ZIP archives. |

## Quick start

To build from source on **64-bit Windows 10 or 11**, install [Git](https://git-scm.com/download/win), [Rust with the MSVC toolchain](https://rustup.rs/), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload and Windows SDK. The interface uses [GPUI](https://www.gpui.rs/) and requires a compatible graphics driver.

```powershell
git clone https://github.com/qaizxr/siphon.git
cd siphon
cargo run --locked
```

Open **Downloads**, press **Ctrl+L**, and paste a link. Use **Ctrl+1** through **Ctrl+7** to switch pages.

### Optional media tools

Siphon can install yt-dlp, FFmpeg, ffprobe, and Node.js on demand. Open **Settings → Advanced** to check versions or install individual tools. Managed copies are checksum-verified and stored in `%LOCALAPPDATA%\Siphon\bin`. Siphon can also use compatible tools on your `PATH`.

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

## Data locations

- Settings, paired peers, and history: `%LOCALAPPDATA%\Siphon\settings.json`
- Torrent session state: `%LOCALAPPDATA%\Siphon\torrents\`
- Pending download recovery records: `%LOCALAPPDATA%\Siphon\pending\`
- Siphon-managed media tools: `%LOCALAPPDATA%\Siphon\bin\` (`yt-dlp.exe`, `ffmpeg.exe`, `ffprobe.exe`, `node.exe`)
- Speed test history: `%LOCALAPPDATA%\Siphon\speedtest-history.json`
- Default download folder: `Downloads\Siphon` (configurable in Settings)
- In-progress direct downloads: hidden `.leach-{id}.part` and `.leach-{id}.state.json` files in the destination folder until finished or removed.

Media tool resolution:

- **yt-dlp**: `LEACH_YT_DLP` override (if valid), then Siphon-managed `%LOCALAPPDATA%\Siphon\bin\yt-dlp.exe`, then WinGet `yt-dlp`, then `yt-dlp` on `PATH`.
- **FFmpeg/ffprobe and Node.js**: Siphon-managed copies in `%LOCALAPPDATA%\Siphon\bin\` take precedence; system installations on `PATH` are used as a fallback.

Managed downloads come from official sources:

- **yt-dlp**: latest GitHub release executable.
- **FFmpeg**: [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) release essentials ZIP, verified with its SHA-256 sidecar.
- **Node.js**: latest LTS Windows x64 ZIP from [nodejs.org](https://nodejs.org/dist/), verified against `SHASUMS256.txt`.

Siphon passes `--ffmpeg-location` to yt-dlp only when both managed FFmpeg executables exist, and passes a managed Node.js path via `--js-runtimes`; otherwise it falls back to `PATH`.

## Security and limitations

- **LAN transfers are not encrypted.** Files and control messages use plaintext TCP/UDP on the local network. Pairing codes prevent accidental cross-pairing, not determined attacks. Use Siphon only on networks you trust.
- **Torrent routing** - a loopback SOCKS5 relay binds outgoing TCP peer connections to enabled local IPv4 addresses. UDP discovery and UDP trackers still use OS routing. This is not a VPN or firewall.
- **Direct downloads** - parallel workers share a range queue. Network selection applies at start or retry; single-stream servers use one path. Each path needs a distinct usable IPv4 address. Link speed is not a measure of internet throughput.
- **LAN discovery** - uses IPv4 broadcast. Networks that block broadcast or multicast may require connecting by IP address.
- **Interrupted direct downloads** - downloads with partial files return paused after restart. Resume reuses saved ranges when the strong ETag matches. Replacing a link with a different or missing ETag requires checking samples of the saved data against the new source. Older partial files without recovery records are left untouched.

## Contributing

For bug reports, [open an issue](https://github.com/qaizxr/siphon/issues) with your Windows version, steps to reproduce the problem, and the expected and actual results. Remove private links, tokens, and personal file paths from logs.

For pull requests, describe the change, include tests where applicable, and run the [quality checks](#quality-checks). Screenshots are helpful for interface changes.

## License

Siphon is available under the [MIT License](LICENSE). The bundled Inter fonts are distributed under the [SIL Open Font License](assets/fonts/OFL.txt). Third-party dependencies and optional media tools retain their respective licenses.
