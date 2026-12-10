//! MAP + calls engine (PipeWire Telephony) shared by the daemon (`serve`) and the interface (`bluez-message`):
//! commands come in through [`Engine::submit`], [`Out`] events go out through a channel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::Notify;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::task::JoinHandle;

use crate::core::error::{Error, Queue, Result};
use crate::model::address::BluetoothAddress;
use crate::model::call::HandsFreeEvent;
use crate::model::numbering::{self, Id};
use crate::model::protocol::{Command, Out, Profile, dial_number, validate_send};
use crate::model::sms::{Folder, Sms, sms_peer};
use crate::service::hfp::HandsFreeCommand;
use crate::service::map::{self, MapClient};
use crate::service::telephony;
use crate::translate;

const BACKOFF_MINIMUM: Duration = Duration::from_secs(5);
const BACKOFF_MAXIMUM: Duration = Duration::from_secs(60);
/// Reconnection delay doubled on each failure, from `BACKOFF_MINIMUM` to `BACKOFF_MAXIMUM`.
struct Backoff(Duration);

impl Backoff {
    fn new() -> Self {
        Self(BACKOFF_MINIMUM)
    }

    /// Delay to wait now; the next one is doubled (capped).
    fn next(&mut self) -> Duration {
        let dropped = self.0;
        self.0 = (dropped * 2).min(BACKOFF_MAXIMUM);
        dropped
    }

    fn reset(&mut self) {
        self.0 = BACKOFF_MINIMUM;
    }
}

/// Tracked folders: `inbox` for arrivals, `sent` to complete conversations.
const FOLDERS: [Folder; 2] = [Folder::Inbox, Folder::Sent];

/// `true` if fetching the full text of a cut SMS (`bool`: sent) is useless (history holds it in full,
/// or would not keep it): the preview is published as is.
pub type KnownFull = Box<dyn Fn(&Sms, bool) -> bool + Send + Sync>;

/// Attempts to fetch the full text of one SMS per daemon run: a message that keeps failing (stuck
/// transfer, size counted otherwise) no longer delays each session.
const FULL_TRIES: u8 = 2;
/// Attempts to mark a conversation read on the iPhone before giving up.
const MARK_TRIES: u8 = 3;

/// Conversation read on the PC, to be marked read on the iPhone.
struct Mark {
    /// Latest MAP timestamp read.
    until: String,
    /// Country the numbers are read with (grouping key).
    home: Option<Id>,
    failures: u8,
}

/// Read marks waiting for the MAP session, one per conversation (the latest wins): kept while the
/// iPhone is away, applied after each inbox listing.
#[derive(Default)]
struct Marks {
    pending: std::sync::Mutex<HashMap<String, Mark>>,
    /// Shortens the wait of the session: the mark is applied at once.
    wake: Notify,
}

impl Marks {
    fn add(&self, key: String, until: String, home: Option<Id>) {
        if let Ok(mut pending) = self.pending.lock() {
            match pending.get_mut(&key) {
                Some(mark) if mark.until >= until => {}
                _ => {
                    pending.insert(key, Mark { until, home, failures: 0 });
                }
            }
        }
        self.wake.notify_one();
    }

    /// Marks read on the phone what is pending, from the inbox just listed; a failed mark is retried
    /// at the next listing, [`MARK_TRIES`] times at most.
    async fn apply(&self, client: &MapClient, inbox: &[Sms]) {
        let todo: Vec<(String, String, Vec<String>)> = match self.pending.lock() {
            Ok(pending) => pending.iter().map(|(key, mark)| (key.clone(), mark.until.clone(), unread_up_to(inbox, key, &mark.until, mark.home))).collect(),
            Err(_) => return,
        };
        for (key, until, handles) in todo {
            let outcome = if handles.is_empty() { Ok(()) } else { client.mark_read(&handles).await };
            let Ok(mut pending) = self.pending.lock() else { return };
            match outcome {
                Ok(()) => {
                    if !handles.is_empty() {
                        tracing::info!(messages = handles.len(), "read on the PC: marked read on the phone");
                    }
                    // A later mark that arrived meanwhile stays.
                    if pending.get(&key).is_some_and(|mark| mark.until == until) {
                        pending.remove(&key);
                    }
                }
                Err(error) => {
                    let gave_up = pending.get_mut(&key).is_none_or(|mark| {
                        mark.failures += 1;
                        mark.failures >= MARK_TRIES
                    });
                    if gave_up {
                        pending.remove(&key);
                    }
                    tracing::warn!(gave_up, "read mark not sent to the phone: {error}");
                }
            }
        }
    }
}

/// Handles of the unread messages of conversation `key` dated `until` at most (timestamps compared
/// without their zone, as listed by the phone).
fn unread_up_to(items: &[Sms], key: &str, until: &str, home: Option<Id>) -> Vec<String> {
    let until = until.get(..15).unwrap_or(until);
    items
        .iter()
        .filter(|message| !message.read && message.timestamp.get(..15).unwrap_or(&message.timestamp) <= until && numbering::key(sms_peer(message, false).0, home) == key)
        .map(|message| message.handle.clone())
        .collect()
}

/// Wake-up of the MAP session waiting to reconnect (iPhone is back).
#[derive(Clone, Default)]
pub struct Nudge(Arc<Notify>);

impl Nudge {
    /// Immediate MAP retry, backoff reset; no noticeable effect if the session is open.
    pub fn nudge(&self) {
        self.0.notify_one();
    }
}

pub struct Engine {
    send_tx: mpsc::Sender<(String, String)>,
    marks: Arc<Marks>,
    nudge: Nudge,
    hands_free_tx: mpsc::Sender<HandsFreeCommand>,
    map_task: JoinHandle<()>,
    hfp_task: JoinHandle<()>,
}

impl Engine {
    /// Starts the MAP and HFP tasks; to be called inside a tokio runtime. Cut SMS are always fetched in full.
    #[must_use]
    pub fn start(address: &BluetoothAddress, interval: Duration) -> (Self, mpsc::UnboundedReceiver<Out>) {
        Self::start_with(address, interval, Box::new(|_, _| false))
    }

    /// [`Engine::start`], a cut SMS being fetched in full only if `known_full` says the history lacks it.
    #[must_use]
    pub fn start_with(address: &BluetoothAddress, interval: Duration, known_full: KnownFull) -> (Self, mpsc::UnboundedReceiver<Out>) {
        let address = address.clone();
        // Unbounded on purpose: telephony callbacks are synchronous (no back-pressure possible without
        // losing call events), producers are bounded by the phone's folders and the owner drains it continuously.
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (send_tx, send_rx) = mpsc::channel(8);
        let (hands_free_tx, hands_free_rx) = mpsc::channel(8);

        let nudge = Nudge::default();
        let marks = Arc::new(Marks::default());
        let map = Map { interval, out: out_tx.clone(), nudge: nudge.clone(), known_full, marks: marks.clone() };
        let map_task = tokio::spawn(map_loop(address.clone(), send_rx, map));
        let hfp_task = tokio::spawn(async move {
            let (out, warn) = (out_tx.clone(), out_tx.clone());
            let mut hands_free_rx = hands_free_rx;
            let mut on_event = move |event: &HandsFreeEvent| {
                let _ = out.send(match event {
                    HandsFreeEvent::Connected => Out::Status { link: Profile::Hfp, up: true },
                    HandsFreeEvent::Disconnected => Out::Status { link: Profile::Hfp, up: false },
                    event => Out::Call(event.clone()),
                });
            };
            let mut on_warn = move |message| {
                let _ = warn.send(Out::Error { message });
            };
            // Session bus lost: retry with backoff; the error is reported only once.
            let mut backoff = Backoff::new();
            let mut reported = false;
            while let Err(error) = telephony::run(&address, &mut hands_free_rx, &mut on_event, &mut on_warn).await {
                tracing::warn!("calls: {error}");
                if !reported {
                    reported = true;
                    let _ = out_tx.send(Out::Error { message: translate!("calls unavailable: {0}", error) });
                }
                tokio::time::sleep(backoff.next()).await;
            }
        });
        (Self { send_tx, marks, nudge, hands_free_tx, map_task, hfp_task }, out_rx)
    }

    /// Forwards a command (non-blocking). `Quit` is for the caller to handle via [`Engine::shutdown`].
    ///
    /// # Errors
    /// Field rejected, queue full, daemon-only command or engine stopped.
    pub fn submit(&self, command: Command) -> Result<()> {
        match command {
            Command::Send { to, text } => {
                validate_send(&to, &text)?;
                self.send_tx.try_send((to, text)).map_err(|_| Error::Busy(Queue::Send))
            }
            Command::Answer => self.call(HandsFreeCommand::Answer),
            Command::Hangup => self.call(HandsFreeCommand::Hangup),
            Command::Reject => self.call(HandsFreeCommand::Reject),
            Command::HoldAnswer => self.call(HandsFreeCommand::HoldAnswer),
            Command::Swap => self.call(HandsFreeCommand::Swap),
            Command::Dial { number } => self.call(HandsFreeCommand::Dial(dial_number(&number)?)),
            Command::Mute
            | Command::MarkRead { .. }
            | Command::Delete { .. }
            | Command::Settings { .. }
            | Command::Reconnect
            | Command::SetDevice { .. }
            | Command::PurgeHidden
            | Command::ClearHistory
            | Command::Open { .. }
            | Command::Window
            | Command::Powered { .. }
            | Command::Discover { .. }
            | Command::Pair { .. }
            | Command::Confirm { .. }
            | Command::Connect { .. }
            | Command::Forget { .. }
            | Command::Search { .. }
            | Command::Older { .. }
            | Command::ConversationFlags { .. }
            | Command::Export { .. } => Err(Error::DaemonOnly),
            Command::Quit => Ok(()),
        }
    }

    /// Marks read on the iPhone the unread messages of conversation `key` up to `until` (MAP
    /// timestamp): at once if the MAP session is open, otherwise once it is back (while the daemon runs).
    pub fn mark_read_on_phone(&self, key: String, until: String, home: Option<Id>) {
        self.marks.add(key, until, home);
    }

    /// MAP session wake-up handle, for link monitoring.
    #[must_use]
    pub fn nudger(&self) -> Nudge {
        self.nudge.clone()
    }

    fn call(&self, command: HandsFreeCommand) -> Result<()> {
        self.hands_free_tx.try_send(command).map_err(|_| Error::Busy(Queue::Hfp))
    }

    /// Closing the channels stops the calls task cleanly; MAP is interrupted.
    pub async fn shutdown(self) {
        drop(self.hands_free_tx);
        drop(self.send_tx);
        let mut hfp = self.hfp_task;
        if tokio::time::timeout(Duration::from_secs(3), &mut hfp).await.is_err() {
            hfp.abort();
        }
        self.map_task.abort();
    }
}

/// What the MAP task works with, besides the sends.
struct Map {
    interval: Duration,
    out: UnboundedSender<Out>,
    nudge: Nudge,
    known_full: KnownFull,
    marks: Arc<Marks>,
}

/// State of the MAP task kept across sessions.
#[derive(Default)]
struct Memory {
    /// Handles already listed, per folder ([`FOLDERS`]).
    seen: [Option<HashSet<String>>; FOLDERS.len()],
    /// Failed fetches of a full text, per handle (see [`FULL_TRIES`]).
    full_failures: HashMap<String, u8>,
}

/// MAP session kept open: initial state, then polling and sends; reconnection with backoff.
/// The link state is emitted only when it changes.
async fn map_loop(address: BluetoothAddress, mut sends: mpsc::Receiver<(String, String)>, map: Map) {
    let Map { out, nudge, .. } = &map;
    let mut mem = Memory::default();
    let mut backoff = Backoff::new();
    let mut last: Option<bool> = None;
    let set_up = |last: &mut Option<bool>, up: bool| {
        if *last != Some(up) {
            *last = Some(up);
            let _ = out.send(Out::Status { link: Profile::Map, up });
        }
    };
    loop {
        match MapClient::connect(&address).await {
            Err(error) => {
                tracing::warn!("MAP: {error}");
                set_up(&mut last, false);
                if wait_or_refuse(&mut sends, &mut backoff, out, nudge).await { return; }
            }
            Ok(client) => {
                set_up(&mut last, true);
                // Wake-up emitted during the connection: already satisfied, must not shorten the next backoff.
                let _ = nudge.0.notified().now_or_never();
                let started = tokio::time::Instant::now();
                let outcome = session(&client, &mut mem, &mut sends, &map).await;
                let _ = client.close().await;
                match outcome {
                    Ok(()) => return, // send channel closed: stop
                    Err(error) => {
                        tracing::warn!("MAP lost: {error}");
                        set_up(&mut last, false);
                        // Short session = repeated failure: the backoff keeps growing.
                        if started.elapsed() >= BACKOFF_MAXIMUM {
                            backoff.reset();
                        }
                        if wait_or_refuse(&mut sends, &mut backoff, out, nudge).await { return; }
                    }
                }
            }
        }
    }
}

/// Waits for the backoff delay while refusing sends (no session); a wake-up shortens it and resets the
/// backoff. True if the channel is closed.
async fn wait_or_refuse(sends: &mut mpsc::Receiver<(String, String)>, backoff: &mut Backoff, out: &UnboundedSender<Out>, nudge: &Nudge) -> bool {
    let deadline = tokio::time::sleep(backoff.next());
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => return false,
            () = nudge.0.notified() => {
                backoff.reset();
                return false;
            }
            request = sends.recv() => match request {
                None => return true,
                Some((to, text)) => {
                    let _ = out.send(Out::Sent { to, text, ok: false, error: Some(translate!("phone not connected (MAP)").into()), timestamp: crate::core::support::timestamp::now() });
                }
            },
        }
    }
}

async fn session(client: &MapClient, mem: &mut Memory, sends: &mut mpsc::Receiver<(String, String)>, map: &Map) -> Result<()> {
    let out = &map.out;
    loop {
        for (folder, i) in FOLDERS.into_iter().zip(0..) {
            // iOS exposes an empty or unstable `sent`: its failure does not interrupt the session.
            let all = match client.list(folder).await {
                Ok(all) => all,
                Err(error) if folder.is_sent() => {
                    tracing::debug!("MAP sent: {error}");
                    continue;
                }
                Err(error) => return Err(error),
            };
            // After the SMS: the read marks apply to conversations already known.
            let flags = (!folder.is_sent()).then(|| all.clone());
            // Always found: `seen` has one slot per entry of `FOLDERS`.
            let Some(seen) = mem.seen.get_mut(i) else { continue };
            let (new, list) = match seen.as_mut() {
                None => {
                    *seen = Some(all.iter().map(|message| message.handle.clone()).collect());
                    (false, all)
                }
                Some(known) => (true, map::new_messages(known, all)),
            };
            for sms in list {
                let sms = complete(client, sms, folder, map, &mut mem.full_failures).await;
                let _ = out.send(Out::Sms { sms, folder, new });
            }
            if let Some(items) = flags {
                map.marks.apply(client, &items).await;
                let _ = out.send(Out::Flags { items });
            }
        }
        tokio::select! {
            () = tokio::time::sleep(map.interval) => {}
            // A conversation read on the PC: listed again at once, the mark applied after the listing.
            () = map.marks.wake.notified() => {}
            request = sends.recv() => match request {
                None => return Ok(()),
                Some((to, text)) => {
                    let sent = client.send(&to, &text).await;
                    let error = sent.as_ref().err().map(ToString::to_string);
                    let _ = out.send(Out::Sent { to, text, ok: sent.is_ok(), error, timestamp: crate::core::support::timestamp::now() });
                    sent?;
                }
            },
        }
    }
}

/// `sms` with its full text if the listing cut it and the history lacks it; on failure the preview
/// is kept (and logged), the SMS is published anyway, and the fetch is tried again at most
/// [`FULL_TRIES`] times in all (`failures`).
async fn complete(client: &MapClient, mut sms: Sms, folder: Folder, map: &Map, failures: &mut HashMap<String, u8>) -> Sms {
    if !sms.is_cut() || failures.get(&sms.handle).is_some_and(|&count| count >= FULL_TRIES) || (map.known_full)(&sms, folder.is_sent()) {
        return sms;
    }
    let started = std::time::Instant::now();
    match client.full_text(&sms).await {
        Ok(Some(text)) => {
            tracing::info!(bytes = text.len(), milliseconds = started.elapsed().as_millis(), "MAP: full text of a cut SMS fetched");
            failures.remove(&sms.handle);
            sms.text = text;
        }
        Ok(None) => {}
        Err(error) => {
            let count = failures.entry(sms.handle.clone()).or_default();
            *count += 1;
            tracing::warn!(attempt = *count, of = FULL_TRIES, "MAP: full text not fetched, preview kept: {error}");
        }
    }
    sms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_marks_keep_the_latest_per_conversation() {
        let marks = Marks::default();
        marks.add("a".into(), "20261015T110000".into(), None);
        marks.add("a".into(), "20261015T100000".into(), None);
        marks.add("b".into(), "20261015T090000".into(), None);
        let pending = marks.pending.lock().unwrap();
        assert_eq!(pending.len(), 2, "one per conversation");
        assert_eq!(pending["a"].until, "20261015T110000", "an older mark does not move it back");
    }

    #[test]
    fn picks_unread_of_the_conversation_up_to_the_mark() {
        let message = |handle: &str, address: &str, timestamp: &str, read: bool| Sms { handle: handle.into(), address: address.into(), timestamp: timestamp.into(), read, ..Sms::default() };
        let items = [
            message("a", "+33612345678", "20261015T100000", false),
            message("b", "06 12 34 56 78", "20261015T110000", false),
            message("c", "+33612345678", "20261015T090000", true),
            message("d", "+33612345678", "20261015T120000", false),
            message("e", "+33700000000", "20261015T100000", false),
        ];
        let fr = Some(Id::FR);
        let key = numbering::key("+33612345678", fr);
        assert_eq!(unread_up_to(&items, &key, "20261015T110000+0100", fr), ["a", "b"], "same number written differently, zone ignored");
        assert!(unread_up_to(&items, &key, "20261015T080000", fr).is_empty());
        assert!(unread_up_to(&items, "autre", "20261015T230000", fr).is_empty());
    }
}
