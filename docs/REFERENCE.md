# Siphon reference

## Data locations

- Settings, paired peers, and history: `%LOCALAPPDATA%\Siphon\settings.json`
- Local LAN TLS identity (self-signed device certificate and private key): `%LOCALAPPDATA%\Siphon\lan-identity.pem`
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

- **Encrypted LAN transfers (paired devices)** - all LAN TCP connections (pairing, file/folder transfers, and text messages) use mutual TLS 1.3 with a persistent self-signed device certificate stored in `%LOCALAPPDATA%\Siphon\lan-identity.pem`. During pairing, the initiator commits to a random nonce bound to its certificate before receiving the responder's nonce, both devices bind the TLS 1.3 exporter secret, both certificate SHA-256 fingerprints, and both nonces into the 6-digit confirmation code, and incoming pairing attempts are rate-limited to prevent online guessing. After pairing, each device pins the peer's certificate fingerprint in `settings.json` and rejects subsequent connections whose certificate does not match (if a paired device is reinstalled, forget it in Settings and pair again).
- **Unpaired LAN transfers** - file transfers to or from an unpaired device still use TLS 1.3 in transit (protecting against passive eavesdropping) and require manual approval, but without a pinned certificate they do not protect against an active man-in-the-middle attacker. Pair devices first on shared or untrusted networks.
- **Unencrypted local channels** - **Browser Share** serves downloads and optional uploads over plaintext HTTP on the local network, and **LAN discovery** uses plaintext IPv4 UDP broadcasts containing the device name and port. Use Browser Share only on networks you trust.
- **Torrent routing** - a loopback SOCKS5 relay binds outgoing TCP peer connections to enabled local IPv4 addresses. UDP discovery and UDP trackers still use OS routing. This is not a VPN or firewall.
- **Direct downloads** - parallel workers share a range queue. Network selection applies at start or retry; single-stream servers use one path. Each path needs a distinct usable IPv4 address. Link speed is not a measure of internet throughput.
- **LAN discovery** - uses IPv4 broadcast. Networks that block broadcast or multicast may require connecting by IP address.
- **Interrupted direct downloads** - downloads with partial files return paused after restart. Resume reuses saved ranges when the strong ETag matches. Replacing a link with a different or missing ETag requires checking samples of the saved data against the new source. Older partial files without recovery records are left untouched.
