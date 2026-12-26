use super::{
    IO_TIMEOUT, LanState, MAX_ITEMS, MAX_PENDING_OFFERS, OFFER_TIMEOUT, OfferAnswer, OfferFile,
    PendingOffer, PendingOfferEntry, TransferItem, ct_eq, new_id, parse_ipv4, read_json,
    resolve_port, sanitize_peer_name, str_field, tls, wait_disconnect, write_json,
};
use crate::{downloads, prefs};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    sync::{mpsc, watch},
};
use walkdir::WalkDir;

#[derive(Clone)]
struct SendItem {
    name: String,
    size: u64,
    is_dir: bool,
    source: PathBuf,
}

fn rel_to_wire(rel: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in rel.components() {
        if let Component::Normal(part) = component {
            let clean = downloads::clean_component(&part.to_string_lossy());
            if clean.is_empty() || clean == "." || clean == ".." {
                return Err("Invalid file name in selection".to_string());
            }
            parts.push(clean);
        }
    }
    if parts.is_empty() {
        return Err("Invalid file name in selection".to_string());
    }
    Ok(parts.join("/"))
}

fn sanitize_rel(name: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in name.split(['/', '\\']) {
        let part = part.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("Unsafe file path in transfer".to_string());
        }
        let clean = downloads::clean_component(part);
        if clean.is_empty() || clean == "." || clean == ".." {
            return Err("Invalid file name in transfer".to_string());
        }
        parts.push(clean);
    }
    if parts.is_empty() {
        return Err("Empty file name in transfer".to_string());
    }
    Ok(parts.join("/"))
}

fn build_manifest(paths: Vec<String>) -> Result<(Vec<SendItem>, u64), String> {
    if paths.is_empty() {
        return Err("Choose files or folders to send".to_string());
    }
    let mut items: Vec<SendItem> = Vec::new();
    let mut total = 0u64;
    for raw in paths {
        let root = PathBuf::from(&raw);
        let meta = fs::symlink_metadata(&root)
            .map_err(|e| format!("Cannot read {}: {e}", root.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            let name = sanitize_rel(&name)?;
            let size = meta.len();
            total = total
                .checked_add(size)
                .ok_or("Transfer size is too large")?;
            items.push(SendItem {
                name,
                size,
                is_dir: false,
                source: root,
            });
        } else if meta.is_dir() {
            let parent = root.parent().filter(|p| !p.as_os_str().is_empty());
            for entry in WalkDir::new(&root)
                .follow_links(false)
                .into_iter()
                .filter_entry(|e| !e.file_type().is_symlink())
            {
                let entry = entry.map_err(|e| format!("Could not walk folder: {e}"))?;
                let file_type = entry.file_type();
                if file_type.is_symlink() {
                    continue;
                }
                let strip_base = parent.unwrap_or(root.as_path());
                let rel = entry
                    .path()
                    .strip_prefix(strip_base)
                    .map_err(|_| "Could not compute relative path".to_string())?;
                if parent.is_none() && rel.as_os_str().is_empty() {
                    continue;
                }
                let name = rel_to_wire(rel)?;
                let source = entry.path().to_path_buf();
                if file_type.is_dir() {
                    items.push(SendItem {
                        name,
                        size: 0,
                        is_dir: true,
                        source,
                    });
                } else if file_type.is_file() {
                    let size = entry
                        .metadata()
                        .map_err(|e| format!("Cannot read {}: {e}", source.display()))?
                        .len();
                    total = total
                        .checked_add(size)
                        .ok_or("Transfer size is too large")?;
                    items.push(SendItem {
                        name,
                        size,
                        is_dir: false,
                        source,
                    });
                } else {
                    continue;
                }
                if items.len() > MAX_ITEMS {
                    return Err("Selection has too many items (limit is 200,000)".to_string());
                }
            }
        }
    }
    if items.len() > MAX_ITEMS {
        return Err("Selection has too many items (limit is 200,000)".into());
    }
    if items.is_empty() {
        return Err("Nothing to send was found in the selection".to_string());
    }
    Ok((items, total))
}

pub async fn send(
    state: LanState,
    ip: String,
    port: Option<u16>,
    paths: Vec<String>,
    local_ip: Option<String>,
) -> Result<String, String> {
    let ip = ip.trim().to_string();
    parse_ipv4(&ip, "Enter a valid IPv4 address")?;
    let port = resolve_port(&state, &ip, port);
    let (items, total) = crate::async_rt::spawn_blocking(move || build_manifest(paths))
        .await
        .map_err(|e| format!("Could not prepare selection: {e}"))??;
    let file_count = items.iter().filter(|i| !i.is_dir).count();
    let label = items
        .first()
        .map(|i| i.name.split('/').next().unwrap_or("Transfer").to_string())
        .unwrap_or_else(|| "Transfer".to_string());
    let peer_name = state.peer_name(&ip);
    let id = new_id("send");
    let (cancel_tx, cancel_rx) = watch::channel(false);
    state
        .inner
        .cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.clone(), cancel_tx);
    state.insert_transfer(TransferItem {
        id: id.clone(),
        direction: "send".to_string(),
        peer_ip: ip.clone(),
        peer_name: peer_name.clone(),
        status: "connecting".to_string(),
        total_bytes: total,
        transferred_bytes: 0,
        speed_bps: 0,
        file_count,
        current_file: String::new(),
        destination: String::new(),
        error: None,
        started_at: prefs::now_secs(),
        finished_at: None,
    });
    let state2 = state.clone();
    let id2 = id.clone();
    crate::async_rt::spawn(async move {
        let started = Instant::now();
        let result = send_task(
            &state2,
            &id2,
            &ip,
            port,
            &items,
            total,
            local_ip.as_deref(),
            cancel_rx,
        )
        .await;
        state2
            .inner
            .cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id2);
        match &result {
            Ok(()) => {
                state2.update_transfer(&id2, |t| {
                    t.status = "completed".to_string();
                    t.transferred_bytes = total;
                    t.speed_bps = 0;
                    t.current_file.clear();
                    t.finished_at = Some(prefs::now_secs());
                });
                state2.add_history(prefs::HistoryRecord {
                    id: format!("lan-{id2}"),
                    kind: "lan-send".into(),
                    title: label.clone(),
                    detail: format!("Sent to {peer_name}"),
                    bytes: total,
                    status: "completed".into(),
                    destination: None,
                    duration_secs: started.elapsed().as_secs_f64(),
                    when: prefs::now_secs(),
                });
            }
            Err(err) => {
                let status = if err == "declined" {
                    "declined"
                } else if err == "cancelled" {
                    "cancelled"
                } else {
                    "failed"
                };
                state2.update_transfer(&id2, |t| {
                    t.status = status.to_string();
                    t.speed_bps = 0;
                    t.error = Some(match status {
                        "declined" => "The other device declined the transfer".to_string(),
                        "cancelled" => "Transfer cancelled".to_string(),
                        _ => err.clone(),
                    });
                    t.finished_at = Some(prefs::now_secs());
                });
                state2.add_history(prefs::HistoryRecord {
                    id: format!("lan-{id2}"),
                    kind: "lan-send".into(),
                    title: label.clone(),
                    detail: format!("To {peer_name}: {err}"),
                    bytes: total,
                    status: (if status == "cancelled" {
                        "cancelled"
                    } else {
                        "failed"
                    })
                    .to_string(),
                    destination: None,
                    duration_secs: started.elapsed().as_secs_f64(),
                    when: prefs::now_secs(),
                });
            }
        }
        state2.emit("transfers-updated");
        state2.emit("history-updated");
    });
    Ok(id)
}

async fn wait_cancel(rx: watch::Receiver<bool>) {
    downloads::wait_until(rx, |cancelled| *cancelled).await
}

pub(super) async fn connect_stream(
    ip: &str,
    port: u16,
    local_ip: Option<&str>,
) -> Result<TcpStream, String> {
    let target = parse_ipv4(ip, "Enter a valid IPv4 address")?;
    if let Some(local) = local_ip.filter(|value| !value.trim().is_empty()) {
        let local_addr: Ipv4Addr = local
            .parse()
            .map_err(|_| "Invalid local adapter address".to_string())?;
        let socket = tokio::net::TcpSocket::new_v4()
            .map_err(|e| format!("Could not open a network socket: {e}"))?;
        socket
            .bind(SocketAddr::from((local_addr, 0)))
            .map_err(|e| format!("Could not use adapter {local}: {e}"))?;
        socket
            .connect(SocketAddr::from((target, port)))
            .await
            .map_err(|e| format!("Could not reach {ip}:{port}: {e}"))
    } else {
        TcpStream::connect(SocketAddr::from((target, port)))
            .await
            .map_err(|e| format!("Could not reach {ip}:{port}: {e}"))
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_task(
    state: &LanState,
    id: &str,
    ip: &str,
    port: u16,
    items: &[SendItem],
    total: u64,
    local_ip: Option<&str>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    if *cancel_rx.borrow() {
        return Err("cancelled".to_string());
    }
    let prefs_now = state.local_prefs();
    let trusted_peer = prefs_now.trusted.iter().find(|p| p.ip == ip);
    let expected_fp = match trusted_peer {
        Some(peer) if !peer.cert_fingerprint.trim().is_empty() => {
            Some(peer.cert_fingerprint.as_str())
        }
        Some(_) => return Err(tls::LEGACY_PAIR_MESSAGE.to_string()),
        None => None,
    };
    let identity = state.identity()?;
    let stream = tokio::select! {
        _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
        r = tokio::time::timeout(Duration::from_secs(10), connect_stream(ip, port, local_ip)) => match r {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("Connection timed out".to_string()),
        }
    };
    let _ = stream.set_nodelay(true);
    let (tls_stream, _) = tokio::select! {
        _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
        r = tls::connect_tls(&identity, stream, expected_fp) => r?,
    };
    let (read_half, mut writer) = tokio::io::split(tls_stream);
    let mut reader = BufReader::new(read_half);

    let offer_items: Vec<serde_json::Value> = items
        .iter()
        .map(|item| {
            serde_json::json!({
                "name": item.name,
                "size": item.size,
                "dir": item.is_dir,
            })
        })
        .collect();
    write_json(
        &mut writer,
        &serde_json::json!({
            "type": "offer",
            "transferId": id,
            "fromName": prefs_now.device_name,
            "token": trusted_peer.map(|p| &p.outgoing_token),
            "items": offer_items,
            "totalBytes": total,
        }),
    )
    .await?;
    state.update_transfer(id, |t| {
        t.status = "waiting".to_string();
    });
    let decision = tokio::select! {
        _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
        r = tokio::time::timeout(OFFER_TIMEOUT, read_json(&mut reader)) => match r {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("The other device did not answer the offer".to_string()),
        }
    };
    let accepted = str_field(&decision, "type") == "offer-decision"
        && decision.get("accept").and_then(|v| v.as_bool()) == Some(true);
    if !accepted {
        let reason = str_field(&decision, "error");
        if !reason.is_empty() {
            return Err(reason);
        }
        return Err("declined".to_string());
    }
    state.update_transfer(id, |t| {
        t.status = "active".to_string();
    });

    let mut transferred = 0u64;
    let mut meter = downloads::SpeedMeter::new(0);
    let mut buf = vec![0u8; 1024 * 1024];
    for item in items {
        if *cancel_rx.borrow() {
            return Err("cancelled".to_string());
        }
        if item.is_dir {
            continue;
        }
        state.update_transfer(id, |t| {
            t.current_file = item.name.clone();
        });
        let file = tokio::fs::File::open(&item.source)
            .await
            .map_err(|e| format!("Could not read {}: {e}", item.name))?;
        let mut file = file.take(item.size);
        while file.limit() > 0 {
            if *cancel_rx.borrow() {
                return Err("cancelled".to_string());
            }
            let read = tokio::select! {
                _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
                r = file.read(&mut buf) => r.map_err(|e| format!("Read failed for {}: {e}", item.name))?,
            };
            if read == 0 {
                return Err(format!("{} was shortened during transfer", item.name));
            }
            tokio::select! {
                _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
                r = tokio::time::timeout(IO_TIMEOUT, writer.write_all(&buf[..read])) => {
                    r.map_err(|_| "Receiver stopped responding")?.map_err(|e| format!("Connection lost: {e}"))?;
                }
            }
            transferred += read as u64;
            if let Some(speed) = meter.update(transferred, 0.2) {
                state.update_transfer(id, |t| {
                    t.transferred_bytes = transferred;
                    t.speed_bps = speed;
                });
            }
        }
    }
    tokio::select! {
        _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
        r = tokio::time::timeout(IO_TIMEOUT, writer.flush()) => {
            r.map_err(|_| "Receiver stopped responding")?.map_err(|e| e.to_string())?;
        }
    }
    if decision.get("receipt").and_then(|v| v.as_bool()) == Some(true) {
        let receipt = tokio::select! {
            _ = wait_cancel(cancel_rx.clone()) => return Err("cancelled".to_string()),
            r = tokio::time::timeout(OFFER_TIMEOUT, read_json(&mut reader)) =>
                r.map_err(|_| "Timed out waiting for the receiver")??,
        };
        if str_field(&receipt, "type") != "saved" {
            return Err("The receiver could not save the transfer".to_string());
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), writer.shutdown()).await;
    Ok(())
}

pub(super) async fn handle_offer_incoming<R, W>(
    state: &LanState,
    mut reader: BufReader<R>,
    mut writer: W,
    addr: SocketAddr,
    mut first: serde_json::Value,
    peer_info: tls::TlsPeerInfo,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let ip = addr.ip().to_string();
    let prefs_now = state.local_prefs();
    let trusted_peer = prefs_now.trusted.iter().find(|peer| peer.ip == ip);
    let peer_authenticated = if let Some(peer) = trusted_peer {
        if peer.cert_fingerprint.trim().is_empty() {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({
                    "type": "offer-decision",
                    "accept": false,
                    "error": tls::LEGACY_PAIR_MESSAGE,
                }),
            )
            .await;
            return Err("Paired peer has no pinned certificate".to_string());
        }
        if !tls::fingerprints_match(&peer.cert_fingerprint, &peer_info.cert_fingerprint) {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({
                    "type": "offer-decision",
                    "accept": false,
                    "error": tls::PIN_MISMATCH_MESSAGE,
                }),
            )
            .await;
            return Err("Peer certificate mismatch".to_string());
        }
        true
    } else {
        false
    };
    let from_name = sanitize_peer_name(&str_field(&first, "fromName"), "Windows PC");
    // Offer decisions are local to this connection, even if peers reuse an ID.
    let offer_id = new_id("offer");
    let mut files: Vec<OfferFile> = Vec::new();
    if let Some(array) = first.get_mut("items").and_then(|v| v.as_array_mut()) {
        if array.len() > MAX_ITEMS {
            return Err("Transfer contains too many items".into());
        }
        files.reserve(array.len());
        for value in array.drain(..) {
            let file = serde_json::from_value::<OfferFile>(value)
                .map_err(|_| "Invalid file in transfer offer")?;
            let name = sanitize_rel(&file.name)?;
            files.push(OfferFile { name, ..file });
        }
    }
    if files.is_empty() {
        return Err("The offer contained no files".to_string());
    }
    let file_count = files.iter().filter(|f| !f.dir).count();
    let total = files
        .iter()
        .filter(|f| !f.dir)
        .try_fold(0u64, |sum, file| sum.checked_add(file.size))
        .ok_or("Transfer size is too large")?;
    let token = str_field(&first, "token");
    let auto_accept = peer_authenticated
        && prefs_now.auto_accept
        && !token.is_empty()
        && trusted_peer.is_some_and(|peer| {
            !peer.incoming_token.is_empty() && ct_eq(&peer.incoming_token, &token)
        });

    let answer = if auto_accept {
        OfferAnswer::Accept {
            dest: prefs_now.download_dir.clone(),
            policy: prefs_now.conflict_policy,
        }
    } else {
        let (tx, mut rx) = mpsc::channel::<OfferAnswer>(1);
        let info = PendingOffer {
            id: offer_id.clone(),
            from_name: from_name.clone(),
            ip: ip.clone(),
            files: files.clone(),
            file_count,
            total_bytes: total,
        };
        let full = {
            let mut offers = state.inner.offers.lock().unwrap_or_else(|e| e.into_inner());
            if offers.len() >= MAX_PENDING_OFFERS {
                true
            } else {
                offers.insert(
                    offer_id.clone(),
                    PendingOfferEntry {
                        info,
                        decide_tx: tx,
                    },
                );
                false
            }
        };
        if full {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({"type": "offer-decision", "accept": false}),
            )
            .await;
            return Err("Too many pending transfer offers".to_string());
        }
        state.emit("offers-updated");
        let answer = tokio::select! {
            _ = wait_disconnect(&mut reader) => {
                state.inner.offers.lock().unwrap_or_else(|e| e.into_inner()).remove(&offer_id);
                state.emit("offers-updated");
                return Ok(());
            }
            r = tokio::time::timeout(OFFER_TIMEOUT, rx.recv()) => r
                .ok()
                .flatten()
                .unwrap_or(OfferAnswer::Decline),
        };
        state
            .inner
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&offer_id);
        state.emit("offers-updated");
        answer
    };

    match answer {
        OfferAnswer::Decline => {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({"type": "offer-decision", "accept": false}),
            )
            .await;
            Ok(())
        }
        OfferAnswer::Accept { dest, policy } => {
            write_json(
                &mut writer,
                &serde_json::json!({"type": "offer-decision", "accept": true, "receipt": true}),
            )
            .await?;
            run_receive(
                state, ip, from_name, files, total, dest, policy, reader, writer,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_receive<R, W>(
    state: &LanState,
    ip: String,
    from_name: String,
    files: Vec<OfferFile>,
    total: u64,
    dest: String,
    policy: prefs::ConflictPolicy,
    reader: BufReader<R>,
    mut writer: W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let transfer_id = new_id("recv");
    let file_count = files.iter().filter(|f| !f.dir).count();
    let label = files
        .first()
        .map(|f| f.name.split('/').next().unwrap_or("Transfer").to_string())
        .unwrap_or_else(|| "Transfer".to_string());
    if let Err(err) = tokio::fs::create_dir_all(&dest).await {
        let message = format!("Cannot create destination folder: {err}");
        let now = prefs::now_secs();
        state.insert_transfer(TransferItem {
            id: transfer_id.clone(),
            direction: "receive".to_string(),
            peer_ip: ip.clone(),
            peer_name: from_name.clone(),
            status: "failed".to_string(),
            total_bytes: total,
            transferred_bytes: 0,
            speed_bps: 0,
            file_count,
            current_file: label.clone(),
            destination: dest.clone(),
            error: Some(message.clone()),
            started_at: now,
            finished_at: Some(now),
        });
        state.add_history(prefs::HistoryRecord {
            id: transfer_id,
            kind: "lan-receive".to_string(),
            title: label,
            detail: format!("From {from_name} ({message})"),
            bytes: 0,
            status: "failed".to_string(),
            destination: None,
            duration_secs: 0.0,
            when: now,
        });
        state.emit("history-updated");
        let _ = write_json(&mut writer, &serde_json::json!({"type": "failed"})).await;
        return Err(message);
    }
    let (cancel_tx, cancel_rx) = watch::channel(false);
    state
        .inner
        .cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(transfer_id.clone(), cancel_tx);
    let started = Instant::now();
    state.insert_transfer(TransferItem {
        id: transfer_id.clone(),
        direction: "receive".to_string(),
        peer_ip: ip.clone(),
        peer_name: from_name.clone(),
        status: "active".to_string(),
        total_bytes: total,
        transferred_bytes: 0,
        speed_bps: 0,
        file_count,
        current_file: String::new(),
        destination: dest.clone(),
        error: None,
        started_at: prefs::now_secs(),
        finished_at: None,
    });
    let result = receive_loop(
        state,
        &transfer_id,
        &files,
        &dest,
        policy,
        total,
        reader,
        cancel_rx,
    )
    .await;
    let status = if result.is_ok() { "saved" } else { "failed" };
    let _ = write_json(&mut writer, &serde_json::json!({"type": status})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), writer.shutdown()).await;
    state
        .inner
        .cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&transfer_id);
    match &result {
        Ok(()) => {
            state.update_transfer(&transfer_id, |t| {
                t.status = "completed".to_string();
                t.transferred_bytes = total;
                t.speed_bps = 0;
                t.current_file.clear();
                t.finished_at = Some(prefs::now_secs());
            });
            state.add_history(prefs::HistoryRecord {
                id: format!("lan-{transfer_id}"),
                kind: "lan-receive".into(),
                title: label,
                detail: format!("Received from {from_name}"),
                bytes: total,
                status: "completed".into(),
                destination: Some(dest),
                duration_secs: started.elapsed().as_secs_f64(),
                when: prefs::now_secs(),
            });
        }
        Err(err) => {
            let cancelled = err == "cancelled";
            state.update_transfer(&transfer_id, |t| {
                t.status = if cancelled { "cancelled" } else { "failed" }.to_string();
                t.speed_bps = 0;
                t.error = Some(if cancelled {
                    "Transfer cancelled".to_string()
                } else {
                    err.clone()
                });
                t.finished_at = Some(prefs::now_secs());
            });
            state.add_history(prefs::HistoryRecord {
                id: format!("lan-{transfer_id}"),
                kind: "lan-receive".into(),
                title: label,
                detail: format!("From {from_name}: {err}"),
                bytes: total,
                status: (if cancelled { "cancelled" } else { "failed" }).to_string(),
                destination: Some(dest),
                duration_secs: started.elapsed().as_secs_f64(),
                when: prefs::now_secs(),
            });
        }
    }
    state.emit("transfers-updated");
    state.emit("history-updated");
    result
}

mod receive;
use receive::receive_loop;
#[cfg(test)]
use receive::{PartialReceive, prepare_destination};
pub fn offers_list(state: &LanState) -> Vec<PendingOffer> {
    let mut offers: Vec<PendingOffer> = state
        .inner
        .offers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .map(|entry| entry.info.clone())
        .collect();
    offers.sort_by(|a, b| a.id.cmp(&b.id));
    offers
}

pub async fn accept_offer(
    state: &LanState,
    id: &str,
    dest: Option<String>,
    policy: Option<prefs::ConflictPolicy>,
) -> Result<(), String> {
    let sender = {
        let offers = state.inner.offers.lock().unwrap_or_else(|e| e.into_inner());
        let entry = offers.get(id).ok_or("This offer is no longer available")?;
        if entry.decide_tx.is_closed() {
            return Err("This offer is no longer available".to_string());
        }
        entry.decide_tx.clone()
    };
    let prefs_now = state.local_prefs();
    let dest = dest
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| prefs_now.download_dir.clone());
    let policy = policy.unwrap_or(prefs_now.conflict_policy);
    let created_dir = !Path::new(&dest).exists();
    tokio::fs::create_dir_all(&dest)
        .await
        .map_err(|e| format!("Cannot create destination folder: {e}"))?;
    if sender
        .send(OfferAnswer::Accept {
            dest: dest.clone(),
            policy,
        })
        .await
        .is_err()
    {
        if created_dir {
            let _ = tokio::fs::remove_dir(&dest).await;
        }
        return Err("This offer is no longer available".to_string());
    }
    state.emit("offers-updated");
    Ok(())
}

pub fn decline_offer(state: &LanState, id: &str) -> Result<(), String> {
    let sender = {
        let offers = state.inner.offers.lock().unwrap_or_else(|e| e.into_inner());
        let entry = offers.get(id).ok_or("This offer is no longer available")?;
        entry.decide_tx.clone()
    };
    sender
        .try_send(OfferAnswer::Decline)
        .map_err(|_| "This offer is no longer available".to_string())?;
    state.emit("offers-updated");
    Ok(())
}

pub fn transfers_list(state: &LanState) -> Vec<TransferItem> {
    let mut items: Vec<TransferItem> = state
        .inner
        .transfers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.started_at));
    items
}

pub fn cancel_transfer(state: &LanState, id: &str) {
    let sender = {
        let cancel = state.inner.cancel.lock().unwrap_or_else(|e| e.into_inner());
        cancel.get(id).cloned()
    };
    if let Some(tx) = sender {
        let _ = tx.send(true);
    }
    state.emit("transfers-updated");
}

pub fn clear_finished_transfers(state: &LanState) {
    {
        let mut transfers = state
            .inner
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        transfers.retain(|_, t| t.finished_at.is_none());
    }
    state.emit("transfers-updated");
}

// ---------------------------------------------------------------------------
// Control frames
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sanitize_rel_escapes_windows_reserved_and_trailing_spaces() {
        assert_eq!(sanitize_rel("folder/CON.txt").unwrap(), "folder/_CON.txt");
        assert_eq!(sanitize_rel("aux . /file .").unwrap(), "_aux/file");
        assert!(sanitize_rel("../escape").is_err());
    }

    #[tokio::test]
    async fn destination_checks_every_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = prepare_destination(root, Path::new("folder/child/file"), false)
            .await
            .unwrap();
        assert!(path.parent().unwrap().is_dir());
        assert!(!path.exists());
        fs::write(&path, b"original").unwrap();
        assert!(
            prepare_destination(root, Path::new("folder/child/file/sub"), true)
                .await
                .is_err()
        );
        assert!(
            prepare_destination(root, Path::new("../file"), false)
                .await
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"original");
    }

    #[tokio::test]
    async fn dropped_partial_receive_removes_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut partial = PartialReceive::new(dir.path()).unwrap();
        partial
            .file_mut()
            .unwrap()
            .write_all(b"partial data")
            .await
            .unwrap();
        let path = partial.path.as_ref().unwrap().to_path_buf();
        assert!(path.exists());
        drop(partial);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn finished_partial_receive_publishes_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut partial = PartialReceive::new(dir.path()).unwrap();
        partial
            .file_mut()
            .unwrap()
            .write_all(b"final data")
            .await
            .unwrap();
        let target = dir.path().join("final.bin");
        partial
            .finish(&target, prefs::ConflictPolicy::KeepBoth, "final.bin")
            .await
            .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"final data");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
