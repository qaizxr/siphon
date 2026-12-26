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
                        if !adapter_sockets.contains_key(&local_ip)
                            && let Ok(raw) = UdpSocket::bind((local_ip, 0)).await
                        {
                            let _ = raw.set_broadcast(true);
                            let sock = Arc::new(raw);
                            let reader_sock = sock.clone();
                            let tx = reply_tx.clone();
                            let handle = tokio::spawn(async move {
                                let mut rbuf = [0u8; 8192];
                                while let Ok((n, from)) = reader_sock.recv_from(&mut rbuf).await {
                                    let _ = tx.try_send((rbuf[..n].to_vec(), from));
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

async fn handle_datagram(
    state: &LanState,
    socket: &UdpSocket,
    bytes: &[u8],
    from: SocketAddr,
    port: u16,
    reply_times: Option<&mut HashMap<SocketAddr, Instant>>,
) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return;
    };
    if !remote_discovery(&value) {
        return;
    }
    let kind = str_field(&value, "kind");
    let from_ip = from.ip().to_string();
    let prefs_now = prefs::snapshot();
    let all_adapters = adapters::list().unwrap_or_default();
    if all_adapters.iter().any(|a| a.ip == from_ip) {
        return;
    }
    // Ignore datagrams only when a disabled adapter matches this subnet AND
    // no enabled adapter also serves the same subnet.
    if let Ok(target) = from_ip.parse::<Ipv4Addr>()
        && !prefs_now.disabled_adapters.is_empty()
    {
        let mut any_matching = false;
        let mut any_enabled_matching = false;
        for adapter in &all_adapters {
            if let Ok(local) = adapter.ip.parse::<Ipv4Addr>() {
                let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
                if (u32::from(local) & mask) == (u32::from(target) & mask) {
                    any_matching = true;
                    if !adapters::is_disabled(adapter, &prefs_now.disabled_adapters) {
                        any_enabled_matching = true;
                        break;
                    }
                }
            }
        }
        if any_matching && !any_enabled_matching {
            return;
        }
    }
    let name = sanitize_peer_name(&str_field(&value, "name"), "Windows PC");
    let peer_port = value
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| *p >= 1 && *p <= 65535)
        .unwrap_or(port as u64) as u16;
    let (adapter, adapter_kind) = adapter_for(&from_ip);
    let now = Instant::now();
    let changed = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        match discovered.get_mut(&from_ip) {
            Some(existing) => {
                if existing.name != name
                    || existing.port != peer_port
                    || existing.adapter != adapter
                    || existing.kind != adapter_kind
                {
                    changed = true;
                }
                existing.name = name.clone();
                existing.port = peer_port;
                existing.adapter = adapter;
                existing.kind = adapter_kind;
                existing.last_seen = prefs::now_secs();
                existing.seen_at = now;
            }
            None => {
                if discovered.len() >= MAX_DISCOVERED_PEERS {
                    discovered
                        .retain(|_, peer| now.duration_since(peer.seen_at) < PEER_STALE_AFTER);
                }
                if discovered.len() >= MAX_DISCOVERED_PEERS {
                    return;
                }
                discovered.insert(
                    from_ip.clone(),
                    DiscoveredPeer {
                        name: name.clone(),
                        ip: from_ip.clone(),
                        port: peer_port,
                        adapter,
                        kind: adapter_kind,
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

fn discovery_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(random_nonce)
}

pub(super) fn adapter_for(ip: &str) -> (String, String) {
    let Ok(target) = ip.parse::<Ipv4Addr>() else {
        return (String::new(), "network".to_string());
    };
    let disabled = prefs::snapshot().disabled_adapters;
    let all = adapters::list().unwrap_or_default();
    let mut fallback = None;
    for adapter in all {
        let matches = adapter.ip == ip
            || adapter.ip.parse::<Ipv4Addr>().ok().is_some_and(|local| {
                let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
                (u32::from(local) & mask) == (u32::from(target) & mask)
            });
        if matches {
            if !adapters::is_disabled(&adapter, &disabled) {
                return (adapter.name, adapter.kind);
            }
            if fallback.is_none() {
                fallback = Some((adapter.name, adapter.kind));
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
                    let peer = state
                        .inner
                        .discovered
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&ip)
                        .map(discovered_to_peer);
                    if let Some(peer) = peer {
                        return Ok(peer);
                    }
                    return Err("Device answered without discovery details".to_string());
                }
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

fn discovered_to_peer(peer: &DiscoveredPeer) -> Peer {
    Peer {
        id: peer.ip.clone(),
        name: peer.name.clone(),
        ip: peer.ip.clone(),
        port: peer.port,
        kind: peer.kind.clone(),
        adapter: peer.adapter.clone(),
        trusted: prefs::is_trusted(&peer.ip),
        online: true,
        last_seen: peer.last_seen,
    }
}

pub fn peers_list(state: &LanState) -> Vec<Peer> {
    // Clone the discovered set out of the lock first: mapping to Peer and
    // snapshotting prefs both take other locks.
    let (candidates, trusted) = {
        let mut discovered = state
            .inner
            .discovered
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        discovered.retain(|_, peer| now.duration_since(peer.seen_at) < PEER_STALE_AFTER);
        let candidates: Vec<DiscoveredPeer> = discovered.values().cloned().collect();
        let known: HashSet<String> = candidates.iter().map(|peer| peer.ip.clone()).collect();
        drop(discovered);
        let trusted = prefs::snapshot()
            .trusted
            .into_iter()
            .filter(|peer| !known.contains(&peer.ip))
            .collect::<Vec<_>>();
        (candidates, trusted)
    };
    let mut peers: Vec<Peer> = candidates.iter().map(discovered_to_peer).collect();
    peers.sort_by_key(|a| a.name.to_lowercase());
    let mut offline: Vec<Peer> = trusted
        .into_iter()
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
}
