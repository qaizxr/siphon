use super::{
    LanState, MAX_PENDING_PAIRS, PAIR_PROTOCOL_V2, PAIR_TIMEOUT, PairPrompt, PendingPairEntry,
    new_id, pairing_code, parse_ipv4, random_nonce, read_json, resolve_port, sanitize_peer_name,
    str_field, wait_disconnect, write_json,
};
use crate::events;
use crate::prefs;
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::BufReader,
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{mpsc, watch},
};
pub fn pairs_list(state: &LanState) -> Vec<PairPrompt> {
    let mut list: Vec<PairPrompt> = state
        .inner
        .pairs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .map(|entry| entry.info.clone())
        .collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    list
}

fn set_pair_stage(state: &LanState, id: &str, stage: &str) {
    {
        let mut pairs = state.inner.pairs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = pairs.get_mut(id) {
            entry.info.stage = stage.to_string();
        }
    }
    state.emit("pairing-updated");
}

fn finish_pair(state: &LanState, id: &str) {
    state
        .inner
        .pairs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    state.emit("pairing-updated");
}

pub async fn start_pair(
    state: &LanState,
    ip: &str,
    port: Option<u16>,
) -> Result<PairPrompt, String> {
    let ip = ip.trim().to_string();
    parse_ipv4(&ip, "Enter a valid IPv4 address")?;
    let port = resolve_port(state, &ip, port);
    let stream = tokio::time::timeout(
        Duration::from_secs(8),
        TcpStream::connect((ip.as_str(), port)),
    )
    .await
    .map_err(|_| "Connection timed out".to_string())?
    .map_err(|e| format!("Could not reach {ip}:{port}: {e}"))?;
    let _ = stream.set_nodelay(true);
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let nonce = random_nonce();
    let prefs_now = prefs::snapshot();
    write_json(
        &mut writer,
        &serde_json::json!({
            "type": "pair",
            "name": prefs_now.device_name,
            "nonce": nonce,
            "port": prefs_now.port,
            "protocol": PAIR_PROTOCOL_V2,
        }),
    )
    .await?;
    let challenge = tokio::time::timeout(Duration::from_secs(10), read_json(&mut reader))
        .await
        .map_err(|_| "The other device did not respond".to_string())??;
    if str_field(&challenge, "type") != "pair-challenge" {
        return Err("Unexpected response from the other device".to_string());
    }
    let peer_nonce = str_field(&challenge, "nonce");
    if peer_nonce.is_empty() {
        return Err("The other device did not send a pairing challenge".to_string());
    }
    let peer_name = sanitize_peer_name(&str_field(&challenge, "name"), "Windows PC");
    let use_v2 = challenge.get("protocol").and_then(|v| v.as_u64()) == Some(PAIR_PROTOCOL_V2);
    let code = pairing_code(&nonce, &peer_nonce, use_v2);
    let id = new_id("pair");
    let (decide_tx, mut decide_rx) = mpsc::channel::<bool>(1);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let prompt = PairPrompt {
        id: id.clone(),
        role: "outgoing".to_string(),
        ip: ip.clone(),
        name: peer_name.clone(),
        port,
        code,
        stage: "awaiting-peer".to_string(),
    };
    {
        let mut pairs = state.inner.pairs.lock().unwrap_or_else(|e| e.into_inner());
        if pairs.len() >= MAX_PENDING_PAIRS {
            return Err("Too many pending pairing requests".to_string());
        }
        pairs.insert(
            id.clone(),
            PendingPairEntry {
                info: prompt.clone(),
                decide_tx,
                cancel_tx,
            },
        );
    }
    state.emit("pairing-updated");
    let state2 = state.clone();
    let id2 = id.clone();
    let ip2 = ip.clone();
    let peer_name2 = peer_name.clone();
    crate::async_rt::spawn(async move {
        let result: Result<(), String> = async {
            let decision = tokio::select! {
                _ = cancel_rx.changed() => return Err("Pairing cancelled".to_string()),
                r = tokio::time::timeout(PAIR_TIMEOUT, read_json(&mut reader)) => match r {
                    Ok(Ok(v)) => v,
                    Ok(Err(e)) => return Err(e),
                    Err(_) => return Err("Pairing timed out".to_string()),
                }
            };
            let accepted = str_field(&decision, "type") == "pair-decision"
                && decision.get("accept").and_then(|v| v.as_bool()) == Some(true);
            if !accepted {
                return Err("Pairing was declined on the other device".to_string());
            }
            set_pair_stage(&state2, &id2, "awaiting-you");
            let confirmed = tokio::select! {
                _ = cancel_rx.changed() => return Err("Pairing cancelled".to_string()),
                // The responder sends `pair-final` (ok: false) or closes the
                // socket if it cancels or times out; `read_json` wakes on both.
                _ = read_json(&mut reader) => return Err("The other device ended pairing".into()),
                r = tokio::time::timeout(PAIR_TIMEOUT, decide_rx.recv()) => match r {
                    Ok(Some(v)) => v,
                    _ => return Err("Pairing timed out".to_string()),
                }
            };
            if !confirmed {
                let _ = write_json(
                    &mut writer,
                    &serde_json::json!({"type": "pair-confirm", "accept": false}),
                )
                .await;
                return Err("Pairing was declined".to_string());
            }
            let token = random_nonce();
            write_json(
                &mut writer,
                &serde_json::json!({"type": "pair-confirm", "accept": true, "token": token}),
            )
            .await?;
            let final_message = tokio::select! {
                biased;
                _ = cancel_rx.changed() => return Err("Pairing cancelled".into()),
                result = tokio::time::timeout(Duration::from_secs(10), read_json(&mut reader)) =>
                    result.map_err(|_| "Pairing timed out")??,
            };
            if str_field(&final_message, "type") != "pair-final"
                || final_message.get("ok").and_then(|v| v.as_bool()) != Some(true)
            {
                return Err("The other device rejected pairing".to_string());
            }
            let peer_token = str_field(&final_message, "token");
            if peer_token.trim().is_empty() {
                return Err("The other device did not send a valid pairing token".to_string());
            }
            prefs::trust_peer(&ip2, port, &peer_name2, &token, &peer_token)?;
            events::emit(
                "pair-result",
                serde_json::json!({"ok": true, "name": peer_name2, "ip": ip2}),
            );
            state2.emit("peers-updated");
            Ok(())
        }
        .await;
        finish_pair(&state2, &id2);
        if let Err(err) = result {
            events::emit(
                "pair-result",
                serde_json::json!({
                    "ok": false,
                    "name": peer_name2,
                    "ip": ip2,
                    "message": err,
                }),
            );
            events::emit("peers-updated", ());
        }
    });
    Ok(prompt)
}

pub async fn decide_pair(state: &LanState, id: &str, accept: bool) -> Result<(), String> {
    let sender = {
        let pairs = state.inner.pairs.lock().unwrap_or_else(|e| e.into_inner());
        let entry = pairs.get(id).ok_or("This pairing request has expired")?;
        if entry.info.stage != "awaiting-you" {
            return Err("Waiting for the other device".to_string());
        }
        entry.decide_tx.clone()
    };
    sender
        .send(accept)
        .await
        .map_err(|_| "This pairing request has expired".to_string())?;
    if accept {
        set_pair_stage(state, id, "awaiting-peer");
    }
    Ok(())
}

pub fn cancel_pair(state: &LanState, id: &str) {
    let cancel = {
        let pairs = state.inner.pairs.lock().unwrap_or_else(|e| e.into_inner());
        pairs.get(id).map(|entry| entry.cancel_tx.clone())
    };
    if let Some(tx) = cancel {
        let _ = tx.send(true);
    }
    finish_pair(state, id);
}

pub(super) async fn handle_pair_incoming(
    state: &LanState,
    mut reader: BufReader<OwnedReadHalf>,
    mut writer: OwnedWriteHalf,
    addr: SocketAddr,
    first: serde_json::Value,
) -> Result<(), String> {
    let ip = addr.ip().to_string();
    let peer_name = sanitize_peer_name(&str_field(&first, "name"), "Windows PC");
    let prefs_now = prefs::snapshot();
    let peer_port = first
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| *p >= 1 && *p <= 65535)
        .unwrap_or(prefs_now.port as u64) as u16;
    let peer_nonce = str_field(&first, "nonce");
    if peer_nonce.is_empty() {
        return Err("Missing pairing nonce".to_string());
    }
    let nonce = random_nonce();
    let use_v2 = first.get("protocol").and_then(|v| v.as_u64()) == Some(PAIR_PROTOCOL_V2);
    let code = pairing_code(&nonce, &peer_nonce, use_v2);
    let mut challenge = serde_json::json!({
        "type": "pair-challenge",
        "nonce": nonce,
        "name": prefs_now.device_name,
    });
    if use_v2 {
        challenge["protocol"] = serde_json::json!(PAIR_PROTOCOL_V2);
    }
    write_json(&mut writer, &challenge).await?;

    let id = new_id("pair");
    let (decide_tx, mut decide_rx) = mpsc::channel::<bool>(1);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let prompt = PairPrompt {
        id: id.clone(),
        role: "incoming".to_string(),
        ip: ip.clone(),
        name: peer_name.clone(),
        port: peer_port,
        code,
        stage: "awaiting-you".to_string(),
    };
    let full = {
        let mut pairs = state.inner.pairs.lock().unwrap_or_else(|e| e.into_inner());
        if pairs.len() >= MAX_PENDING_PAIRS {
            true
        } else {
            pairs.insert(
                id.clone(),
                PendingPairEntry {
                    info: prompt,
                    decide_tx,
                    cancel_tx,
                },
            );
            false
        }
    };
    if full {
        let _ = write_json(
            &mut writer,
            &serde_json::json!({"type": "pair-decision", "accept": false}),
        )
        .await;
        return Err("Too many pending pairing requests".to_string());
    }
    state.emit("pairing-updated");

    let decision = tokio::select! {
        _ = wait_disconnect(&mut reader) => {
            finish_pair(state, &id);
            return Ok(());
        }
        _ = cancel_rx.changed() => None,
        r = tokio::time::timeout(PAIR_TIMEOUT, decide_rx.recv()) => match r {
            Ok(Some(v)) => Some(v),
            _ => None,
        }
    };
    let Some(accept) = decision else {
        let _ = write_json(
            &mut writer,
            &serde_json::json!({"type": "pair-decision", "accept": false}),
        )
        .await;
        finish_pair(state, &id);
        return Ok(());
    };
    if !accept {
        let _ = write_json(
            &mut writer,
            &serde_json::json!({"type": "pair-decision", "accept": false}),
        )
        .await;
        events::emit(
            "pair-result",
            serde_json::json!({"ok": false, "name": peer_name, "ip": ip, "message": "Pairing declined"}),
        );
        finish_pair(state, &id);
        return Ok(());
    }

    if let Err(err) = write_json(
        &mut writer,
        &serde_json::json!({"type": "pair-decision", "accept": true}),
    )
    .await
    {
        finish_pair(state, &id);
        events::emit(
            "pair-result",
            serde_json::json!({"ok": false, "name": peer_name, "ip": ip, "message": err}),
        );
        return Err(err);
    }
    let confirm = tokio::select! {
        _ = cancel_rx.changed() => None,
        r = tokio::time::timeout(PAIR_TIMEOUT, read_json(&mut reader)) => match r {
            Ok(Ok(v)) => Some(v),
            _ => None,
        }
    };
    let confirmed = confirm
        .as_ref()
        .map(|v| {
            str_field(v, "type") == "pair-confirm"
                && v.get("accept").and_then(|a| a.as_bool()) == Some(true)
        })
        .unwrap_or(false);
    if confirmed {
        let token = random_nonce();
        let outgoing = confirm
            .as_ref()
            .map(|v| str_field(v, "token"))
            .unwrap_or_default();
        if outgoing.trim().is_empty() {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({"type": "pair-final", "ok": false}),
            )
            .await;
            events::emit(
                "pair-result",
                serde_json::json!({
                    "ok": false,
                    "name": peer_name,
                    "ip": ip,
                    "message": "The other device did not send a valid pairing token"
                }),
            );
            finish_pair(state, &id);
            return Err("Missing peer pairing token".to_string());
        }
        if let Err(err) = prefs::trust_peer(&ip, peer_port, &peer_name, &token, &outgoing) {
            let _ = write_json(
                &mut writer,
                &serde_json::json!({"type": "pair-final", "ok": false}),
            )
            .await;
            events::emit(
                "pair-result",
                serde_json::json!({"ok": false, "name": peer_name, "ip": ip, "message": err}),
            );
            finish_pair(state, &id);
            return Err(err);
        }
        if let Err(err) = write_json(
            &mut writer,
            &serde_json::json!({"type": "pair-final", "ok": true, "token": token}),
        )
        .await
        {
            let message = match prefs::remove_trusted(&ip) {
                Ok(_) => "Confirmation failed, so pairing was rolled back. Try again.".to_string(),
                Err(rollback_err) => {
                    log::warn!("Failed to roll back partial trust for {ip}: {rollback_err}");
                    "Saved locally, but confirmation failed. Pair again on both devices."
                        .to_string()
                }
            };
            finish_pair(state, &id);
            state.emit("peers-updated");
            events::emit(
                "pair-result",
                serde_json::json!({
                    "ok": false, "name": peer_name, "ip": ip,
                    "message": message
                }),
            );
            return Err(err);
        }
        events::emit(
            "pair-result",
            serde_json::json!({"ok": true, "name": peer_name, "ip": ip}),
        );
    } else {
        let _ = write_json(
            &mut writer,
            &serde_json::json!({"type": "pair-final", "ok": false}),
        )
        .await;
        if confirm.is_some() {
            events::emit(
                "pair-result",
                serde_json::json!({"ok": false, "name": peer_name, "ip": ip, "message": "Pairing declined"}),
            );
        }
    }
    finish_pair(state, &id);
    state.emit("peers-updated");
    Ok(())
}
