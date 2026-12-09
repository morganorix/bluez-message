//! Access to the outside world: BlueZ and OBEX over D-Bus (MAP, PBAP), hands-free calls (HFP, PipeWire
//! telephony), the SQLite history, the daemon socket and the daemon start, the saved device and settings, and desktop notifications.

pub mod bluez;
pub mod daemon_launcher;
pub mod device;
pub mod hfp;
pub mod history;
pub mod history_reads;
pub mod ipc;
pub mod map;
#[cfg(feature = "notify")]
pub mod microphone;
#[cfg(feature = "notify")]
pub mod notify;
pub mod obex;
pub mod pbap;
pub mod settings_store;
pub mod setup;
pub mod telephony;
#[cfg(feature = "notify")]
pub mod window_launcher;
