//! Siphon's backend logic, independent of any UI shell.
//!
//! The desktop app calls into these modules and subscribes to [`events`]
//! for change notifications.

pub mod adapters;
pub mod async_rt;
pub mod dependencies;
pub mod downloads;
pub mod events;
pub mod format;
pub mod internet_speed;
pub mod lan;
pub mod platform;
pub mod prefs;
pub mod share;
#[cfg(windows)]
pub mod torrent_routes;
pub mod torrents;
pub mod updater;
pub mod ytdlp;
