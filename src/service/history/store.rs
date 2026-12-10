//! Writes of the daemon: SMS (with duplicate and echo detection), calls, read marks, conversation
//! flags, contacts, deletions and purges; and the snapshot replayed to the clients at startup.

use rusqlite::{Transaction, params};

use crate::core::support::timestamp;
use crate::model::numbering;
use crate::model::phone::{clean, fold};
use crate::model::protocol::{CallKind, ConversationFlags, Out};
use crate::model::sms::{Folder, SENT_ECHO_SECONDS, Sms, sms_peer};

use super::repair::{CUT_BAK, is_cut_of};
use super::schema::{V3_BAK, V4_BAK, backup_path, is_empty};
use super::{History, KEYS_BAK, SAME_SMS_SECONDS, since_key};

impl History {
    /// `true` if the SMS is new to the history (to be published). A sent one coming back from the
    /// `sent` folder replaces the locally recorded send (phone timestamp) without being republished.
    ///
    /// # Errors
    /// SQLite error.
    pub fn add_sms(&self, sms: &Sms, sent: bool) -> rusqlite::Result<bool> {
        let (number, _) = sms_peer(sms, sent);
        let key = numbering::key(number, self.home);
        if sent {
            let count = self
                .database
                .prepare_cached(
                    "UPDATE OR IGNORE messages SET ts = ?4, local = 0 WHERE id = \
                     (SELECT id FROM messages WHERE device = ?1 AND key = ?2 AND text = ?3 AND outgoing = 1 AND local = 1 ORDER BY ts LIMIT 1)",
                )?
                .execute(params![self.device, key, sms.text, sms.timestamp])?;
            if count == 1 {
                return Ok(false);
            }
            // Return of a send from the app, cut or cleaned by the phone (tabs, invisible characters…):
            // the local send, as typed, takes the phone timestamp.
            if let Some(local) = self.nearby(&key, &sms.timestamp, true, SENT_ECHO_SECONDS)?.into_iter().find(|row| {
                let sent = as_phone(&row.text);
                row.local && (sent == sms.text || is_cut_of(&sms.text, &sent))
            }) {
                self.database.prepare_cached("UPDATE OR IGNORE messages SET ts = ?2, local = 0 WHERE id = ?1")?.execute(params![local.id, sms.timestamp])?;
                return Ok(false);
            }
        }
        let near = self.nearby(&key, &sms.timestamp, sent, SAME_SMS_SECONDS)?;
        // Recorded cut (earlier listing), now listed in full: completed in place (deleted state kept).
        if let Some(row) = near.iter().find(|row| !row.local && is_cut_of(&row.text, &sms.text)) {
            self.database
                .prepare_cached("UPDATE OR IGNORE messages SET text = ?2, folded = ?3 WHERE id = ?1")?
                .execute(params![row.id, sms.text, fold(&sms.text)])?;
            if sent {
                self.drop_local_echo(&key, &sms.timestamp, row, &sms.text)?;
            }
            return Ok(false);
        }
        // Cut again (full text not obtained this time) while the history already has it in full.
        if near.iter().any(|row| is_cut_of(&sms.text, &row.text)) {
            return Ok(false);
        }
        // iOS may shift the timestamp of the same SMS by one second from one listing to the next.
        if self.near_duplicate(number, &sms.timestamp, &sms.text, sent)? {
            return Ok(false);
        }
        self.insert_message(number, &sms.timestamp, &sms.text, sent, false)
    }

    /// SMS of conversation `key` in direction `outgoing`, hidden ones included, within `secs` of `ts`.
    fn nearby(&self, key: &str, timestamp: &str, outgoing: bool, seconds: i64) -> rusqlite::Result<Vec<Row>> {
        let Some(sent_at) = timestamp::seconds(timestamp) else { return Ok(vec![]) };
        let mut statement = self.database.prepare_cached("SELECT id, ts, text, local, hidden FROM messages WHERE device = ?1 AND key = ?2 AND outgoing = ?3")?;
        let rows = statement.query_map(params![self.device, key, outgoing], |row| {
            Ok((Row { id: row.get(0)?, text: row.get(2)?, local: row.get(3)?, hidden: row.get(4)? }, row.get::<_, String>(1)?))
        })?;
        let mut out = vec![];
        for row in rows {
            let (row, at) = row?;
            if timestamp::seconds(&at).is_some_and(|other_at| (other_at - sent_at).abs() <= seconds) {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Removes the local send that the completed return `phone` from the `sent` folder now duplicates;
    /// the message stays visible if either copy was.
    fn drop_local_echo(&self, key: &str, timestamp: &str, phone: &Row, text: &str) -> rusqlite::Result<()> {
        for row in self.nearby(key, timestamp, true, SENT_ECHO_SECONDS)? {
            if row.local && as_phone(&row.text) == text {
                self.database.prepare_cached("UPDATE messages SET hidden = min(hidden, ?2) WHERE id = ?1")?.execute(params![phone.id, row.hidden])?;
                self.database.prepare_cached("DELETE FROM messages WHERE id = ?1")?.execute([row.id])?;
            }
        }
        Ok(())
    }

    /// Hidden ones included: a deleted SMS counts as already recorded, even when purged (empty text).
    fn near_duplicate(&self, number: &str, timestamp: &str, text: &str, outgoing: bool) -> rusqlite::Result<bool> {
        Ok(self.near(number, timestamp, text, outgoing, SAME_SMS_SECONDS, "")? || self.near(number, timestamp, "", outgoing, SAME_SMS_SECONDS, " AND hidden = 1")?)
    }

    /// An SMS with the same correspondent, direction and text within `secs`; `extra`: additional SQL condition.
    fn near(&self, number: &str, timestamp: &str, text: &str, outgoing: bool, seconds: i64, extra: &'static str) -> rusqlite::Result<bool> {
        let Some(sent_at) = timestamp::seconds(timestamp) else { return Ok(false) };
        let mut state = self.database.prepare_cached(&format!("SELECT ts FROM messages WHERE device = ?1 AND key = ?2 AND text = ?3 AND outgoing = ?4{extra}"))?;
        // A row error is propagated, not read as "no duplicate" (it would record the SMS twice).
        for timestamp in state.query_map(params![self.device, numbering::key(number, self.home), text, outgoing], |row| row.get::<_, String>(0))? {
            if timestamp::seconds(&timestamp?).is_some_and(|other_at| (other_at - sent_at).abs() <= seconds) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Send made from the app (PC timestamp), awaiting its return through the `sent` folder.
    /// Nothing is recorded if that return has already arrived (it sometimes precedes the end of the transfer).
    ///
    /// # Errors
    /// SQLite error.
    pub fn add_local_sent(&self, number: &str, timestamp: &str, text: &str) -> rusqlite::Result<bool> {
        let cleaned = as_phone(text);
        if self.near(number, timestamp, text, true, SENT_ECHO_SECONDS, " AND local = 0 AND hidden = 0")?
            || (cleaned != text && self.near(number, timestamp, &cleaned, true, SENT_ECHO_SECONDS, " AND local = 0 AND hidden = 0")?)
        {
            return Ok(false);
        }
        self.insert_message(number, timestamp, text, true, true)
    }

    /// Hides an SMS (`Some((ts, text, outgoing))`) or a conversation's whole history (its read mark
    /// is erased too); a call (`call`) is erased. Returns the number of rows touched.
    ///
    /// # Errors
    /// SQLite error.
    pub fn delete(&self, key: &str, item: Option<&crate::model::protocol::Item>) -> rusqlite::Result<usize> {
        let device = &self.device;
        let count = match item {
            None => {
                let tx = self.database.unchecked_transaction()?;
                let count = tx.execute("UPDATE messages SET hidden = 1 WHERE device = ?1 AND key = ?2", [device, key])?
                    + tx.execute("DELETE FROM calls WHERE device = ?1 AND key = ?2", [device, key])?;
                tx.execute("DELETE FROM reads WHERE device = ?1 AND key = ?2", [device, key])?;
                tx.execute("DELETE FROM convs WHERE device = ?1 AND key = ?2", [device, key])?;
                tx.commit()?;
                count
            }
            Some(wanted) if wanted.call => self.database.execute(
                "DELETE FROM calls WHERE id = (SELECT id FROM calls WHERE device = ?1 AND key = ?2 AND ts = ?3 AND (kind = 'out') = ?4 LIMIT 1)",
                params![device, key, wanted.timestamp, wanted.outgoing],
            )?,
            Some(wanted) => self.database.execute(
                "UPDATE messages SET hidden = 1 WHERE device = ?1 AND key = ?2 AND ts = ?3 AND text = ?4 AND outgoing = ?5",
                params![device, key, wanted.timestamp, wanted.text, wanted.outgoing],
            )?,
        };
        Ok(count)
    }

    /// Erases the SMS and calls of every device older than `before` (MAP timestamp; retention is a
    /// global setting); each device's `since` advances to that point so that SMS left on the iPhone
    /// do not come back at the next listing. Returns the number of rows.
    ///
    /// # Errors
    /// SQLite error.
    pub fn purge_before(&mut self, before: &str) -> rusqlite::Result<usize> {
        let tx = self.database.transaction()?;
        let count = tx.execute("DELETE FROM messages WHERE ts < ?1", [before])? + tx.execute("DELETE FROM calls WHERE ts < ?1", [before])?;
        tx.execute("UPDATE meta SET v = max(v, ?1) WHERE k LIKE 'since:%'", [before])?;
        let since: String = tx.query_row("SELECT v FROM meta WHERE k = ?1", [since_key(&self.device)], |row| row.get(0))?;
        tx.commit()?;
        self.since = since;
        Ok(count)
    }

    /// Erases the text of hidden SMS (deleted from the app), for every device. The row stays, empty,
    /// as a marker: an SMS still on the iPhone does not come back (`near_duplicate`); older than its
    /// device's `since`, it disappears.
    ///
    /// # Errors
    /// SQLite error.
    pub fn purge_hidden(&self) -> rusqlite::Result<usize> {
        let tx = self.database.unchecked_transaction()?;
        let count = tx.execute("UPDATE OR REPLACE messages SET text = '', folded = '' WHERE hidden = 1 AND text <> ''", [])?;
        tx.execute("DELETE FROM messages WHERE hidden = 1 AND ts < (SELECT v FROM meta WHERE k = 'since:' || messages.device)", [])?;
        tx.commit()?;
        Ok(count)
    }

    /// Clears the active device's history (SMS, calls, read marks) and the `.bak` copies, which hold
    /// it too; contacts are kept. `since` moves to now: SMS left on the iPhone do not come back. Once
    /// no device has any history left, the file is compacted.
    ///
    /// # Errors
    /// SQLite error.
    pub fn clear(&mut self) -> rusqlite::Result<()> {
        let now = timestamp::now();
        let device = &self.device;
        let tx = self.database.transaction()?;
        tx.execute("DELETE FROM messages WHERE device = ?1", [device])?;
        tx.execute("DELETE FROM calls WHERE device = ?1", [device])?;
        tx.execute("DELETE FROM reads WHERE device = ?1", [device])?;
        tx.execute("DELETE FROM convs WHERE device = ?1", [device])?;
        tx.execute("UPDATE meta SET v = ?2 WHERE k = ?1", [&since_key(device), &now])?;
        tx.commit()?;
        self.since = now;
        for suffix in [KEYS_BAK, V3_BAK, V4_BAK, CUT_BAK] {
            if let Some(bak) = backup_path(self.path.as_deref(), suffix)
                && let Err(error) = std::fs::remove_file(&bak)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("history backup not removed: {error}");
            }
        }
        if is_empty(&self.database)? {
            self.database.execute_batch("VACUUM")?;
        }
        // Old pages left in the WAL are written back and the file emptied.
        self.database.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub(super) fn insert_message(&self, number: &str, timestamp: &str, text: &str, outgoing: bool, local: bool) -> rusqlite::Result<bool> {
        let count = self
            .database
            .prepare_cached(
                "INSERT OR IGNORE INTO messages (device, key, number, ts, text, outgoing, local, folded) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(params![self.device, numbering::key(number, self.home), number, timestamp, text, outgoing, local, fold(text)])?;
        Ok(count == 1)
    }

    /// Records a call (`secs`: conversation duration); the same call recorded twice is kept once.
    ///
    /// # Errors
    /// SQLite error.
    pub fn add_call(&self, number: &str, timestamp: &str, kind: CallKind, seconds: u64) -> rusqlite::Result<()> {
        self.database
            .prepare_cached("INSERT OR IGNORE INTO calls (device, key, number, ts, kind, secs) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![self.device, numbering::key(number, self.home), number, timestamp, kind.as_str(), i64::try_from(seconds).unwrap_or(i64::MAX)])?;
        Ok(())
    }

    /// Conversation read up to `until` (never goes backwards).
    ///
    /// # Errors
    /// SQLite error.
    pub fn mark_read(&self, key: &str, until: &str) -> rusqlite::Result<()> {
        self.database
            .prepare_cached(
                "INSERT INTO reads (device, key, until) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (device, key) DO UPDATE SET until = max(until, excluded.until)",
            )?
            .execute(params![self.device, key, until])?;
        Ok(())
    }

    /// Flags of conversation `key`; both off: the row is removed (the table only holds exceptions).
    ///
    /// # Errors
    /// SQLite error.
    pub fn set_conversation(&self, key: &str, flags: ConversationFlags) -> rusqlite::Result<()> {
        if flags == ConversationFlags::default() {
            self.database.prepare_cached("DELETE FROM convs WHERE device = ?1 AND key = ?2")?.execute([&self.device, key])?;
        } else {
            self.database
                .prepare_cached(
                    "INSERT INTO convs (device, key, muted, archived) VALUES (?1, ?2, ?3, ?4) \
                     ON CONFLICT (device, key) DO UPDATE SET muted = excluded.muted, archived = excluded.archived",
                )?
                .execute(params![self.device, key, flags.muted, flags.archived])?;
        }
        Ok(())
    }

    /// Replaces the active device's contacts; returns the (number, name) pairs published to the clients.
    ///
    /// # Errors
    /// SQLite error (the transaction is rolled back).
    pub fn replace_contacts(&mut self, contacts: &[(String, String)]) -> rusqlite::Result<Vec<(String, String)>> {
        let tx = self.database.transaction()?;
        tx.execute("DELETE FROM contacts WHERE device = ?1", [&self.device])?;
        {
            let mut ins = tx.prepare("INSERT OR IGNORE INTO contacts (device, key, number, name) VALUES (?1, ?2, ?3, ?4)")?;
            for (number, name) in contacts {
                ins.execute(params![self.device, numbering::key(number, self.home), number, name])?;
            }
        }
        tx.commit()?;
        self.contacts()
    }

    fn contacts(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let mut state = self.database.prepare_cached("SELECT number, name FROM contacts WHERE device = ?1")?;
        state.query_map([&self.device], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
    }

    /// What the daemon replays at startup: contacts, the last `limit` SMS and calls, then the read
    /// marks, read in one transaction (consistent snapshot).
    ///
    /// # Errors
    /// SQLite error.
    pub fn load(&self, limit: usize) -> rusqlite::Result<Vec<Out>> {
        let tx = self.database.unchecked_transaction()?;
        let events = self.snapshot(&tx, limit)?;
        tx.commit()?;
        Ok(events)
    }

    fn snapshot(&self, tx: &Transaction<'_>, limit: usize) -> rusqlite::Result<Vec<Out>> {
        let mut events = vec![];
        let names = self.contacts()?;
        if !names.is_empty() {
            events.push(Out::Contacts { names });
        }
        let device = &self.device;
        let lim = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut state = tx.prepare(
            "SELECT id, number, ts, text, outgoing FROM \
             (SELECT * FROM messages WHERE device = ?1 AND hidden = 0 ORDER BY ts DESC, id DESC LIMIT ?2) ORDER BY ts, id",
        )?;
        let messages = state.query_map(params![device, lim], |row| {
            let (id, number, timestamp, text, out): (i64, String, String, String, bool) = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?);
            // Unread by default: the `reads` table (replayed afterwards) sets what has been read.
            let mut sms = Sms { handle: format!("db{id}"), timestamp, text, read: out, ..Default::default() };
            if out {
                sms.recipient_address = number;
            } else {
                sms.address = number;
            }
            Ok(Out::Sms { sms, folder: if out { Folder::Sent } else { Folder::Inbox }, new: false })
        })?;
        for message in messages {
            events.push(message?);
        }
        let mut state = tx.prepare(
            "SELECT number, ts, kind, secs FROM (SELECT * FROM calls WHERE device = ?1 ORDER BY ts DESC, id DESC LIMIT ?2) ORDER BY ts, id",
        )?;
        let calls = state.query_map(params![device, lim], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?)))?;
        for call in calls {
            let (number, timestamp, kind, seconds) = call?;
            if let Some(kind) = CallKind::parse(&kind) {
                events.push(Out::CallLog { number, timestamp, kind, seconds: u64::try_from(seconds).unwrap_or(0), read: false });
            }
        }
        let mut state = tx.prepare("SELECT key, until FROM reads WHERE device = ?1")?;
        for row in state.query_map([device], |row| Ok(Out::Read { key: row.get(0)?, until: row.get(1)? }))? {
            events.push(row?);
        }
        let mut state = tx.prepare("SELECT key, muted, archived FROM convs WHERE device = ?1")?;
        for row in state.query_map([device], |row| Ok(Out::Conversation { key: row.get(0)?, flags: ConversationFlags { muted: row.get(1)?, archived: row.get(2)? } }))? {
            events.push(row?);
        }
        Ok(events)
    }
}

/// `LIMIT` of a page of `n`: one more row tells whether a following page exists.
/// SMS row seen by [`History::nearby`].
struct Row {
    id: i64,
    text: String,
    local: bool,
    hidden: bool,
}

/// Text typed in the app as the phone gives it back: line breaks as `\n`, the characters removed by
/// [`clean`] (tabs, invisible ones) gone.
pub(super) fn as_phone(text: &str) -> String {
    clean(&text.replace("\r\n", "\n").replace('\r', "\n"), true)
}

#[cfg(test)]
mod tests {
    
    
    
    
    
    
    
    
    use crate::model::address::BluetoothAddress;
    use crate::model::phone::fold;
    use crate::model::protocol::{CallKind, ConversationFlags, Out};
    use crate::model::sms::{SUBJECT_CAP, Sms};
    use crate::service::history::History;
    use crate::service::history::test_support::{DEVICE, OTHER, count, cut, device, sms, temporary, visible};

    #[test]
    fn conversation_flags_kept_per_device_and_replayed() {
        let history = History::memory(&device()).unwrap();
        let conversation = |history: &History| history.load(10).unwrap().into_iter().filter(|event| matches!(event, Out::Conversation { .. })).collect::<Vec<_>>();
        let muted = ConversationFlags { muted: true, archived: false };
        history.set_conversation("600000001", ConversationFlags { muted: true, archived: true }).unwrap();
        history.set_conversation("600000001", muted).unwrap();
        history.database.execute("INSERT INTO convs (device, key, muted) VALUES (?1, '600000002', 1)", [OTHER]).unwrap();
        assert_eq!(conversation(&history), [Out::Conversation { key: "600000001".into(), flags: muted }], "upsert, other device left out");
        history.set_conversation("600000001", ConversationFlags::default()).unwrap();
        assert!(conversation(&history).is_empty());
        assert_eq!(count(&history.database, "convs"), 1, "row removed when both flags are off");
        history.set_conversation("600000001", muted).unwrap();
        history.delete("600000001", None).unwrap();
        assert!(conversation(&history).is_empty(), "deleted with the conversation");
    }

    #[test]
    fn dedupes_and_reloads_in_order() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        assert_eq!(history.since(), "20261001T000000");
        assert!(history.add_sms(&sms("+33612345678", "20261015T100000", "a"), false).unwrap());
        assert!(!history.add_sms(&sms("06 12 34 56 78", "20261015T100000", "a"), false).unwrap(), "same message, number written differently");
        assert!(!history.add_sms(&sms("+33612345678", "20261015T095959", "a"), false).unwrap(), "timestamp off by one second");
        assert!(history.add_sms(&sms("+33612345678", "20261015T100100", "a"), false).unwrap(), "same text one minute later: new");
        assert!(history.add_local_sent("0612345678", "20261015T090000", "b").unwrap());
        // Return through the `sent` folder: replaces the local send, no duplicate.
        let back = Sms { recipient_address: "+33612345678".into(), timestamp: "20261015T090003".into(), text: "b".into(), ..Default::default() };
        assert!(!history.add_sms(&back, true).unwrap());
        history.add_call("0612345678", "20261015T110000", CallKind::Missed, 0).unwrap();
        let names = history.replace_contacts(&[("+33 6 12 34 56 78".into(), "Bob".into())]).unwrap();
        assert_eq!(names, [("+33 6 12 34 56 78".to_owned(), "Bob".to_owned())]);
        let events = history.load(10).unwrap();
        assert!(matches!(&events[0], Out::Contacts { names } if names.len() == 1));
        let texts: Vec<_> = events.iter().filter_map(|event| if let Out::Sms { sms, folder, .. } = event { Some((sms.text.as_str(), folder.as_str())) } else { None }).collect();
        assert_eq!(texts, [("b", "sent"), ("a", "inbox"), ("a", "inbox")]);
        assert!(matches!(events.last(), Some(Out::CallLog { kind: CallKind::Missed, .. })));
        // Read mark: does not go backwards, replayed at the end of loading.
        history.mark_read("612345678", "20261015T120000").unwrap();
        history.mark_read("612345678", "20261015T100000").unwrap();
        assert_eq!(history.load(10).unwrap().last(), Some(&Out::Read { key: "612345678".into(), until: "20261015T120000".into() }));
        history.add_sms(&sms("+33612345678", "20261015T130000", "c"), false).unwrap();
        // Return through `sent` arrived before the end of the transfer: the local send is not recorded in addition.
        assert!(history.add_sms(&Sms { recipient_address: "0612345678".into(), timestamp: "20261015T140001".into(), text: "d".into(), ..Default::default() }, true).unwrap());
        assert!(!history.add_local_sent("+33612345678", "20261015T140000", "d").unwrap());
        assert!(history.add_local_sent("+33612345678", "20261015T150000", "d").unwrap(), "resent later: recorded");
        // Deletion: hidden, does not come back at the MAP relisting.
        let item = crate::model::protocol::Item { timestamp: "20261015T130000".into(), text: "c".into(), outgoing: false, call: false };
        assert_eq!(history.delete("612345678", Some(&item)).unwrap(), 1);
        assert!(!history.add_sms(&sms("+33612345678", "20261015T130000", "c"), false).unwrap());
        let call = crate::model::protocol::Item { timestamp: "20261015T110000".into(), text: String::new(), outgoing: false, call: true };
        assert_eq!(history.delete("612345678", Some(&call)).unwrap(), 1);
        assert!(!history.load(10).unwrap().iter().any(|event| matches!(event, Out::CallLog { .. }) || matches!(event, Out::Sms { sms: Sms { text, .. }, .. } if text == "c")));
        history.delete("612345678", None).unwrap();
        // Whole conversation: messages hidden and its read mark dropped.
        assert!(!history.load(10).unwrap().iter().any(|event| matches!(event, Out::Sms { .. } | Out::Read { .. })));
        // Limit: only the most recent ones.
        history.add_sms(&sms("+33700000000", "20261015T160000", "e"), false).unwrap();
        history.add_sms(&sms("+33700000000", "20261015T160100", "f"), false).unwrap();
        assert_eq!(history.load(1).unwrap().iter().filter(|event| matches!(event, Out::Sms { .. })).count(), 1);
    }

    #[test]
    fn completes_cut_received_sms() {
        let history = History::memory(&device()).unwrap();
        let (short, full) = cut(SUBJECT_CAP);
        assert!(history.add_sms(&sms("+33612345678", "20261015T100000", &short), false).unwrap());
        // Listed again in full (timestamp off by one second): the row is completed, not republished.
        assert!(!history.add_sms(&sms("06 12 34 56 78", "20261015T100001", &full), false).unwrap());
        assert_eq!(visible(&history), [("20261015T100000".to_owned(), full.clone(), false, false)]);
        assert_eq!(history.database.query_row("SELECT folded FROM messages", [], |row| row.get::<_, String>(0)).unwrap(), fold(&full), "searchable in full");
        // Idempotent: a later listing changes nothing.
        assert!(!history.add_sms(&sms("+33612345678", "20261015T100000", &full), false).unwrap());
        assert_eq!(count(&history.database, "messages"), 1);
        // A short text is never a preview: the same start in a longer SMS is another message.
        assert!(history.add_sms(&sms("+33612345678", "20261015T110000", "ok"), false).unwrap());
        assert!(history.add_sms(&sms("+33612345678", "20261015T110001", "ok merci"), false).unwrap());
    }

    #[test]
    fn completed_sms_stays_deleted() {
        let history = History::memory(&device()).unwrap();
        let (short, full) = cut(SUBJECT_CAP - 3);
        history.add_sms(&sms("+33612345678", "20261015T100000", &short), false).unwrap();
        let item = crate::model::protocol::Item { timestamp: "20261015T100000".into(), text: short, outgoing: false, call: false };
        assert_eq!(history.delete("612345678", Some(&item)).unwrap(), 1);
        assert!(!history.add_sms(&sms("+33612345678", "20261015T100000", &full), false).unwrap());
        assert!(visible(&history).is_empty(), "still deleted");
        assert_eq!(count(&history.database, "messages"), 1);
    }

    #[test]
    fn long_send_has_no_duplicate() {
        let history = History::memory(&device()).unwrap();
        let (short, full) = cut(SUBJECT_CAP);
        assert!(history.add_local_sent("0612345678", "20261015T100000", &full).unwrap());
        // `sent` listed with the preview, then in full: one visible row, the full text.
        let back = |text: &str| Sms { recipient_address: "+33612345678".into(), timestamp: "20261015T100001".into(), text: text.into(), ..Default::default() };
        assert!(!history.add_sms(&back(&short), true).unwrap(), "preview of the local send: not a new message");
        assert_eq!(visible(&history), [("20261015T100001".to_owned(), full.clone(), true, false)]);
        assert!(!history.add_sms(&back(&full), true).unwrap());
        assert_eq!(visible(&history), [("20261015T100001".to_owned(), full, true, false)]);
    }

    #[test]
    fn cleaned_send_has_no_duplicate() {
        let typed = "a\tb\r\nc";
        let back = Sms { recipient_address: "+33612345678".into(), timestamp: "20261015T100002".into(), text: "ab\nc".into(), ..Default::default() };
        // Local record first, then the return cleaned by the phone.
        let history = History::memory(&device()).unwrap();
        assert!(history.add_local_sent("+33612345678", "20261015T100000", typed).unwrap());
        assert!(!history.add_sms(&back, true).unwrap());
        assert_eq!(visible(&history).len(), 1, "{:?}", visible(&history));
        // Return first (it sometimes precedes the end of the transfer).
        let history = History::memory(&device()).unwrap();
        history.add_sms(&back, true).unwrap();
        assert!(!history.add_local_sent("+33612345678", "20261015T100000", typed).unwrap());
        assert_eq!(visible(&history).len(), 1);
    }

    #[test]
    fn purge_and_clear() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("+33612345678", "20261002T100000", "old"), false).unwrap();
        history.add_sms(&sms("+33612345678", "20261015T100000", "new"), false).unwrap();
        history.add_call("0612345678", "20261002T110000", CallKind::Missed, 0).unwrap();
        assert_eq!(history.purge_before("20261010T000000").unwrap(), 2);
        // The stale SMS still on the iPhone does not come back: `since` has advanced.
        assert_eq!(history.since(), "20261010T000000");
        let item = crate::model::protocol::Item { timestamp: "20261015T100000".into(), text: "new".into(), outgoing: false, call: false };
        history.delete("612345678", Some(&item)).unwrap();
        assert_eq!(history.purge_hidden().unwrap(), 1);
        assert_eq!(history.purge_hidden().unwrap(), 0);
        // Text erased, but the marker prevents the deleted SMS from coming back.
        assert!(!history.add_sms(&sms("+33612345678", "20261015T100001", "new"), false).unwrap());
        let text: String = history.database.query_row("SELECT text FROM messages WHERE hidden = 1", [], |row| row.get(0)).unwrap();
        assert_eq!(text, "");
        history.replace_contacts(&[("+33612345678".into(), "Bob".into())]).unwrap();
        assert!(history.add_sms(&sms("+33612345678", "20261015T120000", "x"), false).unwrap());
        history.mark_read("612345678", "20261015T100000").unwrap();
        history.clear().unwrap();
        assert!(history.since() > "20261015T100000");
        let events = history.load(10).unwrap();
        assert!(matches!(events.as_slice(), [Out::Contacts { .. }]), "contacts kept, the rest cleared: {events:?}");
    }

    #[test]
    fn devices_are_isolated() {
        let directory = temporary("devices");
        let database = directory.join("history.db");
        let other: BluetoothAddress = OTHER.parse().unwrap();
        {
            let mut first_history = History::open(&database, &device()).unwrap();
            first_history.set_since("20261001T000000");
            first_history.add_sms(&sms("+33600000001", "20261015T100000", "a"), false).unwrap();
            first_history.add_call("+33600000001", "20261015T110000", CallKind::Missed, 0).unwrap();
            first_history.replace_contacts(&[("+33600000001".into(), "Bob".into())]).unwrap();
            first_history.mark_read("600000001", "20261015T100000").unwrap();
        }
        let mut second_history = History::open(&database, &other).unwrap();
        assert!(second_history.since() > "20261015T110000", "own history start");
        assert!(second_history.load(10).unwrap().is_empty(), "nothing from the other device");
        // Same SMS on the other device: recorded there too.
        second_history.set_since("20261001T000000");
        assert!(second_history.add_sms(&sms("+33600000001", "20261015T100000", "a"), false).unwrap());
        assert_eq!(second_history.delete("600000001", None).unwrap(), 1, "only its own SMS");
        second_history.replace_contacts(&[]).unwrap();
        second_history.clear().unwrap();
        drop(second_history);
        let first_history = History::open(&database, &device()).unwrap();
        assert_eq!(first_history.since(), "20261001T000000");
        let events = first_history.load(10).unwrap();
        assert!(matches!(events.as_slice(), [Out::Contacts { .. }, Out::Sms { .. }, Out::CallLog { .. }, Out::Read { .. }]), "untouched: {events:?}");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn clear_drops_flags_and_folded_purged() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "Déjà"), false).unwrap();
        history.database.execute("UPDATE messages SET hidden = 1", []).unwrap();
        history.purge_hidden().unwrap();
        let folded_text: String = history.database.query_row("SELECT folded FROM messages", [], |row| row.get(0)).unwrap();
        assert_eq!(folded_text, "", "erased text not searchable");
        history.database.execute("INSERT INTO convs (device, key, muted) VALUES (?1, '+33600000001', 1), ('66:77:88:99:AA:BB', 'x', 1)", [DEVICE]).unwrap();
        history.clear().unwrap();
        assert_eq!(count(&history.database, "convs"), 1, "other device kept");
    }

    /// History loaded at startup, replayed into a fresh state: unread up to the recorded read mark,
    /// only what is later stays unread.
    #[test]
    fn replayed_history_keeps_the_read_mark() {
        use crate::model::state::State;
        let sms = |timestamp: &str, text: &str| Sms { handle: "h".into(), address: "+33612345678".into(), timestamp: timestamp.into(), text: text.into(), ..Default::default() };
        let history = History::memory(&"00:11:22:33:44:55".parse().unwrap()).unwrap();
        assert!(history.add_sms(&sms("20261015T100000", "a"), false).unwrap());
        assert!(history.add_sms(&sms("20261015T100100", "a"), false).unwrap());
        assert!(history.add_local_sent("0612345678", "20261015T090000", "b").unwrap());
        history.add_call("0612345678", "20261015T110000", CallKind::Missed, 0).unwrap();
        history.mark_read("612345678", "20261015T120000").unwrap();
        assert!(history.add_sms(&sms("20261015T130000", "c"), false).unwrap());
        let mut state = State::default();
        history.load(10).unwrap().into_iter().for_each(|event| drop(state.apply(event)));
        assert_eq!(state.conversation("612345678").map(|conversation| conversation.unread), Some(1));
    }
}
