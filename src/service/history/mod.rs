//! Local history (SQLite) kept by the daemon: SMS and calls received since a device was first used,
//! iPhone contacts. Older SMS left on the phone are not imported. Every row belongs to one device:
//! a [`History`] only sees the rows of its own.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::core::error::Error;
use crate::core::support::timestamp;
use crate::model::address::BtAddr;
use crate::model::numbering::Id;

use repair::{CUT_REPAIRED, repair_cut_echoes};
use schema::{MIGRATIONS, TO_V4, TO_V5, V3_BAK, V4_BAK, backup};

mod schema;
mod store;
mod rekey;
mod repair;
mod reader;
mod export;
#[cfg(test)]
mod test_support;

/// Copy made before the first [`History::rekey`].
const KEYS_BAK: &str = ".bak";

/// Timestamp gap below which an identical SMS (same correspondent, direction and text) is the same one.
const SAME_SMS_SECS: i64 = 2;

pub struct History {
    db: Connection,
    /// Active device (canonical address): every query is restricted to it.
    device: String,
    since: String,
    /// Country numbers are read with (grouping keys), see [`History::rekey`].
    home: Option<Id>,
    /// Database file (copies before migrations); `None` in memory.
    path: Option<PathBuf>,
    /// What [`History::reader`] opens: the file, or the URI of the shared in-memory database.
    source: String,
}

impl History {
    /// Opens (or creates, directory 0700 and file 0600) the database, migrated to the current schema,
    /// for the history of `device`.
    ///
    /// # Errors
    /// Directory or database cannot be created or restricted, copy or migration failed (rolled back),
    /// or database written by a newer version.
    pub fn open(path: &Path, device: &BtAddr) -> crate::core::error::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        // Created as 0600 before SQLite opens it (no umask window); a symbolic link is refused.
        std::fs::OpenOptions::new().append(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Self::init(Connection::open(path)?, device, Some(path.to_owned()))
    }

    /// In-memory database (fallback, tests).
    ///
    /// # Errors
    /// Schema rejected.
    pub fn memory(device: &BtAddr) -> crate::core::error::Result<Self> {
        // Named and shared: [`History::reader`] opens a second connection on it.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let uri = format!("file:bluez-message-{}-{}?mode=memory&cache=shared", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI;
        let mut history = Self::init(Connection::open_with_flags(&uri, flags)?, device, None)?;
        history.source = uri;
        Ok(history)
    }

    fn init(mut db: Connection, device: &BtAddr, path: Option<PathBuf>) -> crate::core::error::Result<Self> {
        // Deleted rows are overwritten with zeros on disk (and in the journal).
        db.pragma_update(None, "secure_delete", true)?;
        // WAL: the slow reads of a [`Reader`] never block a write (stays "memory" for an in-memory database).
        db.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get::<_, String>(0))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let start = usize::try_from(version).ok().filter(|&version| version <= MIGRATIONS.len()).ok_or(Error::DbVersion(version))?;
        let device = device.to_string();
        for (version, step) in MIGRATIONS.iter().enumerate().skip(start) {
            match version {
                TO_V4 => backup(&db, path.as_deref(), V3_BAK)?,
                TO_V5 => backup(&db, path.as_deref(), V4_BAK)?,
                _ => {}
            }
            let tx = db.transaction()?;
            step(&tx, &device)?;
            tx.pragma_update(None, "user_version", version + 1)?;
            tx.commit()?;
        }
        if db.query_row("SELECT 1 FROM meta WHERE k = ?1", [CUT_REPAIRED], |_| Ok(())).optional()?.is_none() {
            repair_cut_echoes(&mut db, path.as_deref())?;
            db.execute("INSERT OR IGNORE INTO meta (k, v) VALUES (?1, ?2)", params![CUT_REPAIRED, timestamp::now()])?;
        }
        let key = since_key(&device);
        db.execute("INSERT OR IGNORE INTO meta (k, v) VALUES (?1, ?2)", params![key, timestamp::now()])?;
        let since = db.query_row("SELECT v FROM meta WHERE k = ?1", [&key], |row| row.get(0))?;
        let source = path.as_deref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { db, device, since, home: None, path, source })
    }

    /// History start of the active device (MAP format): earlier SMS are ignored.
    pub fn since(&self) -> &str {
        &self.since
    }

    #[cfg(test)]
    fn set_since(&mut self, since: &str) {
        self.db.execute("UPDATE meta SET v = ?2 WHERE k = ?1", [&since_key(&self.device), since]).unwrap();
        self.since = since.to_owned();
    }
}

/// Read-only view of the history of the active device (see [`History::reader`]).
pub struct Reader {
    db: Connection,
    device: String,
}

/// `meta` key of a device's history start.
fn since_key(device: &str) -> String {
    format!("since:{device}")
}

#[cfg(test)]
mod tests {
    use super::*;
    
    
    
    
    use rusqlite::Connection;

    use crate::core::error::Error;
    
    
    
    
    
    
    use crate::service::history::test_support::{dev, tmp};

    #[test]
    fn newer_version_refused() {
        let dir = tmp("newer");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("history.db");
        Connection::open(&db).unwrap().pragma_update(None, "user_version", 6).unwrap();
        assert!(matches!(History::open(&db, &dev()), Err(Error::DbVersion(6))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
