//! Window side of the socket: connection, daemon start on demand, reconnection, and the request passed on
//! to a window already open.

use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::model::protocol::{Command, Out};
use crate::translate;

/// Maximum length of a daemon line seen by the GUI (the contacts fit on one line).
const MAXIMUM_DAEMON_LINE: usize = 16 * 1024 * 1024;

const RETRY: Duration = Duration::from_secs(2);

/// Delay between two daemon starts while it stays unreachable (one that dies at startup is tried again).
const START_RETRY: Duration = Duration::from_secs(30);

/// GUI side: state of the link with the daemon.
#[derive(Debug)]
pub enum Link {
    /// Connected: the snapshot follows, the local state must be reset.
    Up,
    Down(String),
    Event(Box<Out>),
}

/// Connects to the daemon and stays there (retry every 2 s) until `commands` is closed.
pub async fn client(path: PathBuf, mut commands: mpsc::UnboundedReceiver<Command>, mut on: impl FnMut(Link)) {
    let mut reported = false;
    let mut last_start: Option<tokio::time::Instant> = None;
    loop {
        match UnixStream::connect(&path).await {
            Ok(stream) => {
                reported = false;
                last_start = None;
                on(Link::Up);
                match session(stream, &mut commands, &mut on).await {
                    Ok(()) => return,
                    Err(message) => on(Link::Down(message)),
                }
            }
            Err(error) => {
                if !reported {
                    reported = true;
                    on(Link::Down(translate!("bluez-messaged daemon unreachable: {0}", error)));
                }
                if start_due(last_start, tokio::time::Instant::now()) {
                    last_start = Some(tokio::time::Instant::now());
                    tokio::spawn(crate::service::daemon_launcher::start_daemon());
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(RETRY) => {}
            command = commands.recv() => match command {
                None => return,
                Some(_) => on(Link::Down(translate!("bluez-messaged daemon unreachable: command ignored").into())),
            },
        }
    }
}

/// A start is due on the first failure, then every [`START_RETRY`].
fn start_due(last: Option<tokio::time::Instant>, now: tokio::time::Instant) -> bool {
    last.is_none_or(|previous| now.duration_since(previous) >= START_RETRY)
}

/// `Ok`: `commands` closed; `Err`: link lost.
async fn session(stream: UnixStream, commands: &mut mpsc::UnboundedReceiver<Command>, on: &mut impl FnMut(Link)) -> Result<(), String> {
    let (read_half, mut write_half) = stream.into_split();
    let mut read_half = BufReader::new(read_half);
    // Kept from one round to the next: a read interrupted by `select!` keeps its bytes in `buffer`.
    let mut buffer = Vec::new();
    loop {
        let mut limited = (&mut read_half).take((MAXIMUM_DAEMON_LINE + 1 - buffer.len()) as u64);
        tokio::select! {
            count = limited.read_until(b'\n', &mut buffer) => match count {
                Ok(0) => return Err(translate!("bluez-messaged daemon stopped").into()),
                Ok(_) if buffer.last() == Some(&b'\n') => {
                    match serde_json::from_slice::<Out>(&buffer) {
                        Ok(event) => on(Link::Event(Box::new(event))),
                        Err(error) => tracing::debug!("unreadable daemon line: {error}"),
                    }
                    buffer.clear();
                }
                Ok(_) if buffer.len() > MAXIMUM_DAEMON_LINE => return Err(translate!("line longer than {0} bytes rejected", MAXIMUM_DAEMON_LINE)),
                Ok(_) => {}
                Err(error) => return Err(translate!("bluez-messaged daemon: {0}", error)),
            },
            command = commands.recv() => {
                let Some(command) = command else { return Ok(()) };
                let mut line = serde_json::to_string(&command).map_err(|error| error.to_string())?;
                line.push('\n');
                write_half.write_all(line.as_bytes()).await.map_err(|error| translate!("bluez-messaged daemon: {0}", error))?;
            }
        }
    }
}

/// Window already open: the daemon passes the request on to it ([`Command::Open`]). `quit` then closes the
/// connection once `open` is queued; the snapshot is drained until then, or the daemon would stop at a failed write
/// before reading the command.
///
/// # Errors
/// No socket path, no daemon listening, or a write that fails or times out.
pub fn forward_open(number: Option<String>) -> std::io::Result<()> {
    use std::io::Write;
    let sock = crate::core::config::socket_path().map_err(std::io::Error::other)?;
    let mut stream = std::os::unix::net::UnixStream::connect(sock)?;
    let wait = Some(std::time::Duration::from_secs(2));
    stream.set_write_timeout(wait)?;
    stream.set_read_timeout(wait)?;
    let mut lines = Vec::new();
    for command in [Command::Open { number }, Command::Quit] {
        serde_json::to_writer(&mut lines, &command).map_err(std::io::Error::other)?;
        lines.push(b'\n');
    }
    stream.write_all(&lines)?;
    match std::io::copy(&mut stream, &mut std::io::sink()) {
        // Already delivered: a daemon slow to close the connection is no failure.
        Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(()),
        outcome => outcome.map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_retried_every_start_retry() {
        let t0 = tokio::time::Instant::now();
        assert!(start_due(None, t0));
        assert!(!start_due(Some(t0), t0 + START_RETRY - Duration::from_secs(1)));
        assert!(start_due(Some(t0), t0 + START_RETRY));
    }
}
