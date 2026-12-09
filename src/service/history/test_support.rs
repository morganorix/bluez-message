use std::path::PathBuf;

use rusqlite::Connection;

use crate::model::address::BtAddr;
use crate::model::sms::Sms;


    use crate::service::history::History;

/// Fictitious addresses.
pub(super) const DEV: &str = "00:11:22:33:44:55";

pub(super) const OTHER: &str = "66:77:88:99:AA:BB";

pub(super) fn dev() -> BtAddr {
    DEV.parse().unwrap()
}

/// Fresh, process-unique directory.
pub(super) fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bluez-message-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

pub(super) fn sms(addr: &str, ts: &str, text: &str) -> Sms {
    Sms { handle: "h".into(), address: addr.into(), timestamp: ts.into(), text: text.into(), ..Default::default() }
}

/// Preview of `n` bytes as the iPhone lists it, and the full text it belongs to.
#[expect(clippy::string_slice, reason = "tests: a wrong position fails the test")]
pub(super) fn cut(n: usize) -> (String, String) {
    let full = format!("{}{}", "x".repeat(n), " et la suite du message");
    (full[..n].to_owned(), full)
}

pub(super) fn visible(h: &History) -> Vec<(String, String, bool, bool)> {
    h.db.prepare("SELECT ts, text, outgoing, local FROM messages WHERE hidden = 0 ORDER BY ts, id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

pub(super) fn count(c: &Connection, table: &str) -> i64 {
    c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}
