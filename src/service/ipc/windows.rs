//! Main windows connected to the daemon, and the request to open one held until a window comes.

use std::fs::TryLockError;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::model::protocol::Out;

use super::server::lock_file;

/// Variable through which the daemon gives the GUI the conversation to open: unlike an argument, the environment
/// of a process is not readable by other users (`/proc/<pid>/environ`).
pub const OPEN_ENV: &str = "BLUEZ_MESSAGE_OPEN";

/// A window holds its instance lock ([`crate::core::config::gui_lock_path`]). Probing takes the lock for an instant
/// when it is free: a window started at that very moment exits on it (see the GUI's `--open` forwarding).
#[must_use]
pub fn gui_open() -> bool {
    let Ok(path) = crate::core::config::gui_lock_path() else { return false };
    lock_file(&path).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Main windows subscribed with [`crate::model::protocol::Command::Window`], and the last [`Out::Open`] held for a
/// window holding its lock but not subscribed yet (connecting, or the daemon restarted under it).
#[derive(Default)]
pub struct Windows {
    open: Vec<mpsc::Sender<Out>>,
    held: Option<(Option<String>, Instant)>,
}

impl Windows {
    /// Age past which a held `Open` is dropped instead of handed to the next window.
    pub const HOLD: Duration = Duration::from_secs(10);

    /// Passes `Open { number }` to the subscribed windows; `false`: none took it (gone or not reading),
    /// the caller holds or launches.
    pub fn deliver(&mut self, number: Option<&str>) -> bool {
        self.open.retain(|window| !window.is_closed());
        let mut taken = false;
        for window in &self.open {
            taken |= window.try_send(Out::Open { number: number.map(str::to_owned) }).is_ok();
        }
        taken
    }

    /// Keeps `Open { number }` for the next window, replacing an older one.
    pub fn hold(&mut self, number: Option<String>, now: Instant) {
        self.held = Some((number, now));
    }

    /// Subscribes a window and hands it the held `Open`, once, if it is younger than [`Self::HOLD`].
    pub fn add(&mut self, window: mpsc::Sender<Out>, now: Instant) {
        if let Some((number, at)) = self.held.take()
            && now.saturating_duration_since(at) < Self::HOLD
        {
            let _ = window.try_send(Out::Open { number });
        }
        // A window subscribing twice is kept once.
        self.open.retain(|other| !other.is_closed() && !other.same_channel(&window));
        self.open.push(window);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;

    use crate::service::ipc::test_support::open;

    use super::*;

    #[test]
    fn held_open_goes_once_to_the_next_window() {
        let mut windows = Windows::default();
        let t0 = Instant::now();
        assert!(!windows.deliver(Some("+33600000001")));
        windows.hold(Some("+33600000001".into()), t0);
        let (tx, mut rx) = mpsc::channel(8);
        windows.add(tx, t0 + Duration::from_secs(1));
        assert_eq!(rx.try_recv().ok(), Some(open(Some("+33600000001"))));
        // Handed once: a second window gets nothing, the subscribed ones get the next `Open`.
        let (tx2, mut rx2) = mpsc::channel(8);
        windows.add(tx2, t0 + Duration::from_secs(2));
        assert_eq!(rx2.try_recv().ok(), None);
        assert!(windows.deliver(None));
        assert_eq!(rx.try_recv().ok(), Some(open(None)));
        assert_eq!(rx2.try_recv().ok(), Some(open(None)));
    }

    #[test]
    fn held_open_expires_and_closed_windows_leave() {
        let mut windows = Windows::default();
        let t0 = Instant::now();
        windows.hold(None, t0);
        let (tx, mut rx) = mpsc::channel(8);
        windows.add(tx, t0 + Windows::HOLD);
        assert_eq!(rx.try_recv().ok(), None);
        drop(rx);
        assert!(!windows.deliver(None));
    }

    #[test]
    fn window_kept_once_and_full_channel_not_counted() {
        let mut windows = Windows::default();
        let t0 = Instant::now();
        let (tx, mut rx) = mpsc::channel(1);
        windows.add(tx.clone(), t0);
        windows.add(tx, t0);
        assert!(windows.deliver(None));
        assert_eq!(rx.try_recv().ok(), Some(open(None)));
        assert_eq!(rx.try_recv().ok(), None, "subscribed once");
        assert!(windows.deliver(None));
        assert!(!windows.deliver(None), "channel full: the caller holds");
    }
}
