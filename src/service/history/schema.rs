//! Database schema: the migrations from v1 to the current version, and the copies made before them.

use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction, params};

use crate::model::phone::fold;

use super::repair::CUT_BAK;
use super::{KEYS_BAK, since_key};

/// Single-device schema (v1 to v3): starting point of [`MIGRATIONS`].
const SCHEMA_V3: &str = "
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY, key TEXT NOT NULL, number TEXT NOT NULL, ts TEXT NOT NULL,
    text TEXT NOT NULL, outgoing INTEGER NOT NULL, local INTEGER NOT NULL DEFAULT 0,
    hidden INTEGER NOT NULL DEFAULT 0, UNIQUE (key, ts, outgoing, text));
CREATE INDEX IF NOT EXISTS messages_ts ON messages (ts);
CREATE TABLE IF NOT EXISTS calls (
    id INTEGER PRIMARY KEY, key TEXT NOT NULL, number TEXT NOT NULL, ts TEXT NOT NULL,
    kind TEXT NOT NULL, secs INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS calls_ts ON calls (ts);
CREATE TABLE IF NOT EXISTS contacts (key TEXT PRIMARY KEY, number TEXT NOT NULL, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS reads (key TEXT PRIMARY KEY, until TEXT NOT NULL);
";

/// v4 tables, created next to the v3 ones then renamed (SQLite cannot change a constraint).
/// The unique constraints also index the lookups by device and correspondent.
const SCHEMA_V4: &str = "
CREATE TABLE messages_new (
    id INTEGER PRIMARY KEY, device TEXT NOT NULL, key TEXT NOT NULL, number TEXT NOT NULL, ts TEXT NOT NULL,
    text TEXT NOT NULL, outgoing INTEGER NOT NULL, local INTEGER NOT NULL DEFAULT 0,
    hidden INTEGER NOT NULL DEFAULT 0, UNIQUE (device, key, ts, outgoing, text));
CREATE TABLE calls_new (
    id INTEGER PRIMARY KEY, device TEXT NOT NULL, key TEXT NOT NULL, number TEXT NOT NULL, ts TEXT NOT NULL,
    kind TEXT NOT NULL, secs INTEGER NOT NULL, UNIQUE (device, key, ts, kind));
CREATE TABLE contacts_new (
    device TEXT NOT NULL, key TEXT NOT NULL, number TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (device, key));
CREATE TABLE reads_new (device TEXT NOT NULL, key TEXT NOT NULL, until TEXT NOT NULL, PRIMARY KEY (device, key));
";

/// Step `i` brings the database from `user_version` `i` to `i + 1`, in its own transaction.
type Migration = fn(&Transaction<'_>, &str) -> rusqlite::Result<()>;

pub(super) const MIGRATIONS: [Migration; 5] = [v1_base, v2_reads, v3_hidden, v4_device, v5_conversations];

/// Index in [`MIGRATIONS`] of the step to v4, preceded by a copy to [`V3_BAK`].
pub(super) const TO_V4: usize = 3;

/// Index in [`MIGRATIONS`] of the step to v5, preceded by a copy to [`V4_BAK`].
pub(super) const TO_V5: usize = 4;

/// Copy made before the migration to v4 (one row per device).
pub(super) const V3_BAK: &str = ".v3.bak";

/// Copy made before the migration to v5 (searchable text, conversation flags).
pub(super) const V4_BAK: &str = ".v4.bak";

/// Neither SMS nor calls, whatever the device.
pub(super) fn is_empty(database: &Connection) -> rusqlite::Result<bool> {
    database.query_row("SELECT NOT EXISTS (SELECT 1 FROM messages) AND NOT EXISTS (SELECT 1 FROM calls)", [], |row| row.get(0))
}

/// `<file><suffix>`; `None` in memory.
pub(super) fn backup_path(path: Option<&Path>, suffix: &str) -> Option<PathBuf> {
    let mut bak = path?.as_os_str().to_owned();
    bak.push(suffix);
    Some(PathBuf::from(bak))
}

/// Copy of a non-empty database to `<file><suffix>` (0600), if there is none yet.
pub(super) fn backup(database: &Connection, path: Option<&Path>, suffix: &str) -> crate::core::error::Result<()> {
    let Some(bak) = backup_path(path, suffix) else { return Ok(()) };
    if is_empty(database)? || bak.exists() {
        return Ok(());
    }
    // Created empty as 0600 first: `VACUUM INTO` would follow the umask.
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&bak)?;
    let copy = || -> crate::core::error::Result<()> {
        let to = bak.to_str().ok_or_else(|| std::io::Error::other("non UTF-8 path"))?;
        database.execute("VACUUM INTO ?1", [to])?;
        Ok(())
    };
    let done = copy();
    if done.is_err()
        && let Err(error) = std::fs::remove_file(&bak)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("partial history backup not removed: {error}");
    }
    done
}

#[cfg(test)]
thread_local! {
    /// Tests that inspect a copy keep it ([`keep_backups`]).
    static KEEP_BACKUPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test only: this thread's copies stay after a successful operation, so the test can read them.
#[cfg(test)]
pub(super) fn keep_backups() {
    KEEP_BACKUPS.with(|keep| keep.set(true));
}

/// Removes every copy of the database (they hold SMS in clear, including deleted or expired ones).
pub(super) fn remove_backups(path: Option<&Path>) {
    for suffix in [KEYS_BAK, V3_BAK, V4_BAK, CUT_BAK] {
        if let Some(bak) = backup_path(path, suffix)
            && let Err(error) = std::fs::remove_file(&bak)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("history backup not removed: {error}");
        }
    }
}

/// After a successful migration, repair or rekey: the copies are removed once the database passes
/// `PRAGMA quick_check` (otherwise they stay, for a manual recovery).
pub(super) fn drop_backups_if_sound(database: &Connection, path: Option<&Path>) -> rusqlite::Result<()> {
    #[cfg(test)]
    if KEEP_BACKUPS.with(std::cell::Cell::get) {
        return Ok(());
    }
    let check: String = database.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check == "ok" {
        remove_backups(path);
    } else {
        tracing::warn!("history check failed ({check}): backups kept");
    }
    Ok(())
}

/// `table` comes from a constant: it is bound anyway.
fn has_column(database: &Connection, table: &str, name: &str) -> rusqlite::Result<bool> {
    database.query_row("SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2", [table, name], |row| row.get(0))
}

/// v1: base tables; a database created before the `local` column gets it.
fn v1_base(tx: &Transaction<'_>, _: &str) -> rusqlite::Result<()> {
    tx.execute_batch(SCHEMA_V3)?;
    if !has_column(tx, "messages", "local")? {
        tx.execute("ALTER TABLE messages ADD COLUMN local INTEGER NOT NULL DEFAULT 0", [])?;
    }
    Ok(())
}

/// v2: before, everything was replayed as read; existing items are marked read up to their last item.
fn v2_reads(tx: &Transaction<'_>, _: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO reads (key, until) SELECT key, max(ts) FROM \
         (SELECT key, ts FROM messages UNION ALL SELECT key, ts FROM calls) GROUP BY key",
        [],
    )?;
    Ok(())
}

/// v3: a deleted SMS stays in the database, hidden, so that a new MAP listing does not bring it back.
fn v3_hidden(tx: &Transaction<'_>, _: &str) -> rusqlite::Result<()> {
    if !has_column(tx, "messages", "hidden")? {
        tx.execute("ALTER TABLE messages ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0", [])?;
    }
    Ok(())
}

/// v4: one history per device; the existing rows and history start go to `device` (the one configured).
/// Calls recorded twice (same correspondent, second and kind) are kept once.
/// A v4 base set back to v3 by an older release (which also re-adds `since`) only gets its history start fixed.
fn v4_device(tx: &Transaction<'_>, device: &str) -> rusqlite::Result<()> {
    if !has_column(tx, "messages", "device")? {
        copy_to_v4(tx, device)?;
    }
    tx.execute("UPDATE OR IGNORE meta SET k = ?1 WHERE k = 'since'", [since_key(device)])?;
    tx.execute("DELETE FROM meta WHERE k = 'since'", [])?;
    Ok(())
}

/// v5: searchable text (lowercase without accents, see [`fold`]) and per-conversation flags (mute, archive).
/// A v5 base set back by an older release only gets the rows it added without `folded` filled.
fn v5_conversations(tx: &Transaction<'_>, _: &str) -> rusqlite::Result<()> {
    if !has_column(tx, "messages", "folded")? {
        tx.execute("ALTER TABLE messages ADD COLUMN folded TEXT NOT NULL DEFAULT ''", [])?;
    }
    let rows: Vec<(i64, String)> =
        tx.prepare("SELECT id, text FROM messages WHERE folded = '' AND text <> ''")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut set = tx.prepare("UPDATE messages SET folded = ?2 WHERE id = ?1")?;
    for (id, text) in rows {
        set.execute(params![id, fold(&text)])?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS convs (
            device TEXT NOT NULL, key TEXT NOT NULL, muted INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (device, key));",
    )
}

fn copy_to_v4(tx: &Transaction<'_>, device: &str) -> rusqlite::Result<()> {
    tx.execute_batch(SCHEMA_V4)?;
    tx.execute(
        "INSERT INTO messages_new (id, device, key, number, ts, text, outgoing, local, hidden) \
         SELECT id, ?1, key, number, ts, text, outgoing, local, hidden FROM messages",
        [device],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO calls_new (id, device, key, number, ts, kind, secs) \
         SELECT id, ?1, key, number, ts, kind, secs FROM calls ORDER BY id",
        [device],
    )?;
    tx.execute("INSERT INTO contacts_new (device, key, number, name) SELECT ?1, key, number, name FROM contacts", [device])?;
    tx.execute("INSERT INTO reads_new (device, key, until) SELECT ?1, key, until FROM reads", [device])?;
    tx.execute_batch(
        "DROP TABLE messages; DROP TABLE calls; DROP TABLE contacts; DROP TABLE reads;
         ALTER TABLE messages_new RENAME TO messages; ALTER TABLE calls_new RENAME TO calls;
         ALTER TABLE contacts_new RENAME TO contacts; ALTER TABLE reads_new RENAME TO reads;
         CREATE INDEX messages_ts ON messages (device, ts); CREATE INDEX calls_ts ON calls (device, ts);",
    )

}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    
    
    use rusqlite::Connection;
    
    
    
    
    
    use crate::model::protocol::{CallKind, Out};
    use crate::service::history::History;
    use crate::service::history::test_support::{DEVICE, count, device, sms, temporary};

    #[test]
    fn migrates_v3_to_v4() {
        // Reads the copy below: kept after success for this test only.
        keep_backups();
        let directory = temporary("v3");
        std::fs::create_dir_all(&directory).unwrap();
        let database = directory.join("history.db");
        {
            let connection = Connection::open(&database).unwrap();
            connection.execute_batch(SCHEMA_V3).unwrap();
            connection.execute_batch(
                "INSERT INTO meta (k, v) VALUES ('since', '20261001T000000'), ('key_home', 'v1:FR');
                 INSERT INTO messages (key, number, ts, text, outgoing) VALUES ('+33600000001', '0600000001', '20261015T100000', 'a', 0);
                 INSERT INTO calls (key, number, ts, kind, secs) VALUES ('+33600000001', '0600000001', '20261015T110000', 'missed', 0);
                 INSERT INTO calls (key, number, ts, kind, secs) VALUES ('+33600000001', '0600000001', '20261015T110000', 'missed', 0);
                 INSERT INTO contacts (key, number, name) VALUES ('+33600000001', '0600000001', 'Bob');
                 INSERT INTO reads (key, until) VALUES ('+33600000001', '20261015T100000');
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }
        let history = History::open(&database, &device()).unwrap();
        assert_eq!(history.since(), "20261001T000000", "history start kept");
        let version: i64 = history.database.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, 5);
        for table in ["messages", "calls", "contacts", "reads"] {
            let devices: Vec<String> =
                history.database.prepare(&format!("SELECT DISTINCT device FROM {table}")).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
            assert_eq!(devices, [DEVICE], "{table}");
        }
        let calls: i64 = history.database.query_row("SELECT count(*) FROM calls", [], |row| row.get(0)).unwrap();
        assert_eq!(calls, 1, "duplicate call merged");
        assert!(history.load(10).unwrap().contains(&Out::Read { key: "+33600000001".into(), until: "20261015T100000".into() }));
        let bak = directory.join("history.db.v3.bak");
        assert_eq!(std::fs::metadata(&bak).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!has_column(&Connection::open(&bak).unwrap(), "messages", "device").unwrap(), "copy taken before the migration");
        drop(history);
        let history = History::open(&database, &device()).unwrap();
        assert_eq!(history.load(10).unwrap().iter().filter(|event| matches!(event, Out::Sms { .. })).count(), 1, "reopening changes nothing");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn v4_set_back_to_v3_by_older_release() {
        let directory = temporary("v3back");
        let database = directory.join("history.db");
        {
            let mut history = History::open(&database, &device()).unwrap();
            history.set_since("20261001T000000");
            history.add_call("+33600000001", "20261015T110000", CallKind::Missed, 0).unwrap();
        }
        // What v0.1.5 does on start: user_version 3 and a fresh 'since'.
        Connection::open(&database)
            .unwrap()
            .execute_batch("PRAGMA user_version = 3; INSERT OR IGNORE INTO meta (k, v) VALUES ('since', '20261018T000000');")
            .unwrap();
        let history = History::open(&database, &device()).unwrap();
        assert_eq!(history.since(), "20261001T000000", "history start kept");
        let version: i64 = history.database.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, 5);
        let stale: i64 = history.database.query_row("SELECT count(*) FROM meta WHERE k = 'since'", [], |row| row.get(0)).unwrap();
        assert_eq!(stale, 0);
        assert_eq!(history.load(10).unwrap().iter().filter(|event| matches!(event, Out::CallLog { .. })).count(), 1);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn migrates_v4_to_v5() {
        // Reads the copy below: kept after success for this test only.
        keep_backups();
        let directory = temporary("v4");
        let database = directory.join("history.db");
        {
            let mut history = History::open(&database, &device()).unwrap();
            history.set_since("20261001T000000");
            history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "Été à l'Île"), false).unwrap();
            history.add_sms(&sms("06 00 00 00 01", "20261015T100100", "ok"), false).unwrap();
            history.add_call("06 00 00 00 01", "20261015T110000", CallKind::Missed, 0).unwrap();
            history.mark_read("+33600000001", "20261015T100000").unwrap();
            history.database.execute_batch("ALTER TABLE messages DROP COLUMN folded; DROP TABLE convs; PRAGMA user_version = 4;").unwrap();
        }
        let history = History::open(&database, &device()).unwrap();
        let version: i64 = history.database.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, 5);
        let folded: Vec<String> = history.database.prepare("SELECT folded FROM messages ORDER BY ts").unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(folded, ["ete a l'ile", "ok"]);
        assert_eq!([count(&history.database, "messages"), count(&history.database, "calls"), count(&history.database, "reads"), count(&history.database, "convs")], [2, 1, 1, 0]);
        let ok: String = history.database.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(ok, "ok");
        let bak = directory.join("history.db.v4.bak");
        assert_eq!(std::fs::metadata(&bak).unwrap().permissions().mode() & 0o777, 0o600);
        let old: i64 = Connection::open(&bak).unwrap().pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(old, 4, "copy taken before the migration");
        // New SMS: folded on insert.
        history.add_sms(&sms("06 00 00 00 01", "20261015T100200", "ÇA"), false).unwrap();
        let last: String = history.database.query_row("SELECT folded FROM messages ORDER BY ts DESC LIMIT 1", [], |row| row.get(0)).unwrap();
        assert_eq!(last, "ca");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn v5_set_back_by_older_release() {
        let directory = temporary("v5back");
        let database = directory.join("history.db");
        {
            let mut history = History::open(&database, &device()).unwrap();
            history.set_since("20261001T000000");
            history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "Déjà"), false).unwrap();
            history.database.execute("INSERT INTO convs (device, key, muted) VALUES (?1, '+33600000001', 1)", [DEVICE]).unwrap();
            // Older release: writes without `folded` and resets the version.
            history.database.execute_batch(
                "INSERT INTO messages (device, key, number, ts, text, outgoing) VALUES ('00:11:22:33:44:55', '+33600000001', '0600000001', '20261015T100100', 'Où', 0);
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }
        let history = History::open(&database, &device()).unwrap();
        let folded: Vec<String> = history.database.prepare("SELECT folded FROM messages ORDER BY ts").unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(folded, ["deja", "ou"]);
        assert_eq!(count(&history.database, "convs"), 1, "flags kept");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// Database at v4 with one SMS (what [`migrates_v4_to_v5`] starts from).
    fn v4_database(directory: &Path) -> PathBuf {
        let database = directory.join("history.db");
        let mut history = History::open(&database, &device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("06 00 00 00 01", "20261015T100000", "a"), false).unwrap();
        history.database.execute_batch("ALTER TABLE messages DROP COLUMN folded; DROP TABLE convs; PRAGMA user_version = 4;").unwrap();
        database
    }

    #[test]
    fn backups_removed_after_successful_open() {
        let directory = temporary("bak-drop");
        let database = v4_database(&directory);
        // Copy left by an older version (repair of cut sends): removed on the next start too.
        let old = backup_path(Some(&database), CUT_BAK).unwrap();
        std::fs::write(&old, b"x").unwrap();
        let history = History::open(&database, &device()).unwrap();
        let version: i64 = history.database.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, 5, "migrated");
        assert!(!directory.join("history.db.v4.bak").exists(), "copy of the migration removed");
        assert!(!old.exists(), "older copy removed");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn backup_kept_when_migration_fails() {
        let directory = temporary("bak-fail");
        let database = v4_database(&directory);
        // The v5 step rewrites `folded`: this trigger makes it fail after the copy.
        Connection::open(&database).unwrap().execute_batch("CREATE TRIGGER boom BEFORE UPDATE ON messages BEGIN SELECT RAISE(ABORT, 'boom'); END;").unwrap();
        assert!(History::open(&database, &device()).is_err(), "migration failed");
        let bak = directory.join("history.db.v4.bak");
        let old: i64 = Connection::open(&bak).unwrap().pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(old, 4, "copy kept for recovery");
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
