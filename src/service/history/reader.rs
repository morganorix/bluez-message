//! Slow reads on a second connection, away from the daemon loop: search, older pages, useless fetches.

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::core::support::timestamp;
use crate::model::phone::fold;
use crate::model::protocol::{Cursor, HITS_PAGE, Hit};
use crate::model::sms::{Sms, sms_peer};

use super::repair::is_cut_of;
use super::{History, Reader, SAME_SMS_SECS, since_key};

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
        let db = Connection::open_with_flags(&self.source, flags)?;
        db.busy_timeout(READ_BUSY)?;
        Ok(Reader { db, device: self.device.clone() })
    }
}

impl Reader {
    /// `true` if fetching from the iPhone the full text of `sms` (cut preview; `sent`: from the `sent`
    /// folder) is useless: older than the history start (it will not be kept), already held in full,
    /// or deleted and purged (empty marker). Same correspondent and direction, within [`SAME_SMS_SECS`].
    ///
    /// # Errors
    /// SQLite error.
    pub fn full_unneeded(&self, sms: &Sms, sent: bool) -> rusqlite::Result<bool> {
        let since: Option<String> = self.db.query_row("SELECT v FROM meta WHERE k = ?1", [since_key(&self.device)], |r| r.get(0)).optional()?;
        if since.is_some_and(|s| sms.timestamp < s) {
            return Ok(true);
        }
        let Some(t) = timestamp::secs(&sms.timestamp) else { return Ok(false) };
        let preview = &sms.text;
        let mut st = self.db.prepare_cached(
            "SELECT ts, text FROM messages WHERE device = ?1 AND number = ?2 AND outgoing = ?3 \
             AND ((length(text) > length(?4) AND substr(text, 1, length(?4)) = ?4) OR (hidden = 1 AND text = ''))",
        )?;
        let rows = st.query_map(params![self.device, sms_peer(sms, sent).0, sent, preview], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (at, text) = row?;
            if (text.is_empty() || is_cut_of(preview, &text)) && timestamp::secs(&at).is_some_and(|u| (u - t).abs() <= SAME_SMS_SECS) {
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
        let c = before.unwrap_or(&top);
        let st = self.db.prepare_cached(
            "SELECT id, key, number, ts, text, outgoing FROM messages WHERE device = ?1 AND hidden = 0 \
             AND folded LIKE ?2 ESCAPE '\\' AND (ts < ?3 OR (ts = ?3 AND id < ?4)) ORDER BY ts DESC, id DESC LIMIT ?5",
        )?;
        page(st, params![self.device, pattern, c.ts, c.id, page_limit(HITS_PAGE)], HITS_PAGE)
    }

    /// SMS of conversation `key` strictly before `before`, newest first, at most `limit`; deleted ones left out.
    /// Returns the page and the cursor of the following one, if any.
    ///
    /// # Errors
    /// SQLite error.
    pub fn older(&self, key: &str, before: &Cursor, limit: usize) -> rusqlite::Result<(Vec<Hit>, Option<Cursor>)> {
        let st = self.db.prepare_cached(
            "SELECT id, key, number, ts, text, outgoing FROM messages WHERE device = ?1 AND key = ?2 AND hidden = 0 \
             AND (ts < ?3 OR (ts = ?3 AND id < ?4)) ORDER BY ts DESC, id DESC LIMIT ?5",
        )?;
        page(st, params![self.device, key, before.ts, before.id, page_limit(limit)], limit)
    }
}

fn page_limit(n: usize) -> i64 {
    i64::try_from(n).map_or(i64::MAX, |n| n.saturating_add(1))
}

/// Rows `id, key, number, ts, text, outgoing` of `st`: the first `n`, and the cursor after them if more came.
fn page(mut st: rusqlite::CachedStatement<'_>, p: impl rusqlite::Params, n: usize) -> rusqlite::Result<(Vec<Hit>, Option<Cursor>)> {
    let mut items = st
        .query_map(p, |r| Ok(Hit { id: r.get(0)?, key: r.get(1)?, number: r.get(2)?, timestamp: r.get(3)?, text: r.get(4)?, outgoing: r.get(5)? }))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = items.len() > n;
    items.truncate(n);
    let next = more.then(|| items.last().map(Hit::cursor)).flatten();
    Ok((items, next))
}

/// `s` taken literally by `LIKE … ESCAPE '\'`.
fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    
    
    use std::os::unix::fs::PermissionsExt;
    
    
    
    
    
    
    
    
    use crate::model::protocol::{Cursor, HITS_PAGE, Hit};
    use crate::model::sms::SUBJECT_CAP;
    use crate::service::history::History;
    use crate::service::history::test_support::{cut, dev, sms, tmp};

    #[test]
    fn reader_knows_useless_fetches() {
        let mut h = History::memory(&dev()).unwrap();
        h.set_since("20261001T000000");
        let (short, full) = cut(SUBJECT_CAP);
        let at = |addr: &str, ts: &str| sms(addr, ts, &short);
        h.add_sms(&at("+33612345678", "20261015T100000"), false).unwrap();
        let r = h.reader().unwrap();
        assert!(!r.full_unneeded(&at("+33612345678", "20261015T100000"), false).unwrap(), "only the preview is stored");
        h.add_sms(&sms("+33612345678", "20261015T100000", &full), false).unwrap();
        assert!(r.full_unneeded(&at("+33612345678", "20261015T100001"), false).unwrap());
        assert!(!r.full_unneeded(&at("+33612345678", "20261015T100000"), true).unwrap(), "other direction");
        assert!(!r.full_unneeded(&at("+33612345678", "20261015T100100"), false).unwrap(), "other time");
        assert!(!r.full_unneeded(&at("+33700000000", "20261015T100000"), false).unwrap(), "same text from another correspondent");
        // Deleted then purged: the empty marker is enough, the SMS would not come back anyway.
        h.add_sms(&at("+33711111111", "20261015T120000"), false).unwrap();
        h.db.execute("UPDATE messages SET hidden = 1 WHERE number = '+33711111111'", []).unwrap();
        h.purge_hidden().unwrap();
        assert!(r.full_unneeded(&at("+33711111111", "20261015T120000"), false).unwrap(), "deleted and purged");
        h.set_since("20261016T000000");
        assert!(r.full_unneeded(&at("+33799999999", "20261015T130000"), false).unwrap(), "older than the history start");
    }

    #[test]
    fn a_long_read_does_not_block_the_writer() {
        let dir = tmp("wal");
        let mut h = History::open(&dir.join("history.db"), &dev()).unwrap();
        h.set_since("20261001T000000");
        h.db.busy_timeout(std::time::Duration::from_millis(100)).unwrap();
        let r = h.reader().unwrap();
        // Read transaction left open, as during an export.
        r.db.execute_batch("BEGIN").unwrap();
        let n: i64 = r.db.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        assert!(h.add_sms(&sms("+33600000001", "20261015T100000", "a"), false).unwrap());
        r.db.execute_batch("COMMIT").unwrap();
        let wal = dir.join("history.db-wal");
        assert_eq!(std::fs::metadata(&wal).unwrap().permissions().mode() & 0o777, 0o600);
        h.clear().unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0, "emptied by the purge");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn search_and_older_pages() {
        let dir = tmp("search");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("history.db");
        let h = History::open(&db, &dev()).unwrap();
        h.add_sms(&sms("+33600000001", "20261015T100000", "Bel été à Noël"), false).unwrap();
        h.add_sms(&sms("+33600000001", "20261015T100100", "100% sûr"), false).unwrap();
        h.add_sms(&sms("+33600000001", "20261015T100200", "a_b"), false).unwrap();
        h.add_sms(&sms("+33600000002", "20261015T100300", "ETE encore"), false).unwrap();
        let texts = |v: &[Hit]| v.iter().map(|x| x.text.clone()).collect::<Vec<_>>();
        let (v, next) = h.reader().unwrap().search("Éte", None).unwrap();
        assert_eq!(texts(&v), ["ETE encore", "Bel été à Noël"], "accents and case ignored, newest first");
        assert!(next.is_none());
        assert_eq!(v[1].key, "600000001");
        assert_eq!(texts(&h.reader().unwrap().search("%", None).unwrap().0), ["100% sûr"], "% taken literally");
        assert_eq!(texts(&h.reader().unwrap().search("_", None).unwrap().0), ["a_b"], "_ taken literally");
        assert!(h.reader().unwrap().search("\\", None).unwrap().0.is_empty());
        assert!(h.reader().unwrap().search("\u{301}\u{301}", None).unwrap().0.is_empty(), "nothing left once folded: no match-all");
        // Deleted messages and another device's history left out.
        let item = crate::model::protocol::Item { timestamp: "20261015T100300".into(), text: "ETE encore".into(), outgoing: false, call: false };
        h.delete("600000002", Some(&item)).unwrap();
        let other = History::open(&db, &"00:11:22:33:44:66".parse().unwrap()).unwrap();
        other.add_sms(&sms("+33600000001", "20261015T110000", "été ailleurs"), false).unwrap();
        assert_eq!(texts(&h.reader().unwrap().search("ete", None).unwrap().0), ["Bel été à Noël"]);
        // Pagination: 100 per page, the cursor resumes strictly after the last one, same-second rows kept.
        for i in 0..150 {
            h.add_sms(&sms("+33600000003", &format!("20261016T{:02}{:02}00", i / 60, i % 60), &format!("page {i}")), false).unwrap();
        }
        h.add_sms(&sms("+33600000004", "20261016T000000", "page bis"), false).unwrap();
        let (p1, next) = h.reader().unwrap().search("page", None).unwrap();
        assert_eq!(p1.len(), HITS_PAGE);
        let (p2, end) = h.reader().unwrap().search("page", next.as_ref()).unwrap();
        assert_eq!(p2.len(), 51);
        assert!(end.is_none());
        let mut all: Vec<_> = p1.iter().chain(&p2).map(|x| x.id).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 151, "no row lost nor repeated across pages");
        // Older: one conversation only, before the cursor.
        let (o, next) = h.reader().unwrap().older("600000003", &Cursor::after("20261016T000500"), 3).unwrap();
        assert_eq!(texts(&o), ["page 5", "page 4", "page 3"], "same timestamp as the cursor included");
        let (o, end) = h.reader().unwrap().older("600000003", next.as_ref().unwrap(), 3).unwrap();
        assert_eq!(texts(&o), ["page 2", "page 1", "page 0"]);
        assert!(end.is_none());
        drop((h, other));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
