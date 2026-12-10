//! Grouping keys recomputed when the home country changes: conversations of the same number merge.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};

use crate::model::numbering::{self, Id};

use super::schema::{backup, drop_backups_if_sound};
use super::{History, KEYS_BAK};

/// Format of the grouping keys (see [`numbering::key`]), stored with the country in `meta 'key_home'`.
const KEY_FORMAT: &str = "v1";

impl History {
    /// Reads the numbers with country `home` from now on, and recomputes the stored grouping keys of
    /// every device if they were made otherwise (older format, other country): conversations of the
    /// same number merge, read marks follow (the latest wins). The first time, the database is copied
    /// to `<file>.bak`, removed once the keys are rewritten and the database checked. Returns `true` if
    /// the keys changed.
    ///
    /// # Errors
    /// SQLite error or copy failure (nothing is changed).
    pub fn rekey(&mut self, home: Option<Id>) -> crate::core::error::Result<bool> {
        let tag = format!("{KEY_FORMAT}:{}", home.map(numbering::code).unwrap_or_default());
        let done: Option<String> = self.database.query_row("SELECT v FROM meta WHERE k = 'key_home'", [], |row| row.get(0)).optional()?;
        if done.as_deref() == Some(tag.as_str()) {
            self.home = home;
            return Ok(false);
        }
        if done.is_none() {
            backup(&self.database, self.path.as_deref(), KEYS_BAK)?;
        }
        let tx = self.database.transaction()?;
        // (device, old key) → new keys (a key made of the last 9 digits may split).
        let mut moved: HashMap<(String, String), Vec<String>> = HashMap::new();
        for table in ["messages", "calls", "contacts"] {
            let rows: Vec<(i64, String, String, String)> = tx
                .prepare(&format!("SELECT rowid, device, key, number FROM {table} ORDER BY rowid"))?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let changed: Vec<(i64, String)> = rows
                .into_iter()
                .filter_map(|(id, device, old, number)| {
                    let new = numbering::key(&number, home);
                    let seen = moved.entry((device, old.clone())).or_default();
                    if !seen.contains(&new) {
                        seen.push(new.clone());
                    }
                    (new != old).then_some((id, new))
                })
                .collect();
            // Two passes through a key unique to each row: a row moved later cannot collide with one
            // moved earlier. A row then equal to a kept one (same SMS, same contact) is a duplicate.
            let mut temporary = tx.prepare(&format!("UPDATE {table} SET key = '~' || rowid WHERE rowid = ?1"))?;
            for (id, _) in &changed {
                temporary.execute([id])?;
            }
            let mut set = tx.prepare(&format!("UPDATE OR IGNORE {table} SET key = ?2 WHERE rowid = ?1"))?;
            let mut drop = tx.prepare(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
            for (id, new) in &changed {
                if set.execute(params![id, new])? == 0 {
                    if table == "messages" {
                        // The kept SMS takes over the duplicate's state: deleted if either was, confirmed if either was.
                        tx.execute(
                            "UPDATE messages SET hidden = max(messages.hidden, d.hidden), local = min(messages.local, d.local) \
                             FROM (SELECT device, ts, outgoing, text, hidden, local FROM messages WHERE rowid = ?1) AS d \
                             WHERE messages.device = d.device AND key = ?2 AND messages.ts = d.ts \
                             AND messages.outgoing = d.outgoing AND messages.text = d.text",
                            params![id, new],
                        )?;
                    }
                    drop.execute([id])?;
                }
            }
        }
        let reads: Vec<(String, String, String)> =
            tx.prepare("SELECT device, key, until FROM reads")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM reads", [])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO reads (device, key, until) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (device, key) DO UPDATE SET until = max(until, excluded.until)",
            )?;
            // A mark whose conversation no longer exists is dropped.
            for (device, old, until) in reads {
                for new in moved.get(&(device.clone(), old)).into_iter().flatten() {
                    ins.execute(params![device, new, until])?;
                }
            }
        }
        let conversations: Vec<(String, String, bool, bool)> = tx
            .prepare("SELECT device, key, muted, archived FROM convs")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM convs", [])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO convs (device, key, muted, archived) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (device, key) DO UPDATE SET muted = max(muted, excluded.muted), archived = min(archived, excluded.archived)",
            )?;
            // Merged conversations: muted if either was, archived only if both were.
            for (device, old, muted, archived) in conversations {
                for new in moved.get(&(device.clone(), old)).into_iter().flatten() {
                    ins.execute(params![device, new, muted, archived])?;
                }
            }
        }
        tx.execute("INSERT INTO meta (k, v) VALUES ('key_home', ?1) ON CONFLICT (k) DO UPDATE SET v = excluded.v", [&tag])?;
        tx.commit()?;
        self.home = home;
        drop_backups_if_sound(&self.database, self.path.as_deref())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    
    
    use std::os::unix::fs::PermissionsExt;
    
    
    use rusqlite::Connection;
    
    
    
    use crate::model::numbering::Id;
    use crate::model::protocol::CallKind;
    use crate::service::history::History;
    use crate::service::history::schema::keep_backups;
    use crate::service::history::test_support::{DEVICE, device, sms, temporary};

    #[test]
    fn rekey_merges_and_is_idempotent() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        // Old keys (9 digits): written as such before the country was known.
        history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "a"), false).unwrap();
        // Same SMS under another key (written by an older version), with its own read mark.
        history.database.execute("INSERT INTO messages (device, key, number, ts, text, outgoing) VALUES (?1, 'legacy', '+33 6 00 00 00 01', '20261015T100000', 'a', 0)", [DEVICE]).unwrap();
        history.add_call("03 89 00 00 00", "20261015T110000", CallKind::Missed, 0).unwrap();
        history.replace_contacts(&[("03 89 00 00 00".into(), "Shop".into())]).unwrap();
        history.mark_read("600000001", "20261015T090000").unwrap();
        history.mark_read("legacy", "20261015T100000").unwrap();
        history.mark_read("999999999", "20261015T100000").unwrap();
        history.database.execute_batch(
            "INSERT INTO convs (device, key, muted, archived) VALUES
             ('00:11:22:33:44:55', '600000001', 1, 1), ('00:11:22:33:44:55', 'legacy', 0, 0), ('00:11:22:33:44:55', '999999999', 1, 1);",
        )
        .unwrap();
        assert!(history.rekey(Some(Id::FR)).unwrap());
        assert!(!history.rekey(Some(Id::FR)).unwrap(), "already done");
        let keys = |history: &History, table: &str| -> Vec<String> {
            history.database.prepare(&format!("SELECT key FROM {table} ORDER BY key")).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
        };
        assert_eq!(keys(&history, "messages"), ["+33600000001"], "same SMS under two writings: merged");
        assert_eq!(keys(&history, "calls"), ["+33389000000"]);
        assert_eq!(keys(&history, "contacts"), ["+33389000000"]);
        let reads: Vec<(String, String)> = history.database.prepare("SELECT key, until FROM reads").unwrap().query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(reads, [("+33600000001".to_owned(), "20261015T100000".to_owned())], "latest mark kept, orphan dropped");
        let conversations: Vec<(String, bool, bool)> =
            history.database.prepare("SELECT key, muted, archived FROM convs").unwrap().query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(conversations, [("+33600000001".to_owned(), true, false)], "muted if either, archived if both, orphan dropped");
        // New SMS after the migration: same key.
        assert!(!history.add_sms(&sms("0600000001", "20261015T100000", "a"), false).unwrap());
        // Other country: national numbers read differently.
        assert!(history.rekey(Some(Id::BE)).unwrap());
        assert_ne!(keys(&history, "calls"), ["+33389000000"]);
        assert_eq!(keys(&history, "messages"), ["600000001"], "French national form, not a Belgian number: fallback");
    }

    #[test]
    fn rekey_keeps_deletion_of_merged_duplicate() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        history.database.execute("INSERT INTO messages (device, key, number, ts, text, outgoing, hidden) VALUES (?1, 'a', '06 00 00 00 01', '20261015T100000', 'x', 0, 0)", [DEVICE]).unwrap();
        history.database.execute("INSERT INTO messages (device, key, number, ts, text, outgoing, hidden) VALUES (?1, 'b', '+33 6 00 00 00 01', '20261015T100000', 'x', 0, 1)", [DEVICE]).unwrap();
        assert!(history.rekey(Some(Id::FR)).unwrap());
        let rows: Vec<(String, bool)> =
            history.database.prepare("SELECT key, hidden FROM messages").unwrap().query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows, [("+33600000001".to_owned(), true)], "deleted in either copy: stays deleted");
    }

    #[test]
    fn backup_before_first_rekey() {
        // Reads the copy below: kept after success for this test only.
        keep_backups();
        let directory = temporary("rekey");
        let database = directory.join("history.db");
        let mut history = History::open(&database, &device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "a"), false).unwrap();
        assert!(history.rekey(Some(Id::FR)).unwrap());
        let bak = directory.join("history.db.bak");
        assert_eq!(std::fs::metadata(&bak).unwrap().permissions().mode() & 0o777, 0o600);
        let old: String = Connection::open(&bak).unwrap().query_row("SELECT key FROM messages", [], |row| row.get(0)).unwrap();
        assert_eq!(old, "600000001", "copy taken before the migration");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn rekey_removes_its_backup() {
        let directory = temporary("rekey-drop");
        let database = directory.join("history.db");
        let mut history = History::open(&database, &device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "a"), false).unwrap();
        assert!(history.rekey(Some(Id::FR)).unwrap());
        assert!(!directory.join("history.db.bak").exists(), "copy removed once the keys are rewritten");
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
