//! Process-wide change notifications.
//!
//! Backend modules emit named events whenever state changes; the UI
//! subscribes and refreshes. Payloads are JSON values so any frontend can
//! consume them.

use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

pub type Event = (&'static str, Value);

const CHANNEL_CAPACITY: usize = 256;

fn bus() -> &'static broadcast::Sender<Event> {
    static BUS: OnceLock<broadcast::Sender<Event>> = OnceLock::new();
    BUS.get_or_init(|| broadcast::channel(CHANNEL_CAPACITY).0)
}

/// Emits an event to every current subscriber, dropping it if none.
pub fn emit<T: Serialize>(name: &'static str, payload: T) {
    let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
    let _ = bus().send((name, payload));
}

/// Subscribes to all events emitted after this call.
pub fn subscribe() -> broadcast::Receiver<Event> {
    bus().subscribe()
}
