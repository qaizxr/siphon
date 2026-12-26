<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/hero-light.png">
    <img alt="Siphon — Native Windows download manager, multi-adapter accelerator, and LAN transfer app" src="docs/images/hero-dark.png" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe"><img alt="Download Siphon v2.0.0 for Windows x64" src="https://img.shields.io/badge/Download-Windows_x64_v2.0.0-3FA4F0?style=flat-square&logo=windows11&logoColor=white" height="28"></a>
  &nbsp;
  <a href="https://github.com/qaizxr/siphon/releases/latest"><img alt="Release Notes" src="https://img.shields.io/badge/Release_Notes-v2.0.0-22272E?style=flat-square&logo=github&logoColor=white" height="28"></a>
  &nbsp;
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-22272E?style=flat-square" height="28"></a>
</p>

<p align="center">
  <a href="#features">Features</a> &nbsp;&middot;&nbsp;
  <a href="#screenshots">Screenshots</a> &nbsp;&middot;&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="docs/BUILDING.md">Build from Source</a> &nbsp;&middot;&nbsp;
  <a href="docs/REFERENCE.md">Reference</a>
</p>

<br>

<p align="center">
  <a href="docs/images/downloads.png">
    <img src="docs/images/downloads.png" alt="Siphon downloads view with active, paused, and completed items and a live bandwidth graph" width="100%">
  </a>
</p>

## Features

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/features-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/features-light.png">
    <img alt="Siphon features: Unified downloads, Multi-adapter merging, LAN device transfer, Browser sharing, Per-adapter speed test, and Native Windows UI" src="docs/images/features-dark.png" width="100%">
  </picture>
</p>

> [!WARNING]
> Paired LAN transfers and text messages are encrypted with mutual TLS 1.3 using pinned device certificates verified via the 6-digit pairing code. **Browser Share (HTTP)** and **LAN discovery broadcasts** remain unencrypted, and unpaired transfers are not authenticated against active man-in-the-middle attacks. Read the [security and limitations](docs/REFERENCE.md#security-and-limitations) before sharing sensitive files on untrusted networks.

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
