# Siphon reference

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
- **LAN discovery** - runs mDNS / DNS-SD (`_siphon._tcp.local.` over IPv4 multicast `224.0.0.251:5353`, advertising device name, transfer port, and instance ID in SRV/TXT records and sending TTL=0 goodbye packets on shutdown) alongside IPv4 UDP broadcast on the configured transfer port. Peers seen over both transports are merged and deduplicated automatically. If multicast or port `5353` is unavailable, Siphon falls back to UDP broadcast without blocking LAN startup; networks that block both broadcast and multicast may require connecting by IP address.
- **Interrupted direct downloads** - downloads with partial files return paused after restart. Resume reuses saved ranges when the strong ETag matches. Replacing a link with a different or missing ETag requires checking samples of the saved data against the new source. Older partial files without recovery records are left untouched.
