# Siphon reference

## Data locations

- Settings, paired peers, and history: `%LOCALAPPDATA%\Siphon\settings.json`
- Local LAN TLS identity (self-signed device certificate and private key): `%LOCALAPPDATA%\Siphon\lan-identity.pem`
- Torrent session state: `%LOCALAPPDATA%\Siphon\torrents\`
- Pending download recovery records: `%LOCALAPPDATA%\Siphon\pending\`
- Siphon-managed media tools: `%LOCALAPPDATA%\Siphon\bin\` (`yt-dlp.exe`, `ffmpeg.exe`, `ffprobe.exe`, `node.exe`)
- Speed test history: `%LOCALAPPDATA%\Siphon\speedtest-history.json`
- Default download folder: `Downloads\Siphon` (configurable in Settings)
- In-progress direct downloads: hidden `.siphon-{id}.part` and `.siphon-{id}.state.json` files in the destination folder until finished or removed (legacy `.leach-{id}.part` and `.leach-{id}.state.json` files from older versions are still recognized, resumed, and cleaned up).

Media tool resolution:

- **yt-dlp**: `SIPHON_YT_DLP` override (falling back to legacy `LEACH_YT_DLP` if unset, when valid), then Siphon-managed `%LOCALAPPDATA%\Siphon\bin\yt-dlp.exe`, then WinGet `yt-dlp`, then `yt-dlp` on `PATH`.
- **FFmpeg/ffprobe and Node.js**: Siphon-managed copies in `%LOCALAPPDATA%\Siphon\bin\` take precedence; system installations on `PATH` are used as a fallback.

Managed downloads come from official sources:

- **yt-dlp**: latest GitHub release executable.
- **FFmpeg**: [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) release essentials ZIP, verified with its SHA-256 sidecar.
- **Node.js**: latest LTS Windows x64 ZIP from [nodejs.org](https://nodejs.org/dist/), verified against `SHASUMS256.txt`.

Siphon passes `--ffmpeg-location` to yt-dlp only when both managed FFmpeg executables exist, and passes a managed Node.js path via `--js-runtimes`; otherwise it falls back to `PATH`.

## Security and limitations

- **Encrypted LAN transfers (paired devices)** - all LAN TCP connections (pairing, file/folder transfers, and text messages) use mutual TLS 1.3 with a persistent self-signed device certificate stored in `%LOCALAPPDATA%\Siphon\lan-identity.pem`. During pairing, the initiator commits to a random nonce bound to its certificate before receiving the responder's nonce, both devices bind the TLS 1.3 exporter secret, both certificate SHA-256 fingerprints, and both nonces into the 6-digit confirmation code, and incoming pairing attempts are rate-limited to prevent online guessing. After pairing, each device pins the peer's certificate fingerprint in `settings.json` and rejects subsequent connections whose certificate does not match (if a paired device is reinstalled, forget it in Settings and pair again).
- **Unpaired LAN transfers** - file transfers to or from an unpaired device still use TLS 1.3 in transit (protecting against passive eavesdropping) and require manual approval, but without a pinned certificate they do not protect against an active man-in-the-middle attacker. Pair devices first on shared or untrusted networks.
- **Unencrypted local channels** - **Browser Share** serves shared downloads and offers approval-gated uploads over plaintext HTTP on the local network while Siphon is running, and **LAN discovery** uses plaintext IPv4 UDP broadcasts and mDNS announcements containing the device name and port. Use Browser Share only on networks you trust.
- **Torrent routing** - a loopback SOCKS5 relay binds outgoing TCP peer connections to enabled local IPv4 addresses. UDP discovery and UDP trackers still use OS routing. This is not a VPN or firewall.
- **Direct downloads** - parallel workers share a range queue and rebalance live across usable adapters as connections are enabled, disabled, plugged in, or unplugged, cancelling dropped paths and re-queuing unfinished ranges automatically. Single-stream servers without range support stay on one path. Each bound path needs a distinct usable IPv4 address. Link speed is not a measure of internet throughput.
- **LAN discovery** - runs mDNS / DNS-SD (`_siphon._tcp.local.` over IPv4 multicast `224.0.0.251:5353`, advertising device name, transfer port, and instance ID in SRV/TXT records and sending TTL=0 goodbye packets on shutdown) alongside IPv4 UDP broadcast on the configured transfer port. Peers seen over both transports are merged and deduplicated automatically. If multicast or port `5353` is unavailable, Siphon falls back to UDP broadcast without blocking LAN startup; networks that block both broadcast and multicast may require connecting by IP address.
- **Interrupted direct downloads** - downloads with partial files return paused after restart. Resume and same-origin link replacement reuse saved ranges with zero byte re-downloading when the strong ETag and total size match. When resuming or replacing a link across a different origin/mirror, or when the validator is missing or changed, Siphon verifies saved ranges in full for small partials (up to 1 MiB) and via bounded multi-point byte sampling (head, tail, and spaced interior blocks capped at 384 KiB) for larger partials, restarting from zero if bytes differ during resume. A mismatched replacement link is rejected and leaves saved progress intact, and transient network errors during verification preserve saved progress. Older partial files without recovery records are left untouched.
- **Safe output and partial cleanup** - removing a completed download with file deletion verifies the recorded file identity before deleting regular files, and for extracted ZIP folders and playlists deletes only tracked, unchanged outputs while retaining unrelated user files, modified files, and symlinks/junctions. Removing an unfinished download discards its owned partial files and staging directories.
- **Browser Share integrity and shutdown** - shared files are bound to their file object identity at registration and return `409 Conflict` if replaced at the same path. Incoming uploads wait for local approval before any file bytes are written, and approvals are bound to the current server session. Closing Siphon stops the share server, cancels active downloads, uploads, and pending approval prompts, and cleans up incomplete uploads.
- **Update checks** - Siphon can check GitHub Releases for newer versions of `qaizxr/siphon` without blocking startup and opens the official release installer or release page when requested.
