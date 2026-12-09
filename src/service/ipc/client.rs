//! Window side of the socket: connection, daemon start on demand, reconnection, and the request passed on
//! to a window already open.

use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::model::protocol::{Cmd, Out};
use crate::t;

/// Maximum length of a daemon line seen by the GUI (the contacts fit on one line).
const MAX_DAEMON_LINE: usize = 16 * 1024 * 1024;

const RETRY: Duration = Duration::from_secs(2);

/// GUI side: state of the link with the daemon.
#[derive(Debug)]
pub enum Link {
    /// Connected: the snapshot follows, the local state must be reset.
    Up,
    Down(String),
    Event(Box<Out>),
}

/// Connects to the daemon and stays there (retry every 2 s) until `cmds` is closed.
pub async fn client(path: PathBuf, mut cmds: mpsc::UnboundedReceiver<Cmd>, mut on: impl FnMut(Link)) {
    let mut reported = false;
    loop {
        match UnixStream::connect(&path).await {
            Ok(s) => {
                reported = false;
                on(Link::Up);
                match session(s, &mut cmds, &mut on).await {
                    Ok(()) => return,
                    Err(msg) => on(Link::Down(msg)),
                }
            }
            Err(e) if !reported => {
                reported = true;
                on(Link::Down(t!("bluez-messaged daemon unreachable: {0}", e)));
                tokio::spawn(start_daemon());
            }
            Err(_) => {}
        }
        tokio::select! {
            () = tokio::time::sleep(RETRY) => {}
            c = cmds.recv() => match c {
                None => return,
                Some(_) => on(Link::Down(t!("bluez-messaged daemon unreachable: command ignored").into())),
            },
        }
    }
}

/// Starts the daemon service (not enabled, or launched before its target was reached); without waiting:
/// the client's periodic reconnection will find it. Service missing (manual install): no effect.
async fn start_daemon() {
    let r = tokio::process::Command::new("systemctl")
        .args(["--user", "start", "--no-block", "bluez-messaged.service"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(Duration::from_secs(5), r).await {
        Err(_) => tracing::debug!("systemctl start bluez-messaged: timed out"),
        Ok(Ok(st)) if st.success() => tracing::info!("bluez-messaged service start requested"),
        Ok(Ok(st)) => tracing::debug!("systemctl start bluez-messaged: {st}"),
        Ok(Err(e)) => tracing::debug!("systemctl: {e}"),
    }
}

/// `Ok`: `cmds` closed; `Err`: link lost.
async fn session(s: UnixStream, cmds: &mut mpsc::UnboundedReceiver<Cmd>, on: &mut impl FnMut(Link)) -> Result<(), String> {
    let (r, mut w) = s.into_split();
    let mut r = BufReader::new(r);
    // Kept from one round to the next: a read interrupted by `select!` keeps its bytes in `buf`.
    let mut buf = Vec::new();
    loop {
        let mut limited = (&mut r).take((MAX_DAEMON_LINE + 1 - buf.len()) as u64);
        tokio::select! {
            n = limited.read_until(b'\n', &mut buf) => match n {
                Ok(0) => return Err(t!("bluez-messaged daemon stopped").into()),
                Ok(_) if buf.last() == Some(&b'\n') => {
                    match serde_json::from_slice::<Out>(&buf) {
                        Ok(o) => on(Link::Event(Box::new(o))),
                        Err(e) => tracing::debug!("unreadable daemon line: {e}"),
                    }
                    buf.clear();
                }
                Ok(_) if buf.len() > MAX_DAEMON_LINE => return Err(t!("line longer than {0} bytes rejected", MAX_DAEMON_LINE)),
                Ok(_) => {}
                Err(e) => return Err(t!("bluez-messaged daemon: {0}", e)),
            },
            c = cmds.recv() => {
                let Some(c) = c else { return Ok(()) };
                let mut line = serde_json::to_string(&c).map_err(|e| e.to_string())?;
                line.push('\n');
                w.write_all(line.as_bytes()).await.map_err(|e| t!("bluez-messaged daemon: {0}", e))?;
            }
        }
    }
}

/// Window already open: the daemon passes the request on to it ([`Cmd::Open`]). `quit` then closes the
/// connection once `open` is queued; the snapshot is drained until then, or the daemon would stop at a failed write
/// before reading the command.
///
/// # Errors
/// No socket path, no daemon listening, or a write that fails or times out.
pub fn forward_open(number: Option<String>) -> std::io::Result<()> {
    use std::io::Write;
    let sock = crate::core::config::socket_path().map_err(std::io::Error::other)?;
    let mut s = std::os::unix::net::UnixStream::connect(sock)?;
    let wait = Some(std::time::Duration::from_secs(2));
    s.set_write_timeout(wait)?;
    s.set_read_timeout(wait)?;
    let mut lines = Vec::new();
    for cmd in [Cmd::Open { number }, Cmd::Quit] {
        serde_json::to_writer(&mut lines, &cmd).map_err(std::io::Error::other)?;
        lines.push(b'\n');
    }
    s.write_all(&lines)?;
    match std::io::copy(&mut s, &mut std::io::sink()) {
        // Already delivered: a daemon slow to close the connection is no failure.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(()),
        r => r.map(drop),
    }
}
