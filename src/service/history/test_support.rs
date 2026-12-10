use std::path::PathBuf;

use rusqlite::Connection;

use crate::model::address::BluetoothAddress;
use crate::model::sms::Sms;


    use crate::service::history::History;

/// Fictitious addresses.
pub(super) const DEVICE: &str = "00:11:22:33:44:55";

pub(super) const OTHER: &str = "66:77:88:99:AA:BB";

pub(super) fn device() -> BluetoothAddress {
    DEVICE.parse().unwrap()
}

/// Fresh, process-unique directory.
pub(super) fn temporary(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("bluez-message-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    directory
}

pub(super) fn sms(address: &str, timestamp: &str, text: &str) -> Sms {
    Sms { handle: "h".into(), address: address.into(), timestamp: timestamp.into(), text: text.into(), ..Default::default() }
}

/// Preview of `length` bytes as the iPhone lists it, and the full text it belongs to.
#[expect(clippy::string_slice, reason = "tests: a wrong position fails the test")]
pub(super) fn cut(length: usize) -> (String, String) {
    let full = format!("{}{}", "x".repeat(length), " et la suite du message");
    (full[..length].to_owned(), full)
}

pub(super) fn visible(history: &History) -> Vec<(String, String, bool, bool)> {
    history.database.prepare("SELECT ts, text, outgoing, local FROM messages WHERE hidden = 0 ORDER BY ts, id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

pub(super) fn count(connection: &Connection, table: &str) -> i64 {
    connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
}
