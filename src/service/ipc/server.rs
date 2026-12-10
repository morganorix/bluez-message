//! Daemon side of the socket: binding (private directory, single instance), clients, broadcast.

use std::fs::{File, TryLockError};
use std::io;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, broadcast, mpsc};

use crate::model::protocol::{Command, Out, parse_command};
use crate::translate;

use super::MAXIMUM_LINE;
use super::snapshot::Snapshot;

const MAXIMUM_CLIENTS: usize = 16;

/// A client that stops reading is disconnected after this delay.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const BROADCAST: usize = 4096;

/// Command from a client, with the channel to send back an error that concerns only that client.
pub type Request = (Command, Option<mpsc::Sender<Out>>);

type Shared = Arc<Mutex<(Snapshot, broadcast::Sender<Out>)>>;

/// Daemon side: publishes events to the clients. Holds the instance lock.
pub struct Hub {
    inner: Shared,
    _lock: File,
}

impl Hub {
    /// Snapshot and broadcast under the same lock: a connecting client neither loses nor duplicates anything.
    pub fn publish(&self, event: Out, call_idle: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.0.record(&event, call_idle);
        let _ = guard.1.send(event);
    }

    /// Counter of connected clients, usable outside the hub (the search stops when none is left).
    #[must_use]
    pub fn clients(&self) -> Clients {
        Clients(self.inner.lock().unwrap_or_else(PoisonError::into_inner).1.downgrade())
    }
}

/// Connected clients of a [`Hub`]; weak: does not keep the broadcast open.
#[derive(Clone)]
pub struct Clients(broadcast::WeakSender<Out>);

impl Clients {
    #[must_use]
    pub fn count(&self) -> usize {
        self.0.upgrade().map_or(0, |sender| sender.receiver_count())
    }
}

/// Bound socket and instance lock (`<socket>.lock`, to be kept for the whole life of the daemon).
#[derive(Debug)]
pub struct Bound {
    listener: UnixListener,
    lock: File,
}

/// Instance lock file (daemon, GUI): created 0600, a symbolic link is refused.
///
/// # Errors
/// File cannot be opened or created.
pub fn lock_file(path: &Path) -> io::Result<File> {
    File::options().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)
}

/// Exclusive non-blocking lock: two daemons started together cannot steal each other's socket.
fn lock(path: &Path) -> io::Result<File> {
    let file = lock_file(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(io::ErrorKind::AddrInUse, translate!("daemon already running (lock {0})", path.display()))),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// The socket is only safe in a directory of one's own, closed to others: otherwise a third party could connect to it
/// before the `chmod`, or replace the socket and the lock.
fn private_parent(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let metadata = std::fs::metadata(directory)?;
    // SAFETY: geteuid has no precondition and cannot fail.
    let me = unsafe { libc::geteuid() };
    if metadata.uid() != me || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, translate!("{0} must belong to you and be closed to others (0700)", directory.display())));
    }
    Ok(())
}

/// Takes the lock, refuses if a daemon already answers, removes an orphan socket, permissions 0600.
///
/// # Errors
/// Lock taken, daemon already active, or socket cannot be created.
pub async fn bind(path: &Path) -> io::Result<Bound> {
    private_parent(path)?;
    let lock = lock(&path.with_extension("lock"))?;
    if UnixStream::connect(path).await.is_ok() {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, translate!("daemon already running ({0})", path.display())));
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, translate!("{0} is not a socket", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Bound { listener, lock })
}

/// Accepts clients in the background; their commands arrive in `requests`.
pub fn spawn_server(bound: Bound, requests: mpsc::Sender<Request>) -> Hub {
    let Bound { listener, lock } = bound;
    let (tx, _) = broadcast::channel(BROADCAST);
    let inner: Shared = Arc::new(Mutex::new((Snapshot::default(), tx)));
    let shared = Arc::clone(&inner);
    let slots = Arc::new(Semaphore::new(MAXIMUM_CLIENTS));
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    // Beyond MAX_CLIENTS, the connection is closed immediately.
                    let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                        tracing::warn!("too many clients: connection refused");
                        continue;
                    };
                    let (shared, requests) = (Arc::clone(&shared), requests.clone());
                    tokio::spawn(async move {
                        serve_client(stream, shared, requests).await;
                        drop(permit);
                    });
                }
                Err(error) => {
                    tracing::warn!("socket: {error}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    Hub { inner, _lock: lock }
}

async fn write(write_half: &mut OwnedWriteHalf, event: &Out) -> io::Result<()> {
    let mut line = serde_json::to_string(event).map_err(io::Error::other)?;
    line.push('\n');
    tokio::time::timeout(WRITE_TIMEOUT, write_half.write_all(line.as_bytes()))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "client stuck"))?
}

async fn serve_client(stream: UnixStream, shared: Shared, requests: mpsc::Sender<Request>) {
    let (replay, mut events) = {
        let guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
        (guard.0.replay(), guard.1.subscribe())
    };
    let (read_half, mut write_half) = stream.into_split();
    // The reader holds the only reply sender: its end (EOF, line too long) closes writing.
    let (reply_tx, mut replies) = mpsc::channel::<Out>(8);
    let reader = tokio::spawn(read_commands(BufReader::new(read_half), reply_tx, requests));
    let _abort = AbortOnDrop(reader);
    for event in &replay {
        if write(&mut write_half, event).await.is_err() {
            return;
        }
    }
    loop {
        let event = tokio::select! {
            received = events.recv() => match received {
                Ok(event) => event,
                // Client too slow: it reconnects and starts again from the snapshot.
                Err(_) => return,
            },
            received = replies.recv() => match received {
                Some(event) => event,
                None => return,
            },
        };
        if write(&mut write_half, &event).await.is_err() {
            return;
        }
    }
}

/// Stops reading commands when writing to the client stops.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn read_commands(mut reader: BufReader<tokio::net::unix::OwnedReadHalf>, reply: mpsc::Sender<Out>, requests: mpsc::Sender<Request>) {
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match (&mut reader).take(MAXIMUM_LINE as u64 + 1).read_until(b'\n', &mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(_) if buffer.last() != Some(&b'\n') && buffer.len() > MAXIMUM_LINE => {
                let _ = reply.send(Out::Error { message: translate!("line longer than {0} bytes rejected", MAXIMUM_LINE) }).await;
                return;
            }
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buffer);
        if line.trim().is_empty() {
            continue;
        }
        match parse_command(&line) {
            // A client cannot stop the daemon: `quit` only closes its own connection.
            Ok(Command::Quit) => return,
            Ok(command) => {
                if requests.send((command, Some(reply.clone()))).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = reply.send(Out::Error { message: error.to_string() }).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::sync::mpsc;

    use crate::model::protocol::{Command, Out, Profile};
    use crate::service::ipc::MAXIMUM_LINE;
    use crate::service::ipc::test_support::sms;

    use super::*;

    async fn next(lines: &mut tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>) -> Option<Out> {
        let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await.ok()?.ok()??;
        Some(serde_json::from_str(&line).unwrap())
    }

    /// Directory like `$XDG_RUNTIME_DIR`: 0700 (the `tempdir` default follows the umask).
    fn private_directory() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        directory
    }

    #[tokio::test]
    async fn server_replays_broadcasts_and_limits_lines() {
        let directory = private_directory();
        let path = directory.path().join("t.sock");
        let (request_tx, mut request_rx) = mpsc::channel(8);
        let bound = bind(&path).await.unwrap();
        let hub = spawn_server(bound, request_tx);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // Second daemon refused.
        assert_eq!(bind(&path).await.unwrap_err().kind(), io::ErrorKind::AddrInUse);
        hub.publish(sms("1", true), true);

        let (read_half, mut write_half) = UnixStream::connect(&path).await.unwrap().into_split();
        let mut lines = BufReader::new(read_half).lines();
        assert_eq!(next(&mut lines).await, Some(sms("1", false)));
        hub.publish(Out::Status { link: Profile::Map, up: true }, true);
        assert_eq!(next(&mut lines).await, Some(Out::Status { link: Profile::Map, up: true }));

        write_half.write_all(b"{\"cmd\":\"answer\"}\n").await.unwrap();
        let (command, reply) = request_rx.recv().await.unwrap();
        assert_eq!(command, Command::Answer);
        reply.unwrap().send(Out::Error { message: "busy".into() }).await.unwrap();
        assert_eq!(next(&mut lines).await, Some(Out::Error { message: "busy".into() }));

        write_half.write_all(b"not json\n").await.unwrap();
        assert!(matches!(next(&mut lines).await, Some(Out::Error { .. })));

        write_half.write_all(&vec![b'a'; MAXIMUM_LINE + 10]).await.unwrap();
        assert!(matches!(next(&mut lines).await, Some(Out::Error { .. })));
        assert_eq!(next(&mut lines).await, None, "connection closed after an over-long line");
    }

    #[tokio::test]
    async fn bind_refuses_open_parent() {
        let directory = private_directory();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(bind(&directory.path().join("t.sock")).await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn bind_refuses_non_socket() {
        let directory = private_directory();
        let path = directory.path().join("f");
        std::fs::write(&path, b"x").unwrap();
        assert_eq!(bind(&path).await.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    }
}
