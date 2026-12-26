<h1 align="center"><img src="docs/images/brand.svg" width="36" alt=""> Siphon</h1>

<p align="center">
  A native Windows app for downloads, torrents, and local file transfers.
</p>

<p align="center">
  <a href="https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe"><img alt="Download Siphon 2.0.0 for Windows x64" src="https://img.shields.io/badge/Download_for_Windows_x64-v2.0.0-1574C4?style=for-the-badge"></a>
</p>

<p align="center">
  <a href="https://github.com/qaizxr/siphon/releases/latest">Release notes</a> &nbsp; · &nbsp;
  <a href="docs/BUILDING.md">Build from source</a> &nbsp; · &nbsp;
  <a href="docs/REFERENCE.md">Technical reference</a> &nbsp; · &nbsp;
  <a href="LICENSE">MIT license</a>
</p>

![Siphon download queue with active, paused, and completed files and a live bandwidth graph](docs/images/downloads.png)

## Get started

1. [Download the Windows installer](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe) for **Windows 10 or 11 (x64)**. Setup installs Siphon for your account and adds a Start menu shortcut.
2. Open **Downloads** and press <kbd>Ctrl</kbd> + <kbd>L</kbd> to paste a file, media, or magnet link. Choose **Open torrent** for a local torrent file.
3. For media downloads, open **Settings → Advanced** to install or check yt-dlp, FFmpeg, and Node.js.

The installer is unsigned. Windows may display a publisher warning. You can compare the file's SHA-256 hash with the [release checksum](https://github.com/qaizxr/siphon/releases/download/v2.0.0/Siphon-2.0.0-Setup-x64.exe.sha256).

## What you can do

<table>
<tr>
<td width="50%" valign="top">

### <img src="docs/images/download.svg" width="22" alt=""> Manage downloads

Pause and resume files, replace expired links, select individual files from a torrent, or choose a video format and subtitles.

</td>
<td width="50%" valign="top">

### <img src="docs/images/networks.svg" width="22" alt=""> Combine connections

Use Wi-Fi and Ethernet together on supported downloads. Test each adapter separately to compare throughput, latency, and jitter.

</td>
</tr>
<tr>
<td valign="top">

### <img src="docs/images/transfer.svg" width="22" alt=""> Transfer between PCs

Pair nearby devices with a six-digit code, then send files, folders, or text directly over your local network.

</td>
<td valign="top">

### <img src="docs/images/share.svg" width="22" alt=""> Share with a browser

Scan a QR code on your phone to download files without installing an app. Enable uploads to send files back to your PC.

</td>
</tr>
</table>

**Use trusted networks for sharing.** LAN transfers and browser shares are unencrypted. Read the [networking limitations](docs/REFERENCE.md#security-and-limitations) before sharing sensitive files.

## Screenshots

| LAN transfer | Speed test |
| :--- | :--- |
| [![Sending a folder to a paired laptop](docs/images/transfer.png)](docs/images/transfer.png) | [![Speed test showing download, upload, ping, and jitter](docs/images/speed-test.png)](docs/images/speed-test.png) |

Screenshots use sample files, devices, and network results. Select an image to view it at full size.

## Contributing

For bug reports, [open an issue](https://github.com/qaizxr/siphon/issues) with your Windows version, steps to reproduce the problem, and the expected and actual results. Remove private links, tokens, and personal file paths from logs.

For pull requests, describe the change, include tests where applicable, and run the [quality checks](docs/BUILDING.md#quality-checks). Screenshots are helpful for interface changes.

## License

Siphon is available under the [MIT License](LICENSE). The bundled Inter fonts are distributed under the [SIL Open Font License](assets/fonts/OFL.txt). Third-party dependencies and optional media tools retain their respective licenses.
