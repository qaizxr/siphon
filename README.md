<div align="center">
  <img src="docs/images/brand.svg" alt="Siphon icon" width="64" height="64">
  <h1>Siphon</h1>
  <p>A native Windows download manager, multi-adapter accelerator, and LAN file transfer app built with Rust and GPUI.</p>

  <p>
    <a href="https://github.com/qaizxr/siphon/releases/download/v3.0.1/Siphon-3.0.1-Setup-x64.exe"><img alt="Download Siphon v3.0.1 for Windows x64" src="https://img.shields.io/badge/Download-Windows_x64_v3.0.1-1C7ED6?style=flat-square&logo=windows11&logoColor=white"></a>
    <a href="https://github.com/qaizxr/siphon/releases/latest"><img alt="Release Notes" src="https://img.shields.io/github/v/release/qaizxr/siphon?style=flat-square&logo=github&color=2d333b"></a>
    <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-2d333b?style=flat-square"></a>
  </p>

  <p>
    <a href="#features">Features</a> &middot;
    <a href="#screenshots">Screenshots</a> &middot;
    <a href="#quick-start">Quick Start</a> &middot;
    <a href="docs/BUILDING.md">Build from Source</a> &middot;
    <a href="docs/REFERENCE.md">Reference</a>
  </p>
</div>

![Siphon downloads view showing active, paused, and completed items with a live bandwidth graph](docs/images/downloads.png)

*Screenshots show the current Windows source build with sample data.*

## Features

- **Unified Downloads** — Manage direct HTTP/HTTPS files, `.torrent` files, `magnet:` links (with Windows file and protocol associations), and online media (via `yt-dlp` and `FFmpeg`) from a single queue with pause, resume, byte-verified link replacement, and safe deletion that protects unrelated or replaced files.
- **Multi-Adapter Acceleration** — Combine bandwidth across multiple active network interfaces (such as Ethernet and Wi-Fi) with live mid-download worker rebalancing as connections are toggled, plugged in, or unplugged.
- **Encrypted LAN Device Transfer** — Discover nearby PCs via mDNS and UDP broadcast, pair with a 6-digit code, and send files, folders, or text over mutual TLS 1.3 with pinned peer certificates.
- **Browser Sharing** — Share files over LAN with phones or other devices using a QR code while Siphon is running, with per-file approval for incoming uploads, file identity checks, and immediate cancellation when sharing stops.
- **Per-Adapter Speed Test** — Measure download, upload, ping, and jitter independently for each network interface.
- **Native Windows UI** — Fast, GPU-accelerated Rust + GPUI desktop app with a custom frameless caption strip using native window controls, snap layouts and hit-testing, an adaptive navigation sidebar, live network activity, and built-in update checks.

> [!WARNING]
> Paired LAN transfers and text messages are encrypted with mutual TLS 1.3 using pinned device certificates verified via the 6-digit pairing code. **Browser Share (HTTP)** and **LAN discovery announcements (mDNS and UDP broadcast)** remain unencrypted, and unpaired transfers are not authenticated against active man-in-the-middle attacks. Read the [security and limitations](docs/REFERENCE.md#security-and-limitations) before sharing sensitive files on untrusted networks.

## Screenshots

### Networks
Combine Ethernet, Wi-Fi, and other active adapters to merge throughput.

![Networks page merging Ethernet and Wi-Fi throughput](docs/images/networks.png)

### LAN Transfer
Send files and folders directly between paired PCs on your local network.

![LAN Transfer page sending a folder to a paired laptop](docs/images/transfer.png)

### Browser Share
Share files to any device via QR code, with approval-gated incoming uploads.

![Browser Share page with QR code, shared files, and upload folder settings](docs/images/share.png)

### Speed Test
Test download speed, upload speed, ping, and jitter per network adapter.

![Speed Test page showing download, upload, ping, and jitter](docs/images/speed-test.png)

## Quick Start

1. [Download Siphon 3.0.1 for Windows x64](https://github.com/qaizxr/siphon/releases/download/v3.0.1/Siphon-3.0.1-Setup-x64.exe) (Windows 10 or 11). Setup installs for the current user, adds a Start menu shortcut, and can register `.torrent` files and `magnet:` links.
2. In **Downloads**, press <kbd>Ctrl</kbd> + <kbd>L</kbd>, paste a file, media, or magnet link, and press <kbd>Enter</kbd>. To add a `.torrent` file, press <kbd>Ctrl</kbd> + <kbd>O</kbd> or drop it on the window.
3. For media downloads, open **Settings → Advanced** to install or check `yt-dlp`, `FFmpeg`, and `Node.js`.

Use the two icons in **Downloads** to switch between **List** and **Table**, and the **Dark mode** switch in **Settings → General** to change the appearance. Siphon remembers both choices.

> [!NOTE]
> The installer is unsigned, so Windows may display a publisher warning. You can verify the file against the [release SHA-256 checksum](https://github.com/qaizxr/siphon/releases/download/v3.0.1/Siphon-3.0.1-Setup-x64.exe.sha256):
>
> ```powershell
> Get-FileHash .\Siphon-3.0.1-Setup-x64.exe -Algorithm SHA256
> ```

<details>
<summary>Keyboard shortcuts</summary>

| Shortcut | Action |
| :--- | :--- |
| <kbd>Ctrl</kbd> + <kbd>L</kbd> | Focus the download link field |
| <kbd>Ctrl</kbd> + <kbd>O</kbd> | Open a torrent file |
| <kbd>Ctrl</kbd> + <kbd>H</kbd> | Open download history |
| <kbd>Ctrl</kbd> + <kbd>F</kbd> | Search Downloads, History or Library |
| <kbd>Ctrl</kbd> + <kbd>B</kbd> | Collapse or expand the sidebar in a wide window |
| <kbd>Space</kbd> | Pause or resume the selected download |
| <kbd>Enter</kbd> | Submit a link in the editor or show a completed queue item in Explorer |
| <kbd>Delete</kbd> | Ask to remove the selected download |
| <kbd>Esc</kbd> | Close a dialog, cancel removal or clear the selection |
| <kbd>Ctrl</kbd> + <kbd>1</kbd> – <kbd>7</kbd> | Switch between Downloads, Transfer, Share, Networks, Speed Test, Library, and Settings |

</details>

## Building & Reference

- **[Building Siphon](docs/BUILDING.md)** — Prerequisites, `cargo run`, quality checks, installer builds, and project structure.
- **[Technical Reference](docs/REFERENCE.md)** — Data paths, media tool resolution, recovery behavior, and security limitations.

## Contributing

For bug reports, [open an issue](https://github.com/qaizxr/siphon/issues) with your Windows version, steps to reproduce, and expected vs. actual results. Remove private links, tokens, and personal file paths from logs.

For pull requests, describe the change, add tests where applicable, and run the [quality checks](docs/BUILDING.md#quality-checks).

## License

Siphon is licensed under the [MIT License](LICENSE). Bundled IBM Plex Sans fonts are distributed under the [SIL Open Font License](assets/fonts/OFL.txt). Third-party crates and optional media tools retain their respective licenses.
