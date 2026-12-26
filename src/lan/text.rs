use super::{
    LanState, ReceivedSnippet, ct_eq, new_id, parse_ipv4, read_json, resolve_port,
    sanitize_peer_name, str_field, transfer::connect_stream, write_json,
};
use crate::prefs;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
use tokio::{io::BufReader, net::tcp::OwnedWriteHalf};

const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_SNIPPETS: usize = 30;
const TEXT_COOLDOWN: Duration = Duration::from_millis(500);
const MAX_TEXT_RATE_TRACKED: usize = 256;

pub fn snippets_list(state: &LanState) -> Vec<ReceivedSnippet> {
    state
        .inner
        .snippets
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn clear_snippets(state: &LanState) {
    state
        .inner
        .snippets
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    state.emit("snippets-updated");
}

pub async fn send_text(
    state: LanState,
    ip: String,
    port: Option<u16>,
    text: String,
    local_ip: Option<String>,
) -> Result<(), String> {
    let ip = ip.trim().to_string();
    parse_ipv4(&ip, "Enter a valid IPv4 address")?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Enter text to send".to_string());
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err("Text is too long (limit is 64 KB)".to_string());
    }
    let port = resolve_port(&state, &ip, port);
    let stream = tokio::time::timeout(
        Duration::from_secs(10),
        connect_stream(&ip, port, local_ip.as_deref()),
    )
    .await
    .map_err(|_| "Connection timed out".to_string())??;
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let prefs_now = prefs::snapshot();
    let token = prefs_now
        .trusted
        .iter()
        .find(|peer| peer.ip == ip)
        .map(|peer| peer.outgoing_token.as_str())
        .unwrap_or("");
    let payload = serde_json::json!({
        "type": "text",
        "from": prefs_now.device_name,
        "text": text,
        "token": token,
    });
    write_json(&mut write_half, &payload).await?;
    let reply = tokio::time::timeout(Duration::from_secs(15), read_json(&mut reader))
        .await
        .map_err(|_| "Timed out waiting for response".to_string())??;
    if reply.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(());
    }
    let err = str_field(&reply, "error");
    Err(if err.is_empty() {
        "Peer rejected text message".to_string()
    } else {
        err
    })
}

pub(super) async fn handle_text_incoming(
    state: &LanState,
    mut write_half: OwnedWriteHalf,
    addr: SocketAddr,
    first: serde_json::Value,
) -> Result<(), String> {
    let ip = addr.ip().to_string();
    let token = str_field(&first, "token");
    let trusted = !token.is_empty()
        && prefs::snapshot().trusted.iter().any(|peer| {
            peer.ip == ip && !peer.incoming_token.is_empty() && ct_eq(&peer.incoming_token, &token)
        });
    if !trusted {
        let _ = write_json(
            &mut write_half,
            &serde_json::json!({ "ok": false, "error": "Pair with this device first" }),
        )
        .await;
        return Err("Untrusted peer".to_string());
    }
    let allowed = {
        let mut rates = state
            .inner
            .text_rate
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if rates
            .get(&ip)
            .is_some_and(|last| now.duration_since(*last) < TEXT_COOLDOWN)
        {
            false
        } else {
            if rates.len() >= MAX_TEXT_RATE_TRACKED {
                rates.retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));
            }
            if rates.len() < MAX_TEXT_RATE_TRACKED || rates.contains_key(&ip) {
                rates.insert(ip.clone(), now);
                true
            } else {
                false
            }
        }
    };
    if !allowed {
        let _ = write_json(
            &mut write_half,
            &serde_json::json!({ "ok": false, "error": "Sending too fast" }),
        )
        .await;
        return Err("Text rate limit exceeded".to_string());
    }
    let text = str_field(&first, "text");
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        let _ = write_json(
            &mut write_half,
            &serde_json::json!({ "ok": false, "error": "Invalid text message" }),
        )
        .await;
        return Err("Invalid text message".to_string());
    }
    let known_name = state.peer_name(&ip);
    let from_name = if known_name != ip {
        sanitize_peer_name(&known_name, &ip)
    } else {
        sanitize_peer_name(&str_field(&first, "from"), &ip)
    };
    let snippet = ReceivedSnippet {
        id: new_id("txt"),
        from_name,
        ip,
        text,
        received_at: prefs::now_secs(),
    };
    {
        let mut snippets = state
            .inner
            .snippets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        snippets.insert(0, snippet);
        snippets.truncate(MAX_SNIPPETS);
    }
    write_json(&mut write_half, &serde_json::json!({ "ok": true })).await?;
    state.emit("snippets-updated");
    Ok(())
}
