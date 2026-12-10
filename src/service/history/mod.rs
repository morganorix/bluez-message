//! Local history (SQLite) kept by the daemon: SMS and calls received since a device was first used,
//! iPhone contacts. Older SMS left on the phone are not imported. Every row belongs to one device:
//! a [`History`] only sees the rows of its own.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::core::error::Error;
use crate::core::support::timestamp;
use crate::model::address::BluetoothAddress;
use crate::model::numbering::Id;

use repair::{CUT_BAK, CUT_REPAIRED, repair_cut_echoes};
use schema::{MIGRATIONS, TO_V4, TO_V5, V3_BAK, V4_BAK, backup, remove_backups};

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
const SAME_SMS_SECONDS: i64 = 2;

pub struct History {
    database: Connection,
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
    pub fn open(path: &Path, device: &BluetoothAddress) -> crate::core::error::Result<Self> {
        if let Some(directory) = path.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        }
        // Created as 0600 before SQLite opens it (no umask window); a symbolic link is refused.
        std::fs::OpenOptions::new().append(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Self::initialize(Connection::open(path)?, device, Some(path.to_owned()))
    }

    /// In-memory database (fallback, tests).
    ///
    /// # Errors
    /// Schema rejected.
    pub fn memory(device: &BluetoothAddress) -> crate::core::error::Result<Self> {
        // Named and shared: [`History::reader`] opens a second connection on it.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let uri = format!("file:bluez-message-{}-{}?mode=memory&cache=shared", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI;
        let mut history = Self::initialize(Connection::open_with_flags(&uri, flags)?, device, None)?;
        history.source = uri;
        Ok(history)
    }

    fn initialize(mut database: Connection, device: &BluetoothAddress, path: Option<PathBuf>) -> crate::core::error::Result<Self> {
        // Deleted rows are overwritten with zeros on disk (and in the journal).
        database.pragma_update(None, "secure_delete", true)?;
        // WAL: the slow reads of a [`Reader`] never block a write (stays "memory" for an in-memory database).
        database.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get::<_, String>(0))?;
        let version: i64 = database.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let start = usize::try_from(version).ok().filter(|&applied| applied <= MIGRATIONS.len()).ok_or(Error::DatabaseVersion(version))?;
        let device = device.to_string();
        // Copies covering this start's operations: kept until the next successful start.
        let mut made = vec![];
        for (index, step) in MIGRATIONS.iter().enumerate().skip(start) {
            let copy = match index {
                TO_V4 => Some(V3_BAK),
                TO_V5 => Some(V4_BAK),
                _ => None,
            };
            if let Some(suffix) = copy {
                backup(&database, path.as_deref(), suffix)?;
                made.push(suffix);
            }
            let tx = database.transaction()?;
            step(&tx, &device)?;
            tx.pragma_update(None, "user_version", index + 1)?;
            tx.commit()?;
        }
        if database.query_row("SELECT 1 FROM meta WHERE k = ?1", [CUT_REPAIRED], |_| Ok(())).optional()?.is_none() {
            if repair_cut_echoes(&mut database, path.as_deref())? {
                made.push(CUT_BAK);
            }
            database.execute("INSERT OR IGNORE INTO meta (k, v) VALUES (?1, ?2)", params![CUT_REPAIRED, timestamp::now()])?;
        }
        // Started: the copies of earlier starts (or of an older version) go, this start's stay.
        remove_backups(path.as_deref(), &made);
        let key = since_key(&device);
        database.execute("INSERT OR IGNORE INTO meta (k, v) VALUES (?1, ?2)", params![key, timestamp::now()])?;
        let since = database.query_row("SELECT v FROM meta WHERE k = ?1", [&key], |row| row.get(0))?;
        let source = path.as_deref().map(|file| file.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { database, device, since, home: None, path, source })
    }

    /// History start of the active device (MAP format): earlier SMS are ignored.
    pub fn since(&self) -> &str {
        &self.since
    }

    #[cfg(test)]
    fn set_since(&mut self, since: &str) {
        self.database.execute("UPDATE meta SET v = ?2 WHERE k = ?1", [&since_key(&self.device), since]).unwrap();
        self.since = since.to_owned();
    }
}

/// Read-only view of the history of the active device (see [`History::reader`]).
pub struct Reader {
    database: Connection,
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
    
    
    
    
    
    
    use crate::service::history::test_support::{device, temporary};

    #[test]
    fn newer_version_refused() {
        let directory = temporary("newer");
        std::fs::create_dir_all(&directory).unwrap();
        let database = directory.join("history.db");
        Connection::open(&database).unwrap().pragma_update(None, "user_version", 6).unwrap();
        assert!(matches!(History::open(&database, &device()), Err(Error::DatabaseVersion(6))));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
