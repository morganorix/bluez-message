//! Shared locations: daemon socket and window lock; atomic write of private files.

use std::path::{Path, PathBuf};

use crate::core::error::Error;

/// Daemon socket in `$XDG_RUNTIME_DIR` (0700 directory owned by the user).
///
/// # Errors
/// [`Error::NoRuntimeDirectory`] if `XDG_RUNTIME_DIR` is missing or relative.
pub fn socket_path() -> crate::core::error::Result<PathBuf> {
    let directory = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_absolute());
    directory.map(|runtime| runtime.join("bluez-message.sock")).ok_or(Error::NoRuntimeDirectory)
}

/// Window instance lock, next to the daemon socket: held while a window is open.
///
/// # Errors
/// As [`socket_path`].
pub fn gui_lock_path() -> crate::core::error::Result<PathBuf> {
    socket_path().map(|socket| socket.with_file_name("bluez-message-gui.lock"))
}

/// Log of a daemon started directly by a window (no service manager): `$XDG_STATE_HOME/bluez-messaged.log`.
#[must_use]
pub fn daemon_log_path() -> Option<PathBuf> {
    crate::core::paths::state_directory().map(|directory| directory.join("bluez-messaged.log"))
}

/// Atomic write of a private file: directory (specific to bluez-message) created or tightened to 0700, temporary
/// file 0600 synced then renamed.
///
/// # Errors
/// Directory creation, write, sync or rename impossible.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::other("invalid path"));
    };
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    // Name unique to the write (process + counter): two concurrent writes (daemon and GUI) do not
    // delete each other's temporary file.
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".{}.{}.tmp", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
    let temporary = directory.join(temporary_name);
    // Leftover of an interrupted write (or planted link): removed, then exclusive creation without following links,
    // so that the file is really new and 0600.
    match std::fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&temporary)?;
    let outcome = file.write_all(bytes).and_then(|()| file.sync_all()).and_then(|()| std::fs::rename(&temporary, path));
    if outcome.is_err()
        && let Err(error) = std::fs::remove_file(&temporary)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("temporary settings file not removed: {error}");
    }
    // The rename itself is durable only once the directory entry is synced.
    outcome.and_then(|()| std::fs::File::open(directory)?.sync_all())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn write_private_ignores_planted_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let victim = directory.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        let path = directory.path().join("sub/device");
        std::fs::create_dir(directory.path().join("sub")).unwrap();
        std::fs::set_permissions(directory.path().join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(directory.path().join("sub")).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn write_private_concurrent_writers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("device");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| (0..50).for_each(|_| write_private(&path, b"x").unwrap()));
            }
        });
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1, "no temporary file left");
    }
}
