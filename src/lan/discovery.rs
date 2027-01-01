use super::{
    DISCOVERY_INTERVAL, DiscoveredPeer, LanState, MAX_DISCOVERED_PEERS, PEER_STALE_AFTER, Peer,
    random_nonce, sanitize_peer_name, str_field,
};
use crate::{adapters, prefs};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::watch};

const REPLY_COOLDOWN: Duration = Duration::from_secs(1);
const MAX_REPLY_TRACKED: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PeerAccept {
    Ignored,
    Recorded,
}

pub(super) fn prune_stale_peers(state: &LanState) -> bool {
    let pruned = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let before = discovered.len();
        discovered.retain(|_, peer| now.duration_since(peer.seen_at) < PEER_STALE_AFTER);
        discovered.len() != before
    };
    if pruned {
        state.emit("peers-updated");
    }
    pruned
}

fn discovery_packet(kind: &str, name: &str, port: u16) -> serde_json::Value {
    // Emit both "siphon" and legacy "leach" protocol markers so older Siphon
    // installations on the LAN continue to discover this device.
    serde_json::json!({
        "siphon": 1,
        "leach": 1,
        "instance": discovery_id(),
        "kind": kind,
        "name": name,
        "port": port,
    })
}

pub(super) async fn discovery_loop(
    state: LanState,
    port: u16,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut socket = None;
    let mut last_err = None;
    for attempt in 0..10 {
        match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Ok(s) => {
                socket = Some(s);
                break;
            }
            Err(err) => {
                last_err = Some(err);
                if attempt < 9 {
                    tokio::select! {
                        _ = shutdown.changed() => return,
                        _ = tokio::time::sleep(Duration::from_millis(150)) => {}
                    }
                }
            }
        }
    }
    let Some(socket) = socket else {
        if let Some(err) = last_err {
            log::warn!("LAN discovery could not bind UDP {port}: {err}");
        }
        return;
    };
    let _ = socket.set_broadcast(true);
    let mut ticker = tokio::time::interval(DISCOVERY_INTERVAL);
    let mut buf = [0u8; 8192];
    let mut reply_times: HashMap<SocketAddr, Instant> = HashMap::new();
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr)>(64);
    let mut adapter_sockets: HashMap<Ipv4Addr, (Arc<UdpSocket>, tokio::task::JoinHandle<()>)> =
        HashMap::new();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = ticker.tick() => {
                // Periodically prune stale discovered peers and stale reply trackers.
                prune_stale_peers(&state);
                let now = Instant::now();
                reply_times.retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));

                let prefs = prefs::snapshot();
                let message = discovery_packet("announce", &prefs.device_name, port);
                let bytes = serde_json::to_vec(&message).unwrap_or_default();
                let all_adapters = adapters::list().unwrap_or_default();
                let mut active_ips = HashSet::new();
                let mut sent_any = false;
                for adapter in &all_adapters {
                    if adapters::is_disabled(adapter, &prefs.disabled_adapters)
                        || adapter.broadcast.is_empty()
                    {
                        continue;
                    }
                    sent_any = true;
                    // Send via a persistent interface-bound socket so Windows
                    // routes broadcasts out this enabled NIC AND replies sent
                    // back to its source port are received instead of dropped.
                    if let Ok(local_ip) = adapter.ip.parse::<Ipv4Addr>() {
                        active_ips.insert(local_ip);
                        if adapter_sockets
                            .get(&local_ip)
                            .is_some_and(|(_, handle)| handle.is_finished())
                        {
                            adapter_sockets.remove(&local_ip);
                        }
                        if !adapter_sockets.contains_key(&local_ip)
                            && let Ok(raw) = UdpSocket::bind((local_ip, 0)).await
                        {
                            let _ = raw.set_broadcast(true);
                            let sock = Arc::new(raw);
                            let reader_sock = sock.clone();
                            let tx = reply_tx.clone();
                            let handle = tokio::spawn(async move {
                                let mut rbuf = [0u8; 8192];
                                loop {
                                    match reader_sock.recv_from(&mut rbuf).await {
                                        Ok((n, from)) => {
                                            let _ = tx.try_send((rbuf[..n].to_vec(), from));
                                        }
                                        Err(err)
                                            if matches!(
                                                err.kind(),
                                                std::io::ErrorKind::ConnectionReset
                                                    | std::io::ErrorKind::WouldBlock
                                                    | std::io::ErrorKind::Interrupted
                                            ) =>
                                        {
                                            tokio::task::yield_now().await;
                                        }
                                        Err(_) => break,
                                    }
                                }
                            });
                            adapter_sockets.insert(local_ip, (sock, handle));
                        }
                        if let Some((sender, _)) = adapter_sockets.get(&local_ip) {
                            let _ = sender
                                .send_to(&bytes, (adapter.broadcast.as_str(), port))
                                .await;
                        } else {
                            let _ = socket
                                .send_to(&bytes, (adapter.broadcast.as_str(), port))
                                .await;
                        }
                    } else {
                        let _ = socket
                            .send_to(&bytes, (adapter.broadcast.as_str(), port))
                            .await;
                    }
                }
                adapter_sockets.retain(|ip, (_, handle)| {
                    if active_ips.contains(ip) {
                        true
                    } else {
                        handle.abort();
                        false
                    }
                });
                if !sent_any && all_adapters.is_empty() {
                    let _ = socket
                        .send_to(&bytes, (Ipv4Addr::BROADCAST, port))
                        .await;
                }
            }
            received = socket.recv_from(&mut buf) => {
                if let Ok((n, from)) = received {
                    handle_datagram(&state, &socket, &buf[..n], from, port, Some(&mut reply_times)).await;
                }
            }
            Some((data, from)) = reply_rx.recv() => {
                handle_datagram(&state, &socket, &data, from, port, Some(&mut reply_times)).await;
            }
        }
    }
    for (_, (_, handle)) in adapter_sockets {
        handle.abort();
    }
}

pub(super) fn is_local_or_invalid_peer_ip(
    ip: Ipv4Addr,
    all_adapters: &[adapters::Adapter],
) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return true;
    }
    let ip_str = ip.to_string();
    all_adapters.iter().any(|a| a.ip == ip_str)
}

pub(super) fn is_blocked_by_disabled_adapters(
    target: Ipv4Addr,
    all_adapters: &[adapters::Adapter],
    disabled_adapters: &[String],
) -> bool {
    if disabled_adapters.is_empty() {
        return false;
    }
    let mut any_matching = false;
    let mut any_enabled_matching = false;
    for adapter in all_adapters {
        if let Ok(local) = adapter.ip.parse::<Ipv4Addr>() {
            let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
            if (u32::from(local) & mask) == (u32::from(target) & mask) {
                any_matching = true;
                if !adapters::is_disabled(adapter, disabled_adapters) {
                    any_enabled_matching = true;
                    break;
                }
            }
        }
    }
    any_matching && !any_enabled_matching
}

fn peer_priority(ip: &str, kind: &str, trusted_ips: &HashSet<String>) -> (bool, u8) {
    let trusted = trusted_ips.contains(ip);
    let rank = match kind {
        "ethernet" => 4,
        "thunderbolt" => 3,
        "wifi" => 2,
        "mobile" => 1,
        _ => 0,
    };
    (trusted, rank)
}

pub(super) fn record_discovered_peer(
    state: &LanState,
    ip: Ipv4Addr,
    raw_name: &str,
    peer_port: u16,
    instance: Option<&str>,
) -> PeerAccept {
    let prefs_now = prefs::snapshot();
    let all_adapters = adapters::list().unwrap_or_default();
    let trusted_ips: HashSet<String> = prefs_now.trusted.iter().map(|p| p.ip.clone()).collect();
    record_discovered_peer_with_context(
        state,
        ip,
        raw_name,
        peer_port,
        instance,
        discovery_id(),
        &all_adapters,
        &prefs_now.disabled_adapters,
        &trusted_ips,
        Instant::now(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_discovered_peer_with_context(
    state: &LanState,
    ip: Ipv4Addr,
    raw_name: &str,
    peer_port: u16,
    instance: Option<&str>,
    local_instance_id: &str,
    all_adapters: &[adapters::Adapter],
    disabled_adapters: &[String],
    trusted_ips: &HashSet<String>,
    now: Instant,
) -> PeerAccept {
    let instance = instance.map(str::trim).filter(|s| !s.is_empty());
    if instance == Some(local_instance_id) {
        return PeerAccept::Ignored;
    }
    if peer_port == 0 || is_local_or_invalid_peer_ip(ip, all_adapters) {
        return PeerAccept::Ignored;
    }
    if is_blocked_by_disabled_adapters(ip, all_adapters, disabled_adapters) {
        return PeerAccept::Ignored;
    }

    let ip_str = ip.to_string();
    let name = sanitize_peer_name(raw_name, "Windows PC");
    let (adapter, adapter_kind) = adapter_for_with_list(&ip_str, all_adapters, disabled_adapters);
    let new_prio = peer_priority(&ip_str, &adapter_kind, trusted_ips);

    let changed = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut changed = false;

        // Check if another IP already represents the exact same remote instance.
        let duplicate_key = instance.and_then(|inst| {
            discovered
                .iter()
                .find(|(k, p)| k.as_str() != ip_str && p.instance.as_deref() == Some(inst))
                .map(|(k, _)| k.clone())
        });

        if let Some(other_ip) = duplicate_key {
            let (other_stale, other_prio) = discovered
                .get(&other_ip)
                .map(|p| {
                    (
                        now.duration_since(p.seen_at) >= PEER_STALE_AFTER,
                        peer_priority(&p.ip, &p.kind, trusted_ips),
                    )
                })
                .unwrap_or((true, (false, 0)));

            if other_stale || new_prio > other_prio {
                // Promote this higher-priority (or fresher) IP and remove the duplicate.
                discovered.remove(&other_ip);
                changed = true;
            } else {
                // Keep the higher-priority/existing IP to prevent flapping across NICs.
                // Do NOT refresh `seen_at` on the other IP so it fails over cleanly if it
                // goes silent, and drop any stale lower-priority entry for `ip_str`.
                if discovered.remove(&ip_str).is_some() {
                    changed = true;
                }
                if let Some(existing) = discovered.get_mut(&other_ip) {
                    if existing.name != name || existing.port != peer_port {
                        existing.name = name;
                        existing.port = peer_port;
                        changed = true;
                    }
                    existing.last_seen = prefs::now_secs();
                }
                drop(discovered);
                if changed {
                    state.emit("peers-updated");
                }
                return PeerAccept::Recorded;
            }
        }

        match discovered.get_mut(&ip_str) {
            Some(existing) => {
                if existing.name != name
                    || existing.port != peer_port
                    || existing.adapter != adapter
                    || existing.kind != adapter_kind
                {
                    changed = true;
                }
                existing.name = name;
                existing.port = peer_port;
                existing.adapter = adapter;
                existing.kind = adapter_kind;
                if let Some(inst) = instance {
                    existing.instance = Some(inst.to_string());
                }
                existing.last_seen = prefs::now_secs();
                existing.seen_at = now;
            }
            None => {
                if discovered.len() >= MAX_DISCOVERED_PEERS {
                    discovered
                        .retain(|_, peer| now.duration_since(peer.seen_at) < PEER_STALE_AFTER);
                }
                if discovered.len() >= MAX_DISCOVERED_PEERS {
                    return PeerAccept::Ignored;
                }
                discovered.insert(
                    ip_str.clone(),
                    DiscoveredPeer {
                        name,
                        ip: ip_str,
                        port: peer_port,
                        adapter,
                        kind: adapter_kind,
                        instance: instance.map(str::to_string),
                        last_seen: prefs::now_secs(),
                        seen_at: now,
                    },
                );
                changed = true;
            }
        }
        changed
    };

    if changed {
        state.emit("peers-updated");
    }
    PeerAccept::Recorded
}

pub(super) fn remove_discovered_peer(
    state: &LanState,
    instance: Option<&str>,
    ip: Option<Ipv4Addr>,
) -> bool {
    let instance = instance.map(str::trim).filter(|s| !s.is_empty());
    if instance.is_none() && ip.is_none() {
        return false;
    }
    let ip_str = ip.map(|addr| addr.to_string());
    let removed = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let before = discovered.len();
        discovered.retain(|_, peer| match (instance, ip_str.as_deref()) {
            (Some(inst), Some(addr)) => {
                !(peer.ip == addr
                    && (peer.instance.as_deref() == Some(inst) || peer.instance.is_none()))
            }
            (Some(inst), None) => peer.instance.as_deref() != Some(inst),
            (None, Some(addr)) => peer.ip != addr,
            (None, None) => true,
        });
        discovered.len() != before
    };
    if removed {
        state.emit("peers-updated");
    }
    removed
}

async fn handle_datagram(
    state: &LanState,
    socket: &UdpSocket,
    bytes: &[u8],
    from: SocketAddr,
    port: u16,
    reply_times: Option<&mut HashMap<SocketAddr, Instant>>,
) {
    let IpAddr::V4(from_ipv4) = from.ip() else {
        return;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return;
    };
    if !remote_discovery(&value) {
        return;
    }
    let kind = str_field(&value, "kind");
    let instance = value.get("instance").and_then(|v| v.as_str());
    let peer_port = value
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| *p >= 1 && *p <= 65535)
        .unwrap_or(port as u64) as u16;

    if record_discovered_peer(
        state,
        from_ipv4,
        &str_field(&value, "name"),
        peer_port,
        instance,
    ) == PeerAccept::Ignored
    {
        return;
    }

    let now = Instant::now();
    if kind == "announce" {
        if let Some(times) = reply_times {
            let src = from;
            if times
                .get(&src)
                .is_some_and(|last| now.duration_since(*last) < REPLY_COOLDOWN)
            {
                return;
            }
            if times.len() >= MAX_REPLY_TRACKED {
                times.retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));
            }
            if times.len() < MAX_REPLY_TRACKED || times.contains_key(&src) {
                times.insert(src, now);
            } else {
                return;
            }
        }
        let prefs_now = prefs::snapshot();
        let reply = discovery_packet("reply", &prefs_now.device_name, port);
        if let Ok(payload) = serde_json::to_vec(&reply) {
            let _ = socket.send_to(&payload, from).await;
        }
    }
}

fn remote_discovery(value: &serde_json::Value) -> bool {
    let is_siphon = value.get("siphon").and_then(|v| v.as_u64()) == Some(1)
        || value.get("leach").and_then(|v| v.as_u64()) == Some(1);
    is_siphon
        && value.get("instance").and_then(|v| v.as_str()) != Some(discovery_id())
        && matches!(
            value.get("kind").and_then(|v| v.as_str()),
            Some("announce" | "reply")
        )
}

pub(super) fn discovery_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(random_nonce)
}

pub(super) fn adapter_for_with_list(
    ip: &str,
    all: &[adapters::Adapter],
    disabled: &[String],
) -> (String, String) {
    let Ok(target) = ip.parse::<Ipv4Addr>() else {
        return (String::new(), "network".to_string());
    };
    let mut fallback = None;
    for adapter in all {
        let matches = adapter.ip == ip
            || adapter.ip.parse::<Ipv4Addr>().ok().is_some_and(|local| {
                let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
                (u32::from(local) & mask) == (u32::from(target) & mask)
            });
        if matches {
            if !adapters::is_disabled(adapter, disabled) {
                return (adapter.name.clone(), adapter.kind.clone());
            }
            if fallback.is_none() {
                fallback = Some((adapter.name.clone(), adapter.kind.clone()));
            }
        }
    }
    fallback.unwrap_or_else(|| (String::new(), "network".to_string()))
}

pub(super) fn parse_ipv4(ip: &str, error: &str) -> Result<Ipv4Addr, String> {
    ip.parse().map_err(|_| error.to_string())
}

pub(super) fn resolve_port(state: &LanState, ip: &str, port: Option<u16>) -> u16 {
    port.filter(|p| *p >= 1)
        .unwrap_or_else(|| state.peer_port(ip).unwrap_or(prefs::snapshot().port))
}

pub async fn probe(state: &LanState, ip: &str, port: Option<u16>) -> Result<Peer, String> {
    let ip = ip.trim().to_string();
    let parsed = parse_ipv4(&ip, "Enter a valid IPv4 address (for example 192.168.1.20)")?;
    let prefs_now = prefs::snapshot();
    let trusted_ips: HashSet<String> = prefs_now
        .trusted
        .iter()
        .map(|peer| peer.ip.clone())
        .collect();
    let port = port
        .filter(|p| *p >= 1)
        .unwrap_or_else(|| state.peer_port(&ip).unwrap_or(prefs_now.port));
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(|e| format!("Could not open a probe socket: {e}"))?;
    let message = discovery_packet("announce", &prefs_now.device_name, prefs_now.port);
    let payload = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    socket
        .send_to(&payload, (parsed, port))
        .await
        .map_err(|e| format!("Could not send probe: {e}"))?;
    let deadline = Instant::now() + Duration::from_millis(1800);
    let mut retried = false;
    let mut buf = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let wait = if !retried {
            remaining.min(Duration::from_millis(600))
        } else {
            remaining
        };
        match tokio::time::timeout(wait, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                if from.ip() == IpAddr::V4(parsed)
                    && from.port() == port
                    && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
                    && str_field(&value, "kind") == "reply"
                    && remote_discovery(&value)
                {
                    handle_datagram(state, &socket, &buf[..n], from, prefs_now.port, None).await;
                    let peer = {
                        let discovered = state
                            .inner
                            .discovered
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        discovered
                            .get(&ip)
                            .map(|peer| discovered_to_peer(peer, &trusted_ips))
                            .or_else(|| {
                                let instance = value
                                    .get("instance")
                                    .and_then(|v| v.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())?;
                                discovered
                                    .values()
                                    .find(|peer| peer.instance.as_deref() == Some(instance))
                                    .map(|peer| discovered_to_peer(peer, &trusted_ips))
                            })
                    };
                    if let Some(peer) = peer {
                        return Ok(peer);
                    }
                    return Err("Device answered without discovery details".to_string());
                }
            }
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) if !retried => {
                retried = true;
                let _ = socket.send_to(&payload, (parsed, port)).await;
            }
            _ => break,
        }
    }
    Err(format!(
        "No Siphon device answered at {ip}:{port}. Make sure Siphon is open on that PC and both are on the same network."
    ))
}

fn discovered_to_peer(peer: &DiscoveredPeer, trusted_ips: &HashSet<String>) -> Peer {
    Peer {
        id: peer.ip.clone(),
        name: peer.name.clone(),
        ip: peer.ip.clone(),
        port: peer.port,
        kind: peer.kind.clone(),
        adapter: peer.adapter.clone(),
        trusted: trusted_ips.contains(&peer.ip),
        online: true,
        last_seen: peer.last_seen,
    }
}

pub fn peers_list(state: &LanState) -> Vec<Peer> {
    // Clone the discovered set out of the lock first: mapping to Peer and
    // snapshotting prefs both take other locks.
    let (candidates, prefs_now) = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        discovered.retain(|_, peer| now.duration_since(peer.seen_at) < PEER_STALE_AFTER);
        let candidates: Vec<DiscoveredPeer> = discovered.values().cloned().collect();
        drop(discovered);
        let prefs_now = prefs::snapshot();
        (candidates, prefs_now)
    };
    let trusted_ips: HashSet<String> = prefs_now
        .trusted
        .iter()
        .map(|peer| peer.ip.clone())
        .collect();
    let mut peers: Vec<Peer> = candidates
        .iter()
        .map(|peer| discovered_to_peer(peer, &trusted_ips))
        .collect();
    peers.sort_by_key(|a| a.name.to_lowercase());
    let known: HashSet<&str> = candidates.iter().map(|peer| peer.ip.as_str()).collect();
    let mut offline: Vec<Peer> = prefs_now
        .trusted
        .into_iter()
        .filter(|peer| !known.contains(peer.ip.as_str()))
        .map(|trusted| Peer {
            id: trusted.ip.clone(),
            name: trusted.name.clone(),
            ip: trusted.ip,
            port: trusted.port,
            kind: "network".to_string(),
            adapter: String::new(),
            trusted: true,
            online: false,
            last_seen: trusted.paired_at,
        })
        .collect();
    offline.sort_by_key(|a| a.name.to_lowercase());
    peers.append(&mut offline);
    peers
}

// ---------------------------------------------------------------------------
// Pairing
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_adapter(id: &str, name: &str, ip: &str, prefix: u8, kind: &str) -> adapters::Adapter {
        adapters::Adapter {
            id: id.to_string(),
            name: name.to_string(),
            ip: ip.to_string(),
            prefix,
            speed: 1_000_000_000,
            speed_label: "1 Gbps".to_string(),
            kind: kind.to_string(),
            broadcast: String::new(),
        }
    }

    #[test]
    fn discovery_ignores_local_broadcasts_and_accepts_current_and_legacy_peers() {
        use serde_json::json;
        let outgoing = discovery_packet("announce", "Desk", 47321);
        assert_eq!(outgoing.get("siphon").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(outgoing.get("leach").and_then(|v| v.as_u64()), Some(1));
        assert!(!remote_discovery(&outgoing));
        assert!(!remote_discovery(
            &json!({"siphon": 1, "kind": "announce", "instance": discovery_id()})
        ));
        assert!(!remote_discovery(
            &json!({"leach": 1, "kind": "announce", "instance": discovery_id()})
        ));
        assert!(remote_discovery(&json!({"siphon": 1, "kind": "announce"})));
        assert!(remote_discovery(&json!({"leach": 1, "kind": "announce"})));
        assert!(remote_discovery(
            &json!({"siphon": 1, "kind": "reply", "instance": "other"})
        ));
        assert!(remote_discovery(
            &json!({"leach": 1, "kind": "reply", "instance": "other"})
        ));
        assert!(!remote_discovery(&json!({"siphon": 1, "kind": "unknown"})));
        assert!(!remote_discovery(&json!({"leach": 1, "kind": "unknown"})));
        assert!(!remote_discovery(&json!({"kind": "announce"})));
    }

    #[test]
    fn record_merges_udp_and_mdns_on_same_ip_without_duplicates() {
        let state = LanState::default();
        let local_adapters = vec![test_adapter(
            "luid:1",
            "Ethernet",
            "192.168.1.10",
            24,
            "ethernet",
        )];
        let trusted = HashSet::new();
        let now = Instant::now();

        // First discovered via legacy UDP broadcast (no instance ID).
        assert_eq!(
            record_discovered_peer_with_context(
                &state,
                Ipv4Addr::new(192, 168, 1, 42),
                "Workstation",
                47321,
                None,
                "local-self",
                &local_adapters,
                &[],
                &trusted,
                now,
            ),
            PeerAccept::Recorded
        );

        // Next discovered via mDNS on the same IP with an instance ID and updated name/port.
        assert_eq!(
            record_discovered_peer_with_context(
                &state,
                Ipv4Addr::new(192, 168, 1, 42),
                "Workstation Renamed",
                47322,
                Some("remote-abc"),
                "local-self",
                &local_adapters,
                &[],
                &trusted,
                now + Duration::from_secs(1),
            ),
            PeerAccept::Recorded
        );

        let guard = state.inner.discovered.lock().unwrap();
        assert_eq!(guard.len(), 1);
        let peer = guard.get("192.168.1.42").unwrap();
        assert_eq!(peer.name, "Workstation Renamed");
        assert_eq!(peer.port, 47322);
        assert_eq!(peer.instance.as_deref(), Some("remote-abc"));
    }

    #[test]
    fn record_deduplicates_multihomed_instance_and_prefers_ethernet_or_trusted() {
        let state = LanState::default();
        let local_adapters = vec![
            test_adapter("luid:1", "Ethernet", "192.168.1.10", 24, "ethernet"),
            test_adapter("luid:2", "Wi-Fi", "10.0.0.10", 24, "wifi"),
        ];
        let trusted = HashSet::new();
        let t0 = Instant::now();

        // Seen on Wi-Fi first.
        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(10, 0, 0, 42),
            "Laptop",
            47321,
            Some("inst-1"),
            "local-self",
            &local_adapters,
            &[],
            &trusted,
            t0,
        );
        assert_eq!(state.inner.discovered.lock().unwrap().len(), 1);
        assert!(
            state
                .inner
                .discovered
                .lock()
                .unwrap()
                .contains_key("10.0.0.42")
        );

        // Same instance seen on Ethernet -> upgrades to Ethernet without duplicate.
        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(192, 168, 1, 42),
            "Laptop",
            47321,
            Some("inst-1"),
            "local-self",
            &local_adapters,
            &[],
            &trusted,
            t0 + Duration::from_secs(1),
        );
        {
            let guard = state.inner.discovered.lock().unwrap();
            assert_eq!(guard.len(), 1);
            assert!(guard.contains_key("192.168.1.42"));
        }

        // Subsequent Wi-Fi announcement while Ethernet is fresh does not flap back.
        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(10, 0, 0, 42),
            "Laptop v2",
            47325,
            Some("inst-1"),
            "local-self",
            &local_adapters,
            &[],
            &trusted,
            t0 + Duration::from_secs(2),
        );
        {
            let guard = state.inner.discovered.lock().unwrap();
            assert_eq!(guard.len(), 1);
            let peer = guard.get("192.168.1.42").unwrap();
            assert_eq!(peer.name, "Laptop v2");
            assert_eq!(peer.port, 47325);
        }

        // After Ethernet goes stale (> PEER_STALE_AFTER), Wi-Fi seamlessly fails over.
        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(10, 0, 0, 42),
            "Laptop v2",
            47325,
            Some("inst-1"),
            "local-self",
            &local_adapters,
            &[],
            &trusted,
            t0 + PEER_STALE_AFTER + Duration::from_secs(2),
        );
        {
            let guard = state.inner.discovered.lock().unwrap();
            assert_eq!(guard.len(), 1);
            assert!(guard.contains_key("10.0.0.42"));
        }

        // Trusted Wi-Fi IP takes precedence over an untrusted Ethernet IP for the same instance.
        let trusted_wifi = HashSet::from(["10.0.0.42".to_string()]);
        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(192, 168, 1, 42),
            "Laptop v3",
            47325,
            Some("inst-1"),
            "local-self",
            &local_adapters,
            &[],
            &trusted_wifi,
            t0 + PEER_STALE_AFTER + Duration::from_secs(3),
        );
        {
            let guard = state.inner.discovered.lock().unwrap();
            assert_eq!(guard.len(), 1);
            let peer = guard.get("10.0.0.42").unwrap();
            assert_eq!(peer.name, "Laptop v3");
        }
    }

    #[test]
    fn record_filters_self_invalid_and_disabled_adapters() {
        let state = LanState::default();
        let local_adapters = vec![
            test_adapter("luid:1", "Ethernet", "192.168.1.10", 24, "ethernet"),
            test_adapter("luid:2", "Wi-Fi", "10.0.0.10", 24, "wifi"),
        ];
        let disabled = vec!["luid:2".to_string()];
        let trusted = HashSet::new();
        let now = Instant::now();

        // Same instance ID -> ignored.
        assert_eq!(
            record_discovered_peer_with_context(
                &state,
                Ipv4Addr::new(192, 168, 1, 50),
                "Me",
                47321,
                Some("local-self"),
                "local-self",
                &local_adapters,
                &disabled,
                &trusted,
                now,
            ),
            PeerAccept::Ignored
        );
        // Own local adapter IP -> ignored.
        assert_eq!(
            record_discovered_peer_with_context(
                &state,
                Ipv4Addr::new(192, 168, 1, 10),
                "Me",
                47321,
                Some("other"),
                "local-self",
                &local_adapters,
                &disabled,
                &trusted,
                now,
            ),
            PeerAccept::Ignored
        );
        // Loopback / multicast / port 0 -> ignored.
        for (ip, port) in [
            (Ipv4Addr::LOCALHOST, 47321),
            (Ipv4Addr::UNSPECIFIED, 47321),
            (Ipv4Addr::new(224, 0, 0, 251), 47321),
            (Ipv4Addr::new(192, 168, 1, 50), 0),
        ] {
            assert_eq!(
                record_discovered_peer_with_context(
                    &state,
                    ip,
                    "Bad",
                    port,
                    Some("other"),
                    "local-self",
                    &local_adapters,
                    &disabled,
                    &trusted,
                    now,
                ),
                PeerAccept::Ignored
            );
        }
        // Disabled adapter subnet -> ignored.
        assert_eq!(
            record_discovered_peer_with_context(
                &state,
                Ipv4Addr::new(10, 0, 0, 50),
                "Blocked Wifi Peer",
                47321,
                Some("other"),
                "local-self",
                &local_adapters,
                &disabled,
                &trusted,
                now,
            ),
            PeerAccept::Ignored
        );
        assert!(state.inner.discovered.lock().unwrap().is_empty());
    }

    #[test]
    fn remove_discovered_peer_handles_goodbye_matching() {
        let state = LanState::default();
        let local_adapters = vec![test_adapter(
            "luid:1",
            "Ethernet",
            "192.168.1.10",
            24,
            "ethernet",
        )];
        let trusted = HashSet::new();
        let now = Instant::now();

        record_discovered_peer_with_context(
            &state,
            Ipv4Addr::new(192, 168, 1, 42),
            "Peer A",
            47321,
            Some("inst-a"),
            "local-self",
            &local_adapters,
            &[],
            &trusted,
            now,
        );

        // Goodbye for a different NIC IP of the same instance keeps the active IP.
        assert!(!remove_discovered_peer(
            &state,
            Some("inst-a"),
            Some(Ipv4Addr::new(10, 0, 0, 42))
        ));
        assert_eq!(state.inner.discovered.lock().unwrap().len(), 1);

        // Goodbye matching both instance and IP removes the peer immediately.
        assert!(remove_discovered_peer(
            &state,
            Some("inst-a"),
            Some(Ipv4Addr::new(192, 168, 1, 42))
        ));
        assert!(state.inner.discovered.lock().unwrap().is_empty());
    }
}
