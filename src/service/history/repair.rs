//! One-time repair of sends recorded twice (full local text, then the cut text returned by the phone).

use std::path::Path;

use rusqlite::{Connection, params};

use crate::core::support::timestamp;
use crate::model::phone::fold;
use crate::model::sms::{CUT_MINIMUM, SENT_ECHO_SECONDS, SUBJECT_CAP};

use super::schema::backup;
use super::store::as_phone;

/// `meta` key set once [`repair_cut_echoes`] has run: the repair is done once per database.
pub(super) const CUT_REPAIRED: &str = "repaired:cut-echoes";

/// Copy made before merging sends recorded twice (full local text + cut return), see [`repair_cut_echoes`].
pub(super) const CUT_BAK: &str = ".tronques.bak";

/// `true` if `cut` can be the MAP preview of `full`: [`CUT_MINIMUM`] to [`SUBJECT_CAP`] bytes, and a
/// strict start of `full`.
pub(super) fn is_cut_of(cut: &str, full: &str) -> bool {
    (CUT_MINIMUM..=SUBJECT_CAP).contains(&cut.len()) && full.len() > cut.len() && full.starts_with(cut)
}

/// Sends recorded twice by older versions: the full local send (`local = 1`) and its return from
/// the `sent` folder cut to the preview, within [`SENT_ECHO_SECONDS`]. The phone row takes the full text
/// and the local one goes. The database is copied to `<file>.tronques.bak` first, only if there is
/// something to repair (removed at the next successful start); running it again changes nothing. Run once
/// per database ([`CUT_REPAIRED`]). Returns `true` if something was repaired (copy made).
pub(super) fn repair_cut_echoes(database: &mut Connection, path: Option<&Path>) -> crate::core::error::Result<bool> {
    let mut pairs: Vec<(i64, i64, String, bool)> = vec![];
    {
        let mut statement = database.prepare(
            "SELECT l.id, l.ts, l.text, p.id, p.ts, p.text, l.hidden FROM messages l JOIN messages p \
             ON p.device = l.device AND p.key = l.key AND p.outgoing = 1 AND p.local = 0 \
             WHERE l.outgoing = 1 AND l.local = 1 ORDER BY l.id, p.id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, bool>(6)?,
            ))
        })?;
        for row in rows {
            let (local, lts, full, phone, pts, cut, hidden) = row?;
            let close = timestamp::seconds(&lts).zip(timestamp::seconds(&pts)).is_some_and(|(local_at, phone_at)| (local_at - phone_at).abs() <= SENT_ECHO_SECONDS);
            if close && is_cut_of(&cut, &as_phone(&full)) && !pairs.iter().any(|&(local_id, phone_id, _, _)| local_id == local || phone_id == phone) {
                pairs.push((local, phone, full, hidden));
            }
        }
    }
    if pairs.is_empty() {
        return Ok(false);
    }
    backup(database, path, CUT_BAK)?;
    let tx = database.transaction()?;
    for (local, phone, full, hidden) in &pairs {
        // Visible if either copy was (the user may have deleted only one of the two bubbles).
        tx.execute("UPDATE OR IGNORE messages SET text = ?2, folded = ?3, hidden = min(hidden, ?4) WHERE id = ?1", params![phone, full, fold(full), hidden])?;
        tx.execute("DELETE FROM messages WHERE id = ?1", [local])?;
    }
    tx.commit()?;
    tracing::info!(merged = pairs.len(), "history: sends recorded twice merged");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    
    
    
    
    
    
    
    
    
    
    
    use crate::model::sms::SUBJECT_CAP;
    use crate::service::history::History;
    use crate::service::history::schema::backup_path;
    use crate::service::history::test_support::{cut, device, temporary, visible};

    #[test]
    fn repairs_existing_cut_echoes() {
        let directory = temporary("cut-echoes");
        let path = directory.join("history.db");
        let (short, full) = cut(SUBJECT_CAP);
        {
            let history = History::open(&path, &device()).unwrap();
            // State left by the previous version: full local send + cut return one second later.
            history.insert_message("+33612345678", "20261015T100000", &full, true, true).unwrap();
            history.insert_message("+33612345678", "20261015T100001", &short, true, false).unwrap();
            // Not a pair: return too late, and a local send whose return never came.
            history.insert_message("+33700000000", "20261015T100000", &full, true, true).unwrap();
            history.insert_message("+33700000000", "20261015T110000", &short, true, false).unwrap();
            // Pair whose cut bubble was deleted by the user, the full one kept: stays visible.
            history.insert_message("+33711111111", "20261015T100000", &full, true, true).unwrap();
            history.insert_message("+33711111111", "20261015T100001", &short, true, false).unwrap();
            history.database.execute("UPDATE messages SET hidden = 1 WHERE number = '+33711111111' AND local = 0", []).unwrap();
            // Database of a version that did not repair.
            history.database.execute("DELETE FROM meta WHERE k = ?1", [CUT_REPAIRED]).unwrap();
        }
        let bak = backup_path(Some(&path), CUT_BAK).unwrap();
        let _ = std::fs::remove_file(&bak);
        let history = History::open(&path, &device()).unwrap();
        let rows = visible(&history);
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert!(rows.contains(&("20261015T100001".to_owned(), full.clone(), true, false)), "pair merged into the phone row");
        assert_eq!(rows.iter().filter(|row| row.1 == full && !row.3).count(), 2, "deleted copy: the merged message stays visible");
        assert!(bak.exists(), "copy made before the repair");
        history.database.execute("DELETE FROM meta WHERE k = ?1", [CUT_REPAIRED]).unwrap();
        drop(history);
        let _ = std::fs::remove_file(&bak);
        let history = History::open(&path, &device()).unwrap();
        assert_eq!(visible(&history).len(), 4, "idempotent");
        assert!(!bak.exists(), "no copy when there is nothing to repair");
        drop(history);
        // Copy present: clearing the history removes it too (it holds SMS). Written after the
        // start, which would remove it itself.
        let mut history = History::open(&path, &device()).unwrap();
        std::fs::write(&bak, b"x").unwrap();
        history.clear().unwrap();
        assert!(!bak.exists(), "copy removed by clear");
        let _ = std::fs::remove_dir_all(&directory);
    }
}
