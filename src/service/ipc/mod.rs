//! Unix socket of the `bluez-messaged` daemon: [`Out`] events go out as JSON lines to each client (GUI),
//! [`Command`] commands come back as JSON lines. On connection, a client first receives a snapshot
//! (links, known SMS, sends, current call) to rebuild its state without notifications.
//!
//! [`Out`]: crate::model::protocol::Out
//! [`Command`]: crate::model::protocol::Command

mod snapshot;
mod server;
mod windows;
mod client;
#[cfg(test)]
mod test_support;

pub use client::{Link, client, forward_open};
pub use server::{Bound, Clients, Hub, Request, bind, lock_file, spawn_server};
pub use snapshot::Snapshot;
pub use windows::{OPEN_ENV, Windows, gui_open};

/// Maximum length of a client line (bytes); beyond it the connection is closed.
pub const MAXIMUM_LINE: usize = 16 * 1024;
