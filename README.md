<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/hero-light.svg">
    <img alt="Siphon — Native Windows download manager, multi-adapter accelerator and LAN transfer app" src="docs/images/hero-dark.svg" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe"><img alt="Download Siphon v2.0.0 for Windows x64" src="https://img.shields.io/badge/Download_for_Windows_x64-v2.0.0-2B8CE0?style=for-the-badge&logo=windows11&logoColor=white" height="36"></a>
  &nbsp;
  <a href="https://github.com/qaizxr/siphon/releases/latest"><img alt="Release Notes" src="https://img.shields.io/badge/Release_Notes-v2.0.0-1C2331?style=for-the-badge&logo=github&logoColor=white" height="36"></a>
  &nbsp;
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-0F766E?style=for-the-badge" height="36"></a>
</p>

<p align="center">
  <a href="#features">Features</a> &nbsp;&middot;&nbsp;
  <a href="#showcase">Showcase</a> &nbsp;&middot;&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="docs/BUILDING.md">Build from Source</a> &nbsp;&middot;&nbsp;
  <a href="docs/REFERENCE.md">Technical Reference</a>
</p>

<br>

<p align="center">
  <a href="docs/images/showcase-hero.png">
    <img src="docs/images/showcase-hero.png" alt="Siphon download queue with active, paused, and completed files and a live bandwidth graph" width="100%">
  </a>
</p>

---

## Features

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/features-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/features-light.svg">
    <img alt="Siphon features: Unified Downloads, Multi-Adapter Merging, LAN Device Transfer, Instant Browser Share, Per-Adapter Speed Test, and Native Rust and GPUI" src="docs/images/features-dark.svg" width="100%">
  </picture>
</p>

> [!WARNING]
> **Use trusted networks for local sharing.** LAN transfers and browser shares use unencrypted local TCP/HTTP traffic for maximum throughput. Read the [security and networking limitations](docs/REFERENCE.md#security-and-limitations) before sharing sensitive files.

---

## Showcase

<p align="center">
  <a href="docs/images/showcase-networks.png"><img src="docs/images/showcase-networks.png" alt="Multi-Adapter Merging combining Ethernet and Wi-Fi throughput" width="48.5%"></a>
  &nbsp;&nbsp;
  <a href="docs/images/showcase-transfer.png"><img src="docs/images/showcase-transfer.png" alt="LAN Device Transfer sending a folder to a paired laptop" width="48.5%"></a>
</p>

<p align="center">
  <a href="docs/images/showcase-share.png"><img src="docs/images/showcase-share.png" alt="Instant Browser Share with QR code and upload support" width="48.5%"></a>
  &nbsp;&nbsp;
  <a href="docs/images/showcase-speedtest.png"><img src="docs/images/showcase-speedtest.png" alt="Per-Adapter Speed Test showing download, upload, ping, and jitter" width="48.5%"></a>
</p>

<p align="center">
  <sub>Screenshots use sample files, devices, and network readings. Click any card to inspect at full resolution.</sub>
</p>

---

## Quick Start

1. **[Download Siphon 2.0.0 for Windows x64](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe)** (Windows 10 or 11). Setup installs for your user account and adds a Start menu shortcut.
2. Press <kbd>Ctrl</kbd> + <kbd>L</kbd> in **Downloads** to paste a direct file URL, media link, or magnet link — or click **Open torrent** for a `.torrent` file.
3. For video and audio downloads, open **Settings &rarr; Advanced** to install or check managed copies of **yt-dlp**, **FFmpeg**, and **Node.js**.

> [!NOTE]
> The installer is currently unsigned, so Windows SmartScreen may show a publisher warning. You can verify the download against the [release SHA-256 checksum](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe.sha256):
>
> ```powershell
> Get-FileHash .\Siphon-2.0.0-Setup-x64.exe -Algorithm SHA256
> ```

<details>
<summary><strong>Keyboard shortcuts</strong></summary>
<br>

| Shortcut | Action |
| :--- | :--- |
| <kbd>Ctrl</kbd> + <kbd>L</kbd> | Focus link / magnet input |
| <kbd>Ctrl</kbd> + <kbd>F</kbd> | Search downloads or library |
| <kbd>Ctrl</kbd> + <kbd>1</kbd> &ndash; <kbd>7</kbd> | Switch between Downloads, Transfer, Share, Networks, Speed Test, Library, and Settings |

</details>

<details>
<summary><strong>Architecture &amp; built with</strong></summary>
<br>

- **UI:** [GPUI](https://www.gpui.rs/) + `gpui-component` — GPU-accelerated native rendering on Windows without a browser runtime.
- **Engine:** `tokio`, `reqwest` (HTTP/2 + rustls), `librqbit` (BitTorrent), and optional managed `yt-dlp` + `FFmpeg`.
- **Docs:** See [Building Siphon](docs/BUILDING.md) to compile from source or build the installer, and [Technical Reference](docs/REFERENCE.md) for data paths, recovery behavior, and routing details.

</details>

---

## Contributing

- **Bug reports:** [Open an issue](https://github.com/qaizxr/siphon/issues) with your Windows version, reproduction steps, and expected vs. actual behavior. Redact private links, tokens, and personal file paths from logs.
- **Pull requests:** Keep changes focused, include tests where applicable, and run the [quality checks](docs/BUILDING.md#quality-checks) (`cargo fmt --check`, `cargo test --locked`, `cargo clippy`).

## License

Siphon is released under the [MIT License](LICENSE). The bundled Inter fonts are distributed under the [SIL Open Font License](assets/fonts/OFL.txt). Third-party crates and optional media tools retain their respective licenses.
