<div align="center">
  <img src="docs/images/logo.svg" alt="Siphon" width="72" height="72">
  <h1>Siphon</h1>
  <p>A native Windows download manager, multi-adapter accelerator, and LAN file transfer app.</p>
  <p>
    <a href="https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe"><img alt="Download for Windows x64" src="https://img.shields.io/badge/Download-Windows_x64_v2.0.0-3FA4F0?style=flat-square&logo=windows11&logoColor=white"></a>
    <a href="https://github.com/qaizxr/siphon/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/qaizxr/siphon?style=flat-square&color=2d333b"></a>
    <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-2d333b?style=flat-square"></a>
  </p>
  <p>
    <a href="#features">Features</a> &middot;
    <a href="#screenshots">Screenshots</a> &middot;
    <a href="#quick-start">Quick Start</a> &middot;
    <a href="docs/BUILDING.md">Build from Source</a> &middot;
    <a href="docs/REFERENCE.md">Reference</a>
  </p>
</div>

<br>

<p align="center">
  <a href="docs/images/downloads.png">
    <img src="docs/images/downloads.png" alt="Siphon downloads view with active, paused, and completed items and a live bandwidth graph" width="100%">
  </a>
</p>

## Features

- **Unified downloads** — Handle direct HTTP/HTTPS downloads, magnet links, `.torrent` files, and `yt-dlp` media links in one queue. Pause, resume, replace expired links, pick files inside a torrent, or choose video formats and subtitles.
- **Multi-adapter merging** — Use Wi-Fi and Ethernet together on supported segmented downloads and route torrent peer connections across selected adapters.
- **LAN device transfer** — Discover nearby Siphon PCs over your local network, pair with a six-digit code, and send files, folders, or text directly.
- **Browser sharing** — Share a local HTTP link or QR code so any phone or browser can download files without installing an app, with optional uploads back to your PC.
- **Per-adapter speed test** — Measure download speed, upload speed, latency, and jitter per network interface with saved history.
- **Library & archives** — Search download and transfer history, reveal files in Explorer, and extract ZIP archives.
- **Native Windows app** — Written in Rust with [GPUI](https://www.gpui.rs/) for low overhead, fast startup, and dark/light themes.

> [!WARNING]
> LAN transfers and browser shares are unencrypted. Pairing codes prevent accidental cross-pairing, not determined attacks. Use sharing only on trusted networks, and read the [networking limitations](docs/REFERENCE.md#security-and-limitations) before sharing sensitive files.

## Screenshots

<p align="center">
  <a href="docs/images/networks.png"><img src="docs/images/networks.png" alt="Networks page merging Ethernet and Wi-Fi throughput" width="49%"></a>
  <a href="docs/images/transfer.png"><img src="docs/images/transfer.png" alt="LAN Transfer page sending a folder to a paired laptop" width="49%"></a>
</p>
<p align="center">
  <sub><b>Networks</b> — combine Ethernet and Wi-Fi &nbsp;&middot;&nbsp; <b>LAN Transfer</b> — send files and folders between paired PCs</sub>
</p>

<br>

<p align="center">
  <a href="docs/images/share.png"><img src="docs/images/share.png" alt="Browser Share page with QR code and upload toggle" width="49%"></a>
  <a href="docs/images/speed-test.png"><img src="docs/images/speed-test.png" alt="Speed Test page showing download, upload, ping, and jitter" width="49%"></a>
</p>
<p align="center">
  <sub><b>Browser Share</b> — QR downloads and optional uploads &nbsp;&middot;&nbsp; <b>Speed Test</b> — per-adapter throughput, ping, and jitter</sub>
</p>

## Quick Start

1. [Download Siphon 2.0.0 for Windows x64](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe) (Windows 10 or 11). Setup installs for the current user and adds a Start menu shortcut.
2. In **Downloads**, press <kbd>Ctrl</kbd> + <kbd>L</kbd> to paste a file, media, or magnet link — or select **Open torrent** for a local `.torrent` file.
3. For media downloads, open **Settings &rarr; Advanced** to install or check `yt-dlp`, `FFmpeg`, and `Node.js`.

> [!NOTE]
> The installer is unsigned, so Windows may display a publisher warning. You can verify the file against the [release SHA-256 checksum](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe.sha256):
>
> ```powershell
> Get-FileHash .\Siphon-2.0.0-Setup-x64.exe -Algorithm SHA256
> ```

<details>
<summary>Keyboard shortcuts</summary>

| Shortcut | Action |
| :--- | :--- |
| <kbd>Ctrl</kbd> + <kbd>L</kbd> | Focus link / magnet input |
| <kbd>Ctrl</kbd> + <kbd>F</kbd> | Search downloads or library |
| <kbd>Ctrl</kbd> + <kbd>1</kbd> &ndash; <kbd>7</kbd> | Switch between Downloads, Transfer, Share, Networks, Speed Test, Library, and Settings |

</details>

## Building & Reference

- **[Building Siphon](docs/BUILDING.md)** — Prerequisites, `cargo run`, quality checks, installer builds, and project structure.
- **[Technical Reference](docs/REFERENCE.md)** — Data paths, media tool resolution, recovery behavior, and security limitations.

## Contributing

For bug reports, [open an issue](https://github.com/qaizxr/siphon/issues) with your Windows version, steps to reproduce, and expected vs. actual results. Remove private links, tokens, and personal file paths from logs.

For pull requests, describe the change, add tests where applicable, and run the [quality checks](docs/BUILDING.md#quality-checks).

## License

Siphon is licensed under the [MIT License](LICENSE). Bundled Inter fonts are distributed under the [SIL Open Font License](assets/fonts/OFL.txt). Third-party crates and optional media tools retain their respective licenses.
