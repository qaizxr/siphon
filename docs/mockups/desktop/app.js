/* Siphon desktop — flat dark workspace mockups. */
(function () {
  const ICONS = window.ICONS || {};
  const icon = (name, size = 16, style = '') =>
    `<span class="ic" style="width:${size}px;height:${size}px;${style}">${ICONS[name] || ''}</span>`;
  const sw = (on) => `<span class="switch ${on ? 'on' : ''}"></span>`;

  const TABS = [
    ['downloads', 'Downloads', 'download'],
    ['transfer', 'Transfer', 'transfer'],
    ['share', 'Share', 'share'],
    ['networks', 'Networks', 'networks'],
    ['speedtest', 'Speed Test', 'speedtest'],
    ['library', 'Library', 'library'],
  ];

  function titlebar(active) {
    const tabs = TABS.map(([id, label, ic]) => {
      return `<span class="tab ${active === id ? 'active' : ''}">${icon(ic, 14)}<span>${label}</span></span>`;
    }).join('');
    return `<header class="titlebar">
      <div class="brand">${icon('brand', 16)}</div>
      <nav class="tabs">${tabs}</nav>
      <div class="titlebar-spacer"></div>
      <div class="titlebar-actions">
        <span class="icon-btn sm">${icon('clock', 15)}</span>
        <span class="icon-btn sm ${active === 'settings' ? 'active' : ''}">${icon('settings', 15)}</span>
      </div>
      <div class="win-controls">
        <span class="win-btn">${icon('minus', 11)}</span>
        <span class="win-btn">${icon('square', 11)}</span>
        <span class="win-btn">${icon('close', 11)}</span>
      </div>
    </header>`;
  }

  const frame = (inner, theme = '') =>
    `<div class="app ${theme ? `theme-${theme}` : ''}"><div class="screen">${inner}</div></div>`;

  const selectPill = (text, iconName = '') =>
    `<span class="select-pill">${iconName ? icon(iconName, 13) : ''}<span>${text}</span>${icon('chevron-down', 12)}</span>`;

  /* ─────────────────────────── downloads ─────────────────────────── */
  function graphSvg() {
    const w = 500;
    const h = 128;
    const top = 6;
    const bottom = 22;
    const plotH = h - top - bottom;
    const dl = [18, 20, 17, 19, 22, 25, 23, 27, 30, 26, 24, 28, 31, 33, 30, 34, 32, 29, 33, 35, 31, 28, 30, 32, 35, 32, 34, 29, 31, 30, 33, 31.4];
    const ul = [1.2, 1.5, 1.1, 1.6, 1.8, 1.4, 1.9, 1.7, 2.0, 1.6, 1.8, 2.1, 1.9, 1.7, 1.5, 1.8, 2.0, 1.6, 1.4, 1.7, 1.9, 1.5, 1.6, 1.8, 1.7, 1.4, 1.6, 1.8, 1.7, 1.5, 1.6, 1.74];
    const max = 40;
    const pts = (arr, minMax = max) =>
      arr.map((v, i) => [((i / (arr.length - 1)) * w).toFixed(1), (top + plotH - (v / minMax) * plotH).toFixed(1)]);
    const d = pts(dl);
    const u = pts(ul);
    const line = (p) => p.map((pt, i) => `${i ? 'L' : 'M'}${pt[0]},${pt[1]}`).join(' ');
    const area = `${line(d)} L${w},${top + plotH} L0,${top + plotH} Z`;
    const grid = [0, 0.5, 1]
      .map((f) => `<line x1="0" y1="${(top + plotH * f).toFixed(1)}" x2="${w}" y2="${(top + plotH * f).toFixed(1)}" stroke="var(--line)" stroke-width="1"/>`)
      .join('');
    return `<svg viewBox="0 0 ${w} ${h}" width="100%" height="128" preserveAspectRatio="none" style="display:block;margin-top:4px">
      <defs>
        <linearGradient id="areaSky" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stop-color="var(--sky)" stop-opacity="0.30"/>
          <stop offset="1" stop-color="var(--sky)" stop-opacity="0"/>
        </linearGradient>
      </defs>
      ${grid}
      <path d="${area}" fill="url(#areaSky)"/>
      <path d="${line(d)}" fill="none" stroke="var(--sky)" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"/>
      <path d="${line(u)}" fill="none" stroke="var(--soft-blue)" stroke-width="1.4" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"/>
      <circle cx="${d[d.length - 1][0]}" cy="${d[d.length - 1][1]}" r="3" fill="var(--sky)"/>
      <text x="0" y="${h - 6}" font-family="DM Sans, sans-serif" font-size="9.5" fill="var(--muted)">-60s</text>
      <text x="${w / 2}" y="${h - 6}" text-anchor="middle" font-family="DM Sans, sans-serif" font-size="9.5" fill="var(--muted)">-30s</text>
      <text x="${w}" y="${h - 6}" text-anchor="end" font-family="DM Sans, sans-serif" font-size="9.5" fill="var(--muted)">Now</text>
    </svg>`;
  }

  function downloadsScreen() {
    const rows = [
      { name: 'Alpine timelapse.mp4', meta: 'videos.example.com · HTTP', ic: 'clapperboard', pct: 66, note: '1.73 GB / 2.62 GB', speed: '16.4 MB/s', eta: '56s', tone: 'sky', active: true, action: 'pause' },
      { name: 'Studio photos.zip', meta: 'cdn.example.net · HTTP', ic: 'folder', pct: 35, note: '512 MB / 1.43 GB', speed: '10.0 MB/s', eta: '1m 35s', tone: 'sky', action: 'pause' },
      { name: 'debian-amd64.iso', meta: 'mirror.example.org · HTTP', ic: 'download', pct: 80, note: '3.05 GB / 3.82 GB', speed: '4.96 MB/s', eta: '2m 38s', tone: 'sky', action: 'pause' },
      { name: 'Field recordings.wav', meta: 'media.example.fm · yt-dlp', ic: 'music', pct: 47, note: '180 MB / 381 MB', tone: 'amber', status: 'amber', statusText: 'Paused', action: 'resume' },
      { name: 'Textures.zip', meta: 'files.example.com · HTTP', ic: 'archive', pct: 100, note: '128 MB', tone: 'green', status: 'green', statusText: 'Completed' },
      { name: 'Project brief.pdf', meta: 'docs.example.com · HTTP', ic: 'file', pct: 100, note: '8.00 MB', tone: 'green', status: 'green', statusText: 'Completed' },
      { name: 'Lake at dusk.png', meta: 'photos.example.org · HTTP', ic: 'image', pct: 100, note: '19.0 MB', tone: 'green', status: 'green', statusText: 'Completed' },
    ];
    const rowHtml = rows
      .map((r) => {
        const mid = r.status
          ? `<span class="status-text ${r.status}">${r.status === 'green' ? icon('check-circle', 13) : icon('pause', 12)}${r.statusText}</span>`
          : `<span class="dl-speed num">${r.speed}</span>`;
        const eta = r.eta ? `<span class="dl-eta num">${r.eta}</span>` : `<span class="dl-eta">—</span>`;
        const action = r.action
          ? `<span class="icon-btn sm" style="${r.active ? 'color:var(--text)' : ''}">${icon(r.action, 13)}</span>`
          : `<span></span>`;
        return `<div class="dl-row ${r.active ? 'active' : ''}">
          <div class="dl-file"><span class="tile">${icon(r.ic, 14)}</span>
            <div style="min-width:0"><div class="dl-name">${r.name}</div><div class="dl-meta">${r.meta}</div></div>
          </div>
          <div class="pcol"><div class="pbarline"><div class="bar ${r.tone === 'sky' ? '' : r.tone}"><i style="width:${r.pct}%"></i></div><span class="pct ${r.tone} num">${r.pct}%</span></div><div class="pnote num">${r.note}</div></div>
          <div>${mid}</div>
          ${eta}
          ${action}
        </div>`;
      })
      .join('');

    const left = `<section class="pane" style="flex:1.62">
      <div class="pane-pad">
        <div class="between" style="align-items:flex-start">
          <div><h1>Downloads</h1><p class="sub">Paste a link, open a torrent, or pick up where you left off.</p></div>
          <div class="row gap4">
            <span class="icon-btn bg">${icon('clock', 14)}</span>
            <span class="icon-btn bg">${icon('more', 14)}</span>
          </div>
        </div>
        <div class="composer-row">
          <div class="composer">${icon('link', 14)}<span class="placeholder">Paste a link, magnet, or media URL</span><span class="kbd-pill">Ctrl L</span><span class="btn primary lg">${icon('download', 13)}<span>Download</span></span></div>
          <span class="torrent-btn">${icon('magnet', 14)}<span>Open torrent</span></span>
        </div>
        <div class="dl-toolbar">
          <div class="seg">
            <span class="seg-item active">All <span class="count">7</span></span>
            <span class="seg-item">Active <span class="count">3</span></span>
            <span class="seg-item">Paused <span class="count">1</span></span>
            <span class="seg-item">Completed <span class="count">3</span></span>
          </div>
          <div class="row gap6">
            <span class="btn sm ghost">${icon('pause', 12)}<span>Pause all</span></span>
            <span class="btn sm ghost">${icon('resume', 12)}<span>Resume all</span></span>
          </div>
        </div>
        <div class="dl-head"><span class="micro">File</span><span class="micro">Progress</span><span class="micro">Speed</span><span class="micro">ETA</span><span></span></div>
        <div class="dl-list">${rowHtml}</div>
        <div class="dl-footer">
          <div class="row gap8"><b>3 downloading</b><span>31.4 MB/s</span><span style="color:var(--green)">Merging 2 networks</span></div>
          <div class="num">5.29 GB of 7.87 GB · 67.2%</div>
        </div>
      </div>
    </section>`;

    const right = `<section class="pane" style="flex:1">
      <div class="pane-pad">
        <div class="activity-head">
          <div><div class="micro">Activity</div><h2 style="margin-top:3px">Live throughput</h2></div>
        </div>
        <div class="graph-card">
          <div class="graph-legend">
            <span class="legend-item"><span style="width:10px;height:2px;border-radius:2px;background:var(--sky);display:inline-block"></span>Download</span>
            <span class="legend-item"><span style="width:10px;height:2px;border-radius:2px;background:var(--soft-blue);display:inline-block"></span>Upload</span>
            <span style="margin-left:auto">Last 60 seconds</span>
          </div>
          ${graphSvg()}
        </div>
        <div class="activity-stats">
          <div class="stat"><div class="micro">Current</div><div class="stat-val num" style="color:var(--sky-text)">31.4 <small>MB/s</small></div></div>
          <div class="stat"><div class="micro">Peak</div><div class="stat-val num">36.3 <small>MB/s</small></div></div>
          <div class="stat"><div class="micro">Upload</div><div class="stat-val num">1.74 <small>MB/s</small></div></div>
          <div class="stat"><div class="micro">Total</div><div class="stat-val num">5.29 <small>GB</small></div></div>
        </div>
        <div class="sel-card">
          <div class="row gap10">
            <span class="tile lg">${icon('clapperboard', 16)}</span>
            <div class="grow"><div class="dl-name" style="font-size:12.5px">Alpine timelapse.mp4</div><div class="dl-meta">videos.example.com · MP4 · 2.62 GB</div></div>
          </div>
          <div class="row gap8" style="margin-top:11px"><div class="bar tall"><i style="width:66%"></i></div></div>
          <div class="sel-meta">
            <div><div class="micro">Received</div><div class="v num">1.73 GB</div></div>
            <div><div class="micro">Speed</div><div class="v num">16.4 MB/s</div></div>
            <div><div class="micro">ETA</div><div class="v num">56 s</div></div>
          </div>
          <div class="sel-loc">${icon('folder-open', 12)}<span>Save to</span><span class="path mono">D:\\Downloads\\alpine-timelapse.mp4</span></div>
          <div class="sel-actions">
            <span class="btn">${icon('pause', 12)}<span>Pause</span></span>
            <span class="btn danger-ghost">${icon('stop-circle', 12)}<span>Cancel</span></span>
            <span class="grow"></span>
            <span class="icon-btn bg sm">${icon('folder-open', 13)}</span>
          </div>
        </div>
        <div class="adapters-mini">
          <div class="micro">Merged adapters</div>
          <div class="adapter-mini-row" style="margin-top:5px">${icon('ethernet', 13)}<span class="nm">Ethernet</span><div class="bar"><i style="width:75%"></i></div><span class="val num">23.5 MB/s</span></div>
          <div class="adapter-mini-row">${icon('wifi', 13)}<span class="nm">Wi-Fi</span><div class="bar light"><i style="width:25%"></i></div><span class="val num">7.9 MB/s</span></div>
        </div>
      </div>
    </section>`;

    return `${titlebar('downloads')}<main class="stage">${left}${right}</main>`;
  }

  /* ─────────────────────────── networks ─────────────────────────── */
  function networksScreen() {
    const row = (active, ic, name, sub, speed, share, shareAlt) => `<div class="net-row ${active ? 'active' : ''}">
      <div class="net-id"><span class="tile">${icon(ic, 17)}</span><div style="min-width:0"><div class="net-name">${name}</div><div class="net-sub">${sub}</div></div></div>
      <div class="net-stat"><div class="micro">Throughput</div><div class="v num ${active ? 'sky' : ''}">${speed}</div></div>
      <div class="net-share"><div class="micro">Share</div><div class="bar ${shareAlt ? 'light' : ''}" style="margin-top:6px"><i style="width:${share}%"></i></div><div class="v num">${share}% of total</div></div>
      <div class="net-toggle"><span>On</span>${sw(true)}</div>
    </div>`;

    return `${titlebar('networks')}<main class="stage">
      <section class="pane" style="flex:1">
        <div class="pane-pad" style="padding:20px 24px">
          <div class="between" style="align-items:flex-start">
            <div><h1>Networks</h1><p class="sub">Choose which connections Siphon can use for downloads and torrents.</p></div>
            <span class="btn">${icon('refresh', 13)}<span>Refresh</span></span>
          </div>
          <div class="net-hero">
            <div class="net-hero-main">
              <div class="micro">Network merging</div>
              <div class="net-hero-value num">31.4 <span>MB/s combined</span></div>
              <div class="sub" style="margin-top:2px">Traffic is balanced across Ethernet and Wi-Fi by available capacity.</div>
            </div>
            <div class="net-metric"><div class="micro">Combined link</div><div class="v num">1.9 Gbps</div></div>
            <div class="net-metric"><div class="micro">Traffic share</div><div class="share-bar"><i style="width:75%"></i><i class="alt" style="width:25%"></i></div><div class="row gap8" style="margin-top:5px;font-size:10px;color:var(--muted)"><span>Ethernet 75%</span><span>Wi-Fi 25%</span></div></div>
          </div>
          <div class="net-section-head">
            <span class="section-title">Adapters</span>
            <span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">Changes apply immediately</span>
          </div>
          <div class="list" style="gap:4px">
            ${row(true, 'ethernet', 'Ethernet', '192.0.2.14 · 1 Gbps link', '23.5 MB/s', 75, false)}
            ${row(false, 'wifi', 'Wi-Fi', '192.0.2.21 · 866 Mbps link', '7.9 MB/s', 25, true)}
          </div>
          <div class="note">${icon('info', 15)}<div>With two or more adapters enabled, Siphon splits HTTP range requests and torrent peers across them. Torrent DHT and local peer discovery stay on while any adapter is active.</div></div>
        </div>
      </section>
    </main>`;
  }

  /* ─────────────────────────── transfer ─────────────────────────── */
  function transferScreen() {
    const recents = [
      { ic: 'file', name: 'Presentation.pdf', meta: 'From Studio laptop · 18 MB', time: '2 min ago' },
      { ic: 'message', name: 'notes.txt', meta: 'From Office PC · 4 KB', time: 'Yesterday' },
      { ic: 'image', name: 'Studio photos', meta: 'From Studio laptop · 312 files', time: 'Last week' },
      { ic: 'folder', name: 'Installer.exe', meta: 'To Office PC · 62 MB', time: 'Dec 20' },
    ]
      .map((r) => `<div class="recent-row"><span class="tile">${icon(r.ic, 13)}</span><div class="grow"><div class="recent-name truncate">${r.name}</div><div class="recent-meta truncate">${r.meta}</div></div><span class="recent-time">${r.time}</span></div>`)
      .join('');

    const left = `<section class="pane" style="flex:1.62">
      <div class="pane-pad">
        <div class="between" style="align-items:flex-start">
          <div><h1>Transfer</h1><p class="sub">Send files, folders, or text to nearby Siphon devices on your LAN.</p></div>
          <span class="btn">${icon('key', 13)}<span>Pair device</span></span>
        </div>
        <div class="conn-row"><span class="micro">Connection</span>
          <div class="seg"><span class="seg-item active">${icon('networks', 12)}Auto</span><span class="seg-item">${icon('wifi', 12)}Wi-Fi</span><span class="seg-item">${icon('ethernet', 12)}Ethernet</span><span class="seg-item">${icon('thunderbolt', 12)}Thunderbolt</span></div>
        </div>
        <div class="net-section-head" style="margin-top:16px;padding-left:8px"><span class="section-title">Nearby devices</span><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">Encrypted with paired devices</span></div>
        <div class="list" style="gap:5px">
          <div class="device-row active">
            <div class="device-id"><span class="tile xl">${icon('laptop', 18)}</span><div style="min-width:0"><div class="device-name">Studio laptop <span class="status-text green" style="font-size:10.5px">Paired</span></div><div class="device-sub">Wi-Fi · 192.0.2.33 · online</div></div></div>
            <div class="device-actions"><span class="btn sm">${icon('message', 12)}<span>Text</span></span><span class="btn sm">${icon('file', 12)}<span>Files</span></span><span class="btn sm">${icon('folder', 12)}<span>Folder</span></span></div>
          </div>
          <div class="device-row">
            <div class="device-id"><span class="tile xl">${icon('monitor', 18)}</span><div style="min-width:0"><div class="device-name">Office PC <span class="status-text" style="font-size:10.5px;color:var(--muted)">Not paired</span></div><div class="device-sub">Wi-Fi · 192.0.2.31</div></div></div>
            <div class="device-actions"><span class="btn sm">${icon('message', 12)}<span>Text</span></span><span class="btn sm" style="color:var(--sky-text);background:var(--sky-soft)">${icon('key', 12)}<span>Pair</span></span><span class="btn sm disabled">${icon('file', 12)}<span>Files</span></span><span class="btn sm disabled">${icon('folder', 12)}<span>Folder</span></span></div>
          </div>
        </div>
        <div class="net-section-head" style="margin-top:16px;padding-left:8px"><span class="section-title">Recent</span></div>
        <div class="list">${recents}</div>
        <div class="note">${icon('shield', 15)}<div>Transfers between paired devices use mutual TLS 1.3 and are verified with the 6-digit pairing code.</div></div>
      </div>
    </section>`;

    const right = `<section class="pane" style="flex:1">
      <div class="pane-pad">
        <div class="micro">Active transfer</div>
        <div style="margin-top:8px"><div class="device-name" style="font-size:14.5px;letter-spacing:-0.02em">Studio laptop</div><div class="sub">Wi-Fi · encrypted with paired device</div></div>
        <div class="transfer-speed num">61.0 <span>MB/s</span></div>
        <div class="bar tall" style="margin-top:11px"><i style="width:63%"></i></div>
        <div class="transfer-progress-line"><span class="num">1.35 GB of 2.14 GB</span><span class="num">13s left</span></div>
        <div class="cur-file">${icon('file', 13)}<span class="mono truncate" style="font-size:10.5px">Studio photos / Frame 015.jpg</span></div>
        <div class="transfer-grid">
          <div><div class="micro">Files</div><div class="v num">142 of 312</div></div>
          <div><div class="micro">Elapsed</div><div class="v num">0:22</div></div>
          <div><div class="micro">Connection</div><div class="v">Wi-Fi</div></div>
          <div><div class="micro">Encryption</div><div class="v">TLS 1.3</div></div>
        </div>
        <div style="margin-top:13px"><span class="btn danger">${icon('stop-circle', 13)}<span>Cancel transfer</span></span></div>
        <div class="device-card">
          <div class="between"><span class="micro">This device</span><span class="status-text green">Visible on LAN</span></div>
          <div class="device-name" style="margin-top:8px">Studio PC</div>
          <div class="pair-code"><div><div class="micro">Pairing code</div><div class="code mono">482 913</div></div><span class="icon-btn bg">${icon('copy', 14)}</span></div>
          <div class="sub" style="margin-top:8px">Enter this code on the other device to pair it with this PC.</div>
        </div>
      </div>
    </section>`;

    return `${titlebar('transfer')}<main class="stage">${left}${right}</main>`;
  }

  /* ─────────────────────────── share ─────────────────────────── */
  function shareScreen() {
    const files = [
      ['file', 'Project brief.pdf', '8.00 MB · PDF document'],
      ['folder', 'Textures.zip', '128 MB · ZIP archive'],
      ['image', 'Lake at dusk.png', '19.0 MB · PNG image'],
      ['file', 'Location notes.pdf', '4.00 MB · PDF document'],
    ]
      .map(([ic, name, meta], i) => `<div class="file-row ${i === 0 ? 'active' : ''}"><span class="tile">${icon(ic, 15)}</span><div class="grow"><div class="file-name truncate">${name}</div><div class="file-meta">${meta}</div></div><span class="btn sm ghost">${icon('delete', 12)}<span>Remove</span></span></div>`)
      .join('');

    const left = `<section class="pane" style="flex:1.62">
      <div class="pane-pad">
        <div class="between" style="align-items:flex-start">
          <div><h1>Share</h1><p class="sub">Share files with any browser on your local network.</p></div>
          <div class="row gap6"><span class="btn ghost">${icon('delete', 13)}<span>Clear all</span></span><span class="btn primary">${icon('plus', 13)}<span>Add files</span></span></div>
        </div>
        <div class="net-section-head" style="margin-top:14px;padding-left:8px"><span class="section-title">Shared files</span><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">4 files · 159 MB</span></div>
        <div class="list">${files}</div>
        <div class="card" style="margin-top:auto;display:flex;align-items:center;gap:11px;padding:13px 14px">
          <span class="tile lg">${icon('drop-files', 16)}</span>
          <div><div class="file-name">Drop files or folders here</div><div class="file-meta" style="margin-top:2px">They appear in the shared list right away.</div></div>
        </div>
        <div class="share-foot" style="margin-top:10px">${icon('shield', 13)}<span>Shared over your local network only. Files stay on this PC until a device opens the link.</span></div>
      </div>
    </section>`;

    const right = `<section class="pane" style="flex:1">
      <div class="pane-pad">
        <div class="between"><span class="micro">Browser sharing</span><span class="status-text green">Server running</span></div>
        <div style="margin-top:6px"><h2>Share via browser</h2><p class="sub">Scan with a phone or open the link on any device.</p></div>
        <div class="qr-card">
          <div class="qr-tile"><img src="qr.png" alt="Share link QR code"></div>
          <div class="url-pill">${icon('link', 13)}<span class="url mono">http://192.0.2.21:8787/s/demo</span><span class="icon-btn sm bg">${icon('copy', 13)}</span></div>
          <div class="qr-actions"><span class="btn">${icon('copy', 12)}<span>Copy link</span></span><span class="btn">${icon('arrow-up-right', 12)}<span>Open</span></span></div>
        </div>
        <div style="margin-top:10px"><span class="btn danger" style="width:100%">${icon('stop-circle', 12)}<span>Stop server</span></span></div>
        <div class="share-setting"><div><div class="t">Allow uploads</div><div class="sub" style="margin-top:2px">Visitors can send files back to this PC.</div></div>${sw(true)}</div>
        <div class="path-pill">${icon('folder-open', 13)}<span class="path mono">D:\\Downloads</span><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">Change</span></div>
        <div class="share-foot" style="margin-top:auto;justify-content:space-between"><span class="row gap5" style="gap:5px">${icon('download', 12)}<span>0 downloads</span></span><span class="row gap5" style="gap:5px">${icon('up', 12)}<span>0 uploads</span></span></div>
      </div>
    </section>`;

    return `${titlebar('share')}<main class="stage">${left}${right}</main>`;
  }

  /* ─────────────────────────── speed test ─────────────────────────── */
  function gaugeSvg() {
    const cx = 210;
    const cy = 140;
    const r = 136;
    const start = 135;
    const sweep = 270;
    const rad = (deg) => (deg * Math.PI) / 180;
    const pt = (deg, radius) => [cx + radius * Math.cos(rad(deg)), cy + radius * Math.sin(rad(deg))];
    const arc = (from, to) => {
      const [x1, y1] = pt(from, r);
      const [x2, y2] = pt(to, r);
      const large = to - from > 180 ? 1 : 0;
      return `M${x1.toFixed(2)},${y1.toFixed(2)} A${r},${r} 0 ${large} 1 ${x2.toFixed(2)},${y2.toFixed(2)}`;
    };
    const fraction = 0.70;
    const end = start + fraction * sweep;
    const ticks = [
      [0, '0'], [0.07, '5'], [0.14, '10'], [0.24, '25'], [0.35, '50'], [0.46, '100'], [0.62, '250'], [0.79, '500'], [1, '1000'],
    ];
    const labels = ticks
      .map(([f, label]) => {
        const [x, y] = pt(start + f * sweep, 101);
        return `<text x="${x.toFixed(1)}" y="${(y + 3).toFixed(1)}" text-anchor="middle" font-family="DM Sans, sans-serif" font-size="10.5" font-weight="500" fill="var(--muted)">${label}</text>`;
      })
      .join('');
    const tickMarks = Array.from({ length: 37 }, (_, i) => {
      const f = i / 36;
      const major = Math.abs(f - Math.round(f * 9) / 9) < 0.005;
      const [x1, y1] = pt(start + f * sweep, r + 9);
      const [x2, y2] = pt(start + f * sweep, r + (major ? 15 : 12));
      return `<line x1="${x1.toFixed(1)}" y1="${y1.toFixed(1)}" x2="${x2.toFixed(1)}" y2="${y2.toFixed(1)}" stroke="var(--${major ? 'faint' : 'line'})" stroke-width="${major ? 1.2 : 1}"/>`;
    }).join('');
    const [mx, my] = pt(end, r);
    return `<svg viewBox="0 0 420 250" width="396" height="236" style="display:block;margin-top:2px">
      ${tickMarks}
      <path d="${arc(start, start + sweep)}" fill="none" stroke="var(--track)" stroke-width="9" stroke-linecap="round"/>
      <path d="${arc(start, end)}" fill="none" stroke="var(--sky)" stroke-width="9" stroke-linecap="round"/>
      <circle cx="${mx.toFixed(1)}" cy="${my.toFixed(1)}" r="7" fill="var(--sky)" opacity="0.28"/>
      <circle cx="${mx.toFixed(1)}" cy="${my.toFixed(1)}" r="4" fill="var(--sky)"/>
      ${labels}
      <text x="${cx}" y="153" text-anchor="middle" font-family="DM Sans, sans-serif" font-size="58" font-weight="600" letter-spacing="-2.5" fill="var(--text)">286</text>
      <text x="${cx}" y="176" text-anchor="middle" font-family="DM Sans, sans-serif" font-size="11.5" font-weight="500" fill="var(--muted)">Mbps</text>
      <text x="${cx}" y="195" text-anchor="middle" font-family="DM Sans, sans-serif" font-size="11.5" font-weight="500" fill="var(--sky-text)">Download</text>
    </svg>`;
  }

  function sparkSvg(color, data) {
    const w = 160;
    const h = 28;
    const max = Math.max(...data);
    const min = Math.min(...data);
    const pts = data.map((v, i) => [((i / (data.length - 1)) * w).toFixed(1), (h - 4 - ((v - min) / (max - min || 1)) * (h - 10)).toFixed(1)]);
    const line = pts.map((p, i) => `${i ? 'L' : 'M'}${p[0]},${p[1]}`).join(' ');
    return `<svg class="spark" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none"><path d="${line}" fill="none" stroke="${color}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" vector-effect="non-scaling-stroke"/></svg>`;
  }

  function speedtestScreen() {
    const history = [
      ['networks', 'Auto · Cloudflare Edge', 'Just now', '286', '67.3', '12', true],
      ['wifi', 'Wi-Fi · Cloudflare Edge', 'Yesterday, 20:58', '196', '64.8', '18', false],
      ['ethernet', 'Ethernet · Cloudflare Edge', 'Yesterday, 20:41', '312', '71.2', '11', false],
      ['wifi', 'Wi-Fi · Cloudflare Edge', 'Dec 23, 19:06', '188', '61.4', '21', false],
    ]
      .map(([ic, name, time, down, up, ping, active]) => `<div class="hist-row ${active ? 'active' : ''}"><div class="row gap8" style="min-width:0"><span class="tile" style="width:24px;height:24px;border-radius:7px">${icon(ic, 12)}</span><div style="min-width:0"><div class="hist-name truncate">${name}</div><div class="hist-sub">${time}</div></div></div><div class="hist-val num">${down}</div><div class="hist-val num">${up}</div><div class="hist-val num">${ping}</div></div>`)
      .join('');

    const left = `<section class="pane" style="flex:1.48">
      <div class="pane-pad">
        <div><h1>Speed Test</h1><p class="sub">Measure download, upload, ping, and jitter for each adapter.</p></div>
        <div class="st-controls">
          <div class="seg"><span class="seg-item active">${icon('networks', 12)}Auto</span><span class="seg-item">${icon('ethernet', 12)}Ethernet</span><span class="seg-item">${icon('wifi', 12)}Wi-Fi</span></div>
          ${selectPill('Cloudflare Edge', 'pulse')}
        </div>
        <div class="st-gauge-wrap">
          ${gaugeSvg()}
          <span class="btn primary" style="margin-top:6px">${icon('refresh', 13)}<span>Run test again</span></span>
        </div>
      </div>
    </section>`;

    const right = `<section class="pane" style="flex:1">
      <div class="pane-pad">
        <div><div class="micro">Latest result</div><h2 style="margin-top:3px">Auto · Cloudflare Edge</h2><p class="sub">Finished just now · 14 seconds</p></div>
        <div class="st-metrics">
          <div class="st-metric"><div class="micro">Download</div><div class="v num">286 <small>Mbps</small></div>${sparkSvg('var(--sky)', [180, 195, 215, 205, 236, 252, 245, 270, 262, 281, 276, 286])}</div>
          <div class="st-metric"><div class="micro">Upload</div><div class="v num">67.3 <small>Mbps</small></div>${sparkSvg('var(--soft-blue)', [41, 46, 44, 51, 55, 53, 59, 57, 62, 60, 65, 67.3])}</div>
          <div class="st-metric"><div class="micro">Ping</div><div class="v num">12 <small>ms</small></div>${sparkSvg('var(--faint)', [15, 12, 13, 11, 14, 12, 13, 12, 11, 13, 12, 12])}</div>
          <div class="st-metric"><div class="micro">Jitter</div><div class="v num">2 <small>ms</small></div>${sparkSvg('var(--faint)', [2, 3, 2, 2, 4, 2, 3, 2, 2, 3, 2, 2])}</div>
        </div>
        <div class="between" style="margin-top:14px;padding:0 4px"><span class="section-title">History</span><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">4 tests</span></div>
        <div class="hist-head"><span class="micro">Test</span><span class="micro">Down</span><span class="micro">Up</span><span class="micro">Ping</span></div>
        <div class="list">${history}</div>
        <div class="note" style="margin-top:auto">${icon('info', 14)}<div>Only the selected adapter is tested. Results are saved locally and stay on this PC.</div></div>
      </div>
    </section>`;

    return `${titlebar('speedtest')}<main class="stage">${left}${right}</main>`;
  }

  /* ─────────────────────────── library ─────────────────────────── */
  function libraryScreen() {
    const cats = [
      ['All', 'library', 8, true],
      ['Video', 'clapperboard', 1],
      ['Audio', 'music', 1],
      ['Documents', 'file', 3],
      ['Archives', 'archive', 2],
      ['Other', 'cpu', 1],
    ]
      .map(([label, ic, count, active]) => `<div class="nav-item ${active ? 'active' : ''}">${icon(ic, 14)}<span class="label">${label}</span><span class="count">${count}</span></div>`)
      .join('');

    const group = (title, rows) => {
      const html = rows
        .map((r) => `<div class="lib-row ${r.active ? 'active' : ''}"><span class="tile">${icon(r.ic, 14)}</span><div class="grow"><div class="lib-name">${r.name}</div><div class="lib-meta">${r.meta}</div></div><div class="lib-actions"><span class="lib-status">${icon('check-circle', 12)}Completed</span><span class="icon-btn sm">${icon('folder-open', 13)}</span><span class="icon-btn sm">${icon('delete', 13)}</span></div></div>`)
        .join('');
      return `<div class="lib-group"><div class="lib-group-head micro">${title}</div>${html}</div>`;
    };

    const today = [
      { ic: 'clapperboard', name: 'Alpine timelapse.mp4', meta: 'Video · HTTP download · 2.62 GB · 10:42', active: true },
      { ic: 'file', name: 'Project brief.pdf', meta: 'Document · HTTP download · 8.00 MB · 10:31' },
      { ic: 'image', name: 'Lake at dusk.png', meta: 'Document · HTTP download · 19.0 MB · 10:18' },
      { ic: 'archive', name: 'Textures.zip', meta: 'Archive · HTTP download · 128 MB · 09:15' },
    ];
    const yesterday = [
      { ic: 'music', name: 'Field recordings.wav', meta: 'Audio · yt-dlp · 381 MB · 21:04' },
      { ic: 'archive', name: 'Studio photos.zip', meta: 'Archive · HTTP download · 1.43 GB · 18:47' },
      { ic: 'file', name: 'Presentation.pdf', meta: 'Document · LAN transfer · 18 MB · 14:22' },
    ];
    const earlier = [{ ic: 'download', name: 'debian-amd64.iso', meta: 'Other · HTTP download · 3.82 GB · Dec 22' }];

    return `${titlebar('library')}<main class="stage">
      <section class="pane" style="flex:1">
        <div class="split-pane">
          <aside class="left-nav">
            <div class="micro">Library</div>
            ${cats}
            <div class="left-foot">
              <div class="num">8 items · 8.42 GB</div>
              <div style="margin-top:9px"><span class="btn sm ghost danger-ghost" style="color:var(--red)">${icon('delete', 12)}<span>Clear history</span></span></div>
            </div>
          </aside>
          <div class="right-pane">
            <div class="right-inner">
              <div class="lib-head">
                <div><h1>Library</h1><p class="sub">Completed downloads and transfers, kept on this PC.</p></div>
                <div class="input" style="width:190px">${icon('search', 13)}<span class="placeholder">Search library</span></div>
              </div>
              ${group('Today', today)}
              ${group('Yesterday', yesterday)}
              ${group('Earlier', earlier)}
            </div>
          </div>
        </div>
      </section>
    </main>`;
  }

  /* ─────────────────────────── settings ─────────────────────────── */
  function settingsScreen() {
    const items = [
      ['General', 'settings', true],
      ['Downloads', 'download'],
      ['Torrents', 'magnet'],
      ['Transfers', 'transfer'],
      ['Advanced', 'cpu'],
    ]
      .map(([label, ic, active]) => `<div class="nav-item ${active ? 'active' : ''}">${icon(ic, 14)}<span class="label">${label}</span></div>`)
      .join('');

    const rows = [
      ['Theme', 'Follow Windows or keep Siphon dark.', selectPill('Dark', 'settings')],
      ['Start with Windows', 'Launch Siphon when you sign in.', sw(true)],
      ['Minimize to tray', 'Keep active downloads running when the window is closed.', sw(true)],
      ['Confirm before quitting', 'Ask when active downloads would be interrupted.', sw(false)],
      ['Default download folder', 'New downloads are saved here.', `<span class="path-pill" style="margin-top:0;width:158px;height:30px"><span class="path mono">D:\\Downloads</span></span><span class="btn">${icon('folder-open', 12)}<span>Browse</span></span>`],
      ['Simultaneous downloads', 'How many files Siphon fetches at once.', `<span class="stepper"><span class="icon-btn sm">${icon('minus', 11)}</span><span class="val num">8</span><span class="icon-btn sm">${icon('plus', 11)}</span></span>`],
      ['Speed unit', 'Used for limits and live throughput.', selectPill('MB/s')],
    ]
      .map(([label, desc, control]) => `<div class="set-row"><div><div class="set-label">${label}</div><div class="set-desc">${desc}</div></div><div class="set-control">${control}</div></div>`)
      .join('');

    return `${titlebar('settings')}<main class="stage">
      <section class="pane" style="flex:1">
        <div class="split-pane">
          <aside class="left-nav">
            <div class="micro">Settings</div>
            ${items}
            <div class="left-foot"><div>Siphon Desktop 2.0.0</div><div style="margin-top:3px;color:var(--faint)">Rust + GPUI · MIT</div></div>
          </aside>
          <div class="right-pane">
            <div class="right-inner">
              <div><h1>General</h1><p class="sub">Startup, appearance, and where Siphon saves new downloads.</p></div>
              <div class="settings-card">${rows}</div>
              <div class="share-foot" style="margin-top:12px;padding:0 4px">${icon('info', 13)}<span>Changes are saved automatically. Some network settings apply to your next download.</span></div>
            </div>
          </div>
        </div>
      </section>
    </main>`;
  }

  /* ─────────────────────────── components ─────────────────────────── */
  function componentsScreen() {
    const ghost = `<div class="ghost-ui">
      <div class="row gap8" style="margin-bottom:12px"><span class="tile lg"></span><div><h1>Downloads</h1><p class="sub">Paste a link, open a torrent, or pick up where you left off.</p></div></div>
      <div class="composer" style="height:36px;margin-bottom:12px"></div>
      <div class="dl-row active" style="width:100%"><div class="dl-file"><span class="tile"></span><div><div class="dl-name">Alpine timelapse.mp4</div><div class="dl-meta">videos.example.com · HTTP</div></div></div><div class="pcol"><div class="pbarline"><div class="bar"><i style="width:66%"></i></div></div></div><div class="dl-speed">16.4 MB/s</div><div class="dl-eta">56s</div></div>
      <div class="dl-row"><div class="dl-file"><span class="tile"></span><div><div class="dl-name">Studio photos.zip</div><div class="dl-meta">cdn.example.net · HTTP</div></div></div><div class="pcol"><div class="pbarline"><div class="bar"><i style="width:35%"></i></div></div></div><div class="dl-speed">10.0 MB/s</div><div class="dl-eta">1m 35s</div></div>
      <div class="dl-row"><div class="dl-file"><span class="tile"></span><div><div class="dl-name">Field recordings.wav</div><div class="dl-meta">media.example.fm · yt-dlp</div></div></div><div class="pcol"><div class="pbarline"><div class="bar amber"><i style="width:47%"></i></div></div></div><div class="dl-speed">Paused</div><div class="dl-eta">—</div></div>
      <div class="dl-row"><div class="dl-file"><span class="tile"></span><div><div class="dl-name">Textures.zip</div><div class="dl-meta">files.example.com · HTTP</div></div></div><div class="pcol"><div class="pbarline"><div class="bar green"><i style="width:100%"></i></div></div></div><div class="dl-speed">Completed</div><div class="dl-eta">—</div></div>
    </div>`;

    const hist = [
      ['clapperboard', 'Alpine timelapse.mp4', 'Downloaded · 2.62 GB · Today, 10:42'],
      ['file', 'Project brief.pdf', 'Downloaded · 8.00 MB · Today, 10:31'],
      ['image', 'Lake at dusk.png', 'Downloaded · 19.0 MB · Today, 10:18'],
    ]
      .map(([ic, name, meta], i) => `<div class="modal-row ${i === 0 ? 'active' : ''}"><span class="tile">${icon(ic, 13)}</span><div class="grow"><div class="dl-name">${name}</div><div class="dl-meta">${meta}</div></div><span class="icon-btn sm">${icon('folder-open', 13)}</span></div>`)
      .join('');

    const modal = `<div class="modal">
      <div class="modal-head">
        <div><h2 style="font-size:14.5px">History</h2><p class="sub">Completed downloads and transfers</p></div>
        <span class="modal-close">${icon('close', 12)}</span>
      </div>
      <div class="input modal-search">${icon('search', 13)}<span class="placeholder">Search history</span></div>
      <div class="modal-list">${hist}</div>
      <div class="modal-foot"><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">3 items</span><div class="row gap6"><span class="btn sm ghost" style="color:var(--red)">${icon('delete', 12)}<span>Clear history</span></span><span class="btn sm primary">Done</span></div></div>
    </div>`;

    const overlayPane = `<section class="pane overlay-pane" style="flex:0.92">
      ${ghost}<div class="scrim"></div>
      <div style="position:absolute;inset:0;display:flex;align-items:center;justify-content:center;padding:20px">${modal}</div>
    </section>`;

    const swatches = [
      ['Window', '#080808'], ['Pane', '#151515'], ['Raised', '#1A1A1A'], ['Active', '#242424'],
      ['Sky', '#53B7FF'], ['Ink', '#0A121A'], ['Text', '#EDEDED'], ['Muted', '#A3A3A3'],
    ]
      .map(([nm, hex]) => `<div class="swatch"><span class="box" style="background:${hex}"></span><div><div class="nm">${nm}</div><div class="hex mono">${hex}</div></div></div>`)
      .join('');

    const controlsPane = `<section class="pane" style="flex:1.08">
      <div class="pane-pad" style="padding:16px 18px">
        <div class="between"><div><div class="micro">Foundations</div><h2 style="margin-top:2px">Controls & tokens</h2></div><span class="micro" style="text-transform:none;letter-spacing:0;font-weight:400">DM Sans · 7px radius</span></div>
        <div class="specimen-section" style="margin-top:11px"><div class="micro">Buttons</div><div class="specimen-row"><span class="btn primary">${icon('download', 12)}<span>Download</span></span><span class="btn">${icon('pause', 12)}<span>Pause</span></span><span class="btn ghost">${icon('copy', 12)}<span>Copy link</span></span><span class="btn danger">${icon('stop-circle', 12)}<span>Stop server</span></span><span class="btn disabled">${icon('folder', 12)}<span>Folder</span></span></div></div>
        <div class="specimen-section"><div class="micro">Icon buttons · 34px, 7px radius</div><div class="specimen-row"><span class="icon-btn bg">${icon('pause', 14)}</span><span class="icon-btn bg">${icon('folder-open', 14)}</span><span class="icon-btn bg">${icon('copy', 14)}</span><span class="icon-btn bg danger">${icon('delete', 14)}</span><span class="icon-btn bg" style="color:var(--text)">${icon('close', 12)}</span></div></div>
        <div class="specimen-section"><div class="micro">Toggles · pill track, circular thumb</div><div class="specimen-row" style="gap:14px"><span class="row gap6">${sw(true)}<span class="dim" style="font-size:11px">On</span></span><span class="row gap6">${sw(false)}<span class="dim" style="font-size:11px">Off</span></span></div></div>
        <div class="specimen-section"><div class="micro">Segmented control</div><div class="specimen-row"><div class="seg"><span class="seg-item active">All <span class="count">7</span></span><span class="seg-item">Active <span class="count">3</span></span><span class="seg-item">Paused <span class="count">1</span></span><span class="seg-item">Completed <span class="count">3</span></span></div></div></div>
        <div class="specimen-section"><div class="micro">Inputs · focus ring</div><div class="specimen-row" style="gap:8px"><div class="input" style="flex:1;min-width:150px">${icon('search', 13)}<span class="placeholder">Search downloads</span><kbd>Ctrl F</kbd></div><div class="input focus" style="flex:1;min-width:150px">${icon('link', 13)}<span class="placeholder">Paste a link…</span></div></div></div>
        <div class="specimen-section"><div class="micro">Palette</div><div class="swatches">${swatches}</div></div>
        <div class="specimen-section"><div class="micro">Shape, edge & type</div><div class="specimen-row" style="gap:12px;font-size:10.5px;color:var(--muted)"><span>Panes 16px</span><span>Cards 12px</span><span>Controls 7px</span><span>1px hairline borders</span></div></div>
      </div>
    </section>`;

    return `${titlebar('downloads')}<main class="stage">${overlayPane}${controlsPane}</main>`;
  }

  const screens = {
    downloads: () => frame(downloadsScreen()),
    'downloads-light': () => frame(downloadsScreen(), 'light'),
    networks: () => frame(networksScreen()),
    transfer: () => frame(transferScreen()),
    share: () => frame(shareScreen()),
    speedtest: () => frame(speedtestScreen()),
    library: () => frame(libraryScreen()),
    settings: () => frame(settingsScreen()),
    components: () => frame(componentsScreen()),
  };

  const params = new URLSearchParams(location.search);
  const name = document.body.dataset.screen || params.get('s') || 'downloads';
  const render = screens[name] || screens.downloads;
  document.getElementById('root').innerHTML = render();
})();
