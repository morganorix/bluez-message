//! Start of the GUI windows from the daemon, in the graphical session's environment.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::core::error::Error;
use crate::service::ipc;

/// `systemctl --user show-environment`: answer delay and largest output read.
const SHOW_ENV_TIMEOUT: Duration = Duration::from_secs(3);

const SHOW_ENV_MAXIMUM: u64 = 64 * 1024;

/// Window of the current call (`bluez-msg-call`, installed next to the daemon): one instance at most,
/// it closes itself at the end of the call; a thread waits for it (no zombie process).
#[derive(Default)]
pub(crate) struct Popin(Arc<AtomicBool>);

impl Popin {
    pub(crate) fn ensure(&self) {
        if self.0.swap(true, Ordering::AcqRel) {
            return;
        }
        let running = Arc::clone(&self.0);
        // Dedicated thread: `systemctl` and the wait for the window do not block the daemon loop.
        std::thread::spawn(move || {
            run_ui("bluez-msg-call", &[]);
            running.store(false, Ordering::Release);
        });
    }
}

/// Starts a window binary installed next to the daemon, with the display variables and `env`, and waits for it
/// (blocking: to be called from a dedicated thread).
fn run_ui(bin: &str, env: &[(&str, &str)]) {
    let exe = std::env::current_exe().map(|path| path.with_file_name(bin));
    let child = exe.and_then(|path| std::process::Command::new(path).envs(display_env()).envs(env.iter().copied()).stdin(std::process::Stdio::null()).spawn());
    match child {
        Ok(mut process) => {
            let _ = process.wait();
        }
        Err(error) => tracing::warn!("{bin}: {error}"),
    }
}

/// Brings the window forward, on the conversation with `number` if any: a subscribed window receives
/// [`Out::Open`](crate::model::protocol::Out::Open); one holding its lock without being subscribed yet, or being started, gets it on
/// [`Command::Window`](crate::model::protocol::Command::Window); otherwise one is started. The number is not logged: a rejection only says it is invalid.
pub(crate) fn open_window(number: Option<&str>, windows: &mut ipc::Windows) -> crate::core::error::Result<()> {
    // One launch at a time: repeated `Open` before the window subscribes start nothing more.
    static LAUNCHING: AtomicBool = AtomicBool::new(false);
    let number = number
        .map(|asked| {
            let digits = crate::model::phone::strip_separators(asked);
            crate::model::bmessage::validate_number(&digits)?;
            Ok::<_, Error>(digits)
        })
        .transpose()?;
    if windows.deliver(number.as_deref()) {
        return Ok(());
    }
    if ipc::gui_open() || LAUNCHING.swap(true, Ordering::AcqRel) {
        windows.hold(number, Instant::now());
        return Ok(());
    }
    // Number in the environment, not in argv (visible to all in `/proc`).
    std::thread::spawn(move || {
        let env: Vec<_> = number.iter().map(|asked| (ipc::OPEN_ENV, asked.as_str())).collect();
        run_ui("bluez-message", &env);
        LAUNCHING.store(false, Ordering::Release);
    });
    Ok(())
}

/// Display variables missing from the daemon environment (started before the graphical session):
/// taken from the systemd manager environment, imported by the compositor.
fn display_env() -> Vec<(String, String)> {
    const KEYS: [&str; 4] = ["WAYLAND_DISPLAY", "DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"];
    if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some() {
        return vec![];
    }
    let out = match show_environment() {
        Ok(out) => out,
        Err(error) => {
            tracing::warn!("systemctl show-environment: {error}");
            return vec![];
        }
    };
    String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| KEYS.contains(key))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// Output of `systemctl --user show-environment`, at most [`SHOW_ENV_MAXIMUM`] bytes; killed past
/// [`SHOW_ENV_TIMEOUT`] (blocking: called from the window threads).
fn show_environment() -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut child = std::process::Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let outcome = stdout.take(SHOW_ENV_MAXIMUM).read_to_end(&mut out).map(|_| out);
        let _ = tx.send(outcome);
    });
    let out = match rx.recv_timeout(SHOW_ENV_TIMEOUT) {
        Ok(out) => out,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => std::io::ErrorKind::TimedOut.into(),
                std::sync::mpsc::RecvTimeoutError::Disconnected => std::io::Error::other("reader thread ended"),
            });
        }
    }?;
    if out.len() as u64 == SHOW_ENV_MAXIMUM {
        // Output cut at the cap: `systemctl` may block on a full pipe.
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("output too large"));
    }
    // Stdout closed: `systemctl` is exiting.
    let status = child.wait()?;
    if !status.success() {
        return Err(std::io::Error::other(status.to_string()));
    }
    Ok(out)
}
