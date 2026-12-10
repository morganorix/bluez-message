//! Slow reads on a second connection, away from the daemon loop: search, older pages, useless fetches.

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::core::support::timestamp;
use crate::model::phone::fold;
use crate::model::protocol::{Cursor, HITS_PAGE, Hit};
use crate::model::sms::{Sms, sms_peer};

use super::repair::is_cut_of;
use super::{History, Reader, SAME_SMS_SECONDS, since_key};

/// Longest wait of a [`Reader`] for a write in progress.
const READ_BUSY: std::time::Duration = std::time::Duration::from_secs(5);

impl History {
    /// Second, read-only connection on the same database, for the slow reads (search, pages, export)
    /// done away from the writer. Waits up to [`READ_BUSY`] for a write in progress.
    ///
    /// # Errors
    /// Database cannot be opened.
    pub fn reader(&self) -> crate::core::error::Result<Reader> {
        let mut flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        if self.path.is_none() {
            flags |= OpenFlags::SQLITE_OPEN_URI;
        }
        let database = Connection::open_with_flags(&self.source, flags)?;
        database.busy_timeout(READ_BUSY)?;
        Ok(Reader { database, device: self.device.clone() })
    }
}

impl Reader {
    /// `true` if fetching from the iPhone the full text of `sms` (cut preview; `sent`: from the `sent`
    /// folder) is useless: older than the history start (it will not be kept), already held in full,
    /// or deleted and purged (empty marker). Same correspondent and direction, within [`SAME_SMS_SECONDS`].
    ///
    /// # Errors
    /// SQLite error.
    pub fn full_unneeded(&self, sms: &Sms, sent: bool) -> rusqlite::Result<bool> {
        let since: Option<String> = self.database.query_row("SELECT v FROM meta WHERE k = ?1", [since_key(&self.device)], |row| row.get(0)).optional()?;
        if since.is_some_and(|oldest| sms.timestamp < oldest) {
            return Ok(true);
        }
        let Some(sent_at) = timestamp::seconds(&sms.timestamp) else { return Ok(false) };
        let preview = &sms.text;
        let mut statement = self.database.prepare_cached(
            "SELECT ts, text FROM messages WHERE device = ?1 AND number = ?2 AND outgoing = ?3 \
             AND ((length(text) > length(?4) AND substr(text, 1, length(?4)) = ?4) OR (hidden = 1 AND text = ''))",
        )?;
        let rows = statement.query_map(params![self.device, sms_peer(sms, sent).0, sent, preview], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        for row in rows {
            let (at, text) = row?;
            if (text.is_empty() || is_cut_of(preview, &text)) && timestamp::seconds(&at).is_some_and(|other_at| (other_at - sent_at).abs() <= SAME_SMS_SECONDS) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// SMS of the active device whose text contains `query` (accents and case ignored, see [`fold`]),
    /// newest first, at most [`HITS_PAGE`] strictly before `before`; deleted ones left out.
    /// Returns the page and the cursor of the following one, if any.
    ///
    /// # Errors
    /// SQLite error.
    pub fn search(&self, query: &str, before: Option<&Cursor>) -> rusqlite::Result<(Vec<Hit>, Option<Cursor>)> {
        let folded = fold(crate::model::phone::clean(query, false).trim());
        // Only combining marks: an empty pattern would match every message.
        if folded.is_empty() {
            return Ok((vec![], None));
        }
        let pattern = format!("%{}%", like_escape(&folded));
        let top = Cursor::after("99991231T235959");
        let cursor = before.unwrap_or(&top);
        let statement = self.database.prepare_cached(
            "SELECT id, key, number, ts, text, outgoing FROM messages WHERE device = ?1 AND hidden = 0 \
             AND folded LIKE ?2 ESCAPE '\\' AND (ts < ?3 OR (ts = ?3 AND id < ?4)) ORDER BY ts DESC, id DESC LIMIT ?5",
        )?;
        page(statement, params![self.device, pattern, cursor.timestamp, cursor.id, page_limit(HITS_PAGE)], HITS_PAGE)
    }

    /// SMS of conversation `key` strictly before `before`, newest first, at most `limit`; deleted ones left out.
    /// Returns the page and the cursor of the following one, if any.
    ///
    /// # Errors
    /// SQLite error.
    pub fn older(&self, key: &str, before: &Cursor, limit: usize) -> rusqlite::Result<(Vec<Hit>, Option<Cursor>)> {
        let statement = self.database.prepare_cached(
            "SELECT id, key, number, ts, text, outgoing FROM messages WHERE device = ?1 AND key = ?2 AND hidden = 0 \
             AND (ts < ?3 OR (ts = ?3 AND id < ?4)) ORDER BY ts DESC, id DESC LIMIT ?5",
        )?;
        page(statement, params![self.device, key, before.timestamp, before.id, page_limit(limit)], limit)
    }
}

/// `LIMIT` of a page of `limit`: one more row tells whether a following page exists.
fn page_limit(limit: usize) -> i64 {
    i64::try_from(limit).map_or(i64::MAX, |limit| limit.saturating_add(1))
}

/// Rows `id, key, number, ts, text, outgoing` of `statement`: the first `limit`, and the cursor after them if more came.
fn page(mut statement: rusqlite::CachedStatement<'_>, parameters: impl rusqlite::Params, limit: usize) -> rusqlite::Result<(Vec<Hit>, Option<Cursor>)> {
    let mut items = statement
        .query_map(parameters, |row| Ok(Hit { id: row.get(0)?, key: row.get(1)?, number: row.get(2)?, timestamp: row.get(3)?, text: row.get(4)?, outgoing: row.get(5)? }))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = more.then(|| items.last().map(Hit::cursor)).flatten();
    Ok((items, next))
}

/// `text` taken literally by `LIKE … ESCAPE '\'`.
fn like_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

#[cfg(test)]
mod tests {
    
    
    use std::os::unix::fs::PermissionsExt;
    
    
    
    
    
    
    
    
    use crate::model::protocol::{Cursor, HITS_PAGE, Hit};
    use crate::model::sms::SUBJECT_CAP;
    use crate::service::history::History;
    use crate::service::history::test_support::{cut, device, sms, temporary};

    #[test]
    fn reader_knows_useless_fetches() {
        let mut history = History::memory(&device()).unwrap();
        history.set_since("20261001T000000");
        let (short, full) = cut(SUBJECT_CAP);
        let at = |address: &str, timestamp: &str| sms(address, timestamp, &short);
        history.add_sms(&at("+33612345678", "20261015T100000"), false).unwrap();
        let reader = history.reader().unwrap();
        assert!(!reader.full_unneeded(&at("+33612345678", "20261015T100000"), false).unwrap(), "only the preview is stored");
        history.add_sms(&sms("+33612345678", "20261015T100000", &full), false).unwrap();
        assert!(reader.full_unneeded(&at("+33612345678", "20261015T100001"), false).unwrap());
        assert!(!reader.full_unneeded(&at("+33612345678", "20261015T100000"), true).unwrap(), "other direction");
        assert!(!reader.full_unneeded(&at("+33612345678", "20261015T100100"), false).unwrap(), "other time");
        assert!(!reader.full_unneeded(&at("+33700000000", "20261015T100000"), false).unwrap(), "same text from another correspondent");
        // Deleted then purged: the empty marker is enough, the SMS would not come back anyway.
        history.add_sms(&at("+33711111111", "20261015T120000"), false).unwrap();
        history.database.execute("UPDATE messages SET hidden = 1 WHERE number = '+33711111111'", []).unwrap();
        history.purge_hidden().unwrap();
        assert!(reader.full_unneeded(&at("+33711111111", "20261015T120000"), false).unwrap(), "deleted and purged");
        history.set_since("20261016T000000");
        assert!(reader.full_unneeded(&at("+33799999999", "20261015T130000"), false).unwrap(), "older than the history start");
    }

    #[test]
    fn a_long_read_does_not_block_the_writer() {
        let directory = temporary("wal");
        let mut history = History::open(&directory.join("history.db"), &device()).unwrap();
        history.set_since("20261001T000000");
        history.database.busy_timeout(std::time::Duration::from_millis(100)).unwrap();
        let reader = history.reader().unwrap();
        // Read transaction left open, as during an export.
        reader.database.execute_batch("BEGIN").unwrap();
        let count: i64 = reader.database.query_row("SELECT count(*) FROM messages", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0);
        assert!(history.add_sms(&sms("+33600000001", "20261015T100000", "a"), false).unwrap());
        reader.database.execute_batch("COMMIT").unwrap();
        let wal = directory.join("history.db-wal");
        assert_eq!(std::fs::metadata(&wal).unwrap().permissions().mode() & 0o777, 0o600);
        history.clear().unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0, "emptied by the purge");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn search_and_older_pages() {
        let directory = temporary("search");
        std::fs::create_dir_all(&directory).unwrap();
        let database = directory.join("history.db");
        let history = History::open(&database, &device()).unwrap();
        history.add_sms(&sms("+33600000001", "20261015T100000", "Bel été à Noël"), false).unwrap();
        history.add_sms(&sms("+33600000001", "20261015T100100", "100% sûr"), false).unwrap();
        history.add_sms(&sms("+33600000001", "20261015T100200", "a_b"), false).unwrap();
        history.add_sms(&sms("+33600000002", "20261015T100300", "ETE encore"), false).unwrap();
        let texts = |hits: &[Hit]| hits.iter().map(|hit| hit.text.clone()).collect::<Vec<_>>();
        let (hits, next) = history.reader().unwrap().search("Éte", None).unwrap();
        assert_eq!(texts(&hits), ["ETE encore", "Bel été à Noël"], "accents and case ignored, newest first");
        assert!(next.is_none());
        assert_eq!(hits[1].key, "600000001");
        assert_eq!(texts(&history.reader().unwrap().search("%", None).unwrap().0), ["100% sûr"], "% taken literally");
        assert_eq!(texts(&history.reader().unwrap().search("_", None).unwrap().0), ["a_b"], "_ taken literally");
        assert!(history.reader().unwrap().search("\\", None).unwrap().0.is_empty());
        assert!(history.reader().unwrap().search("\u{301}\u{301}", None).unwrap().0.is_empty(), "nothing left once folded: no match-all");
        // Deleted messages and another device's history left out.
        let item = crate::model::protocol::Item { timestamp: "20261015T100300".into(), text: "ETE encore".into(), outgoing: false, call: false };
        history.delete("600000002", Some(&item)).unwrap();
        let other = History::open(&database, &"00:11:22:33:44:66".parse().unwrap()).unwrap();
        other.add_sms(&sms("+33600000001", "20261015T110000", "été ailleurs"), false).unwrap();
        assert_eq!(texts(&history.reader().unwrap().search("ete", None).unwrap().0), ["Bel été à Noël"]);
        // Pagination: 100 per page, the cursor resumes strictly after the last one, same-second rows kept.
        for i in 0..150 {
            history.add_sms(&sms("+33600000003", &format!("20261016T{:02}{:02}00", i / 60, i % 60), &format!("page {i}")), false).unwrap();
        }
        history.add_sms(&sms("+33600000004", "20261016T000000", "page bis"), false).unwrap();
        let (p1, next) = history.reader().unwrap().search("page", None).unwrap();
        assert_eq!(p1.len(), HITS_PAGE);
        let (p2, end) = history.reader().unwrap().search("page", next.as_ref()).unwrap();
        assert_eq!(p2.len(), 51);
        assert!(end.is_none());
        let mut all: Vec<_> = p1.iter().chain(&p2).map(|hit| hit.id).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 151, "no row lost nor repeated across pages");
        // Older: one conversation only, before the cursor.
        let (older_hits, next) = history.reader().unwrap().older("600000003", &Cursor::after("20261016T000500"), 3).unwrap();
        assert_eq!(texts(&older_hits), ["page 5", "page 4", "page 3"], "same timestamp as the cursor included");
        let (older_hits, end) = history.reader().unwrap().older("600000003", next.as_ref().unwrap(), 3).unwrap();
        assert_eq!(texts(&older_hits), ["page 2", "page 1", "page 0"]);
        assert!(end.is_none());
        drop((history, other));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
