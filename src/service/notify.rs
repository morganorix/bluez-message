//! "Navi" notifications (pleamar server) in a dedicated thread: a slow server does not freeze the UI.
//! Raw `org.freedesktop.Notifications` calls on one session connection, whose signals (card actions)
//! come back as a [`Command`] through `on_command`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::{Connection, Variant, block_on};

use crate::model::protocol::Command;
use crate::model::state::{Call, Effect, Phase};
use crate::translate;

const APP: &str = "Navi";
const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Answer delay granted to the notification server for each call.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// The text of an SMS is controlled by the sender: neutralises the body markup of servers that support it.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The summary is plain text by the specification, but some servers read markup in it too: a contact name
/// is controlled by whoever wrote the contact card. `<` and `>` (the only characters that open a tag)
/// become look-alikes; `&` stays, since a compliant server would show `&amp;` as is.
fn defuse_summary(text: &str) -> String {
    text.replace('<', "‹").replace('>', "›")
}

/// Ringing bubble refresh: a replacement restarts the pleamar card's delay.
const TICK: Duration = Duration::from_secs(1);
/// SMS notifications remembered for `CloseAll`; the oldest are forgotten (closed by the server or the user long ago).
const KEPT: usize = 64;

/// Ends once every sender is dropped and the pending effects are applied.
pub fn spawn(effects: Receiver<Effect>, on_command: impl Fn(Command) + Clone + Send + 'static) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut notifier = Notifier { link: None, markup: false, shared: Arc::default(), on_command, ringing: None };
        loop {
            match effects.recv_timeout(TICK) {
                Ok(Effect::Sms { from, text, reply }) => notifier.sms(&from, &text, reply),
                Ok(Effect::Unsent { to, error, reply }) => notifier.sms(&translate!("SMS not sent to {0}", to), &error, reply),
                Ok(Effect::Call(call)) => notifier.ring(&call, None),
                Ok(Effect::Ring(call, reply)) => notifier.ring(&call, reply),
                Ok(Effect::CallEnd(_)) => notifier.hang_up(),
                Ok(Effect::Exported(result)) => exported(&result),
                Ok(Effect::CloseAll) => {
                    notifier.hang_up();
                    notifier.close_all();
                }
                Err(RecvTimeoutError::Timeout) => notifier.tick(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        notifier.hang_up();
    })
}

/// A notification to show (`Notify` arguments); plain text, the summary never holds markup ([`defuse_summary`]).
struct Card<'a> {
    summary: &'a str,
    body: &'a str,
    icon: &'a str,
    /// Key, label pairs.
    actions: Vec<&'a str>,
    /// Card replaced in place; 0 = new one.
    replaces: u32,
    /// Critical urgency, never expires (ringing bubble).
    critical: bool,
}

impl Card<'_> {
    /// Shows the card on `connection` (`markup`: the server reads it in the body); returns its id and the unique name of
    /// the server.
    fn show(&self, connection: &Connection, markup: bool) -> zbus::Result<(u32, Option<String>)> {
        let body = if markup { escape(self.body) } else { self.body.to_owned() };
        let summary = defuse_summary(self.summary);
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        if self.critical {
            hints.insert("urgency", Variant::U8(2));
        }
        let expire = if self.critical { 0i32 } else { -1 };
        let message = block_on(connection.call_method(Some(DEST), PATH, Some(DEST), "Notify", &(APP, self.replaces, self.icon, summary, body, &self.actions, hints, expire)))?;
        let id: u32 = message.body().deserialize()?;
        Ok((id, message.header().sender().map(ToString::to_string)))
    }
}

/// SMS cards shown, oldest first, with the number their "Reply" action opens.
#[derive(Default)]
struct Cards {
    shown: VecDeque<(u32, Option<String>)>,
}

impl Cards {
    /// Remembers card `id`; returns the oldest one forgotten beyond [`KEPT`], to close.
    fn push(&mut self, id: u32, reply: Option<String>) -> Option<u32> {
        let old = if self.shown.len() == KEPT { self.shown.pop_front().map(|(id, _)| id) } else { None };
        self.shown.push_back((id, reply));
        old
    }

    /// Card `id` closed (action, expiry, ×): forgotten; returns the number of its "Reply" action, if any.
    fn closed(&mut self, id: u32) -> Option<String> {
        let i = self.shown.iter().position(|(card_id, _)| *card_id == id)?;
        self.shown.remove(i).and_then(|(_, reply)| reply)
    }
}

/// State read by the signal listener.
#[derive(Default)]
struct Shared {
    /// Unique name of the server that showed the last card: the only sender of signals listened to.
    server: Mutex<Option<String>>,
    cards: Mutex<Cards>,
    /// Ringing bubble id; 0 = none. Reset to 0 by the listener on close (button, ×).
    bubble: AtomicU32,
    /// Number "Quick reply" opens, read by the listener when pressed: the number (CLIP) can arrive after the
    /// first display.
    reply: Mutex<Option<String>>,
}

impl Shared {
    /// Signal about card `id` (`action` when a button was pressed, `None` once closed): its commands.
    fn signal(&self, id: u32, action: Option<&str>) -> Vec<Command> {
        // Bubble closed (button or ×): released before the command, the resulting state creates a new one.
        if id != 0 && self.bubble.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            let reply = self.reply.lock().unwrap_or_else(PoisonError::into_inner).clone();
            return action.map(|clicked| bubble_commands(clicked, reply)).unwrap_or_default();
        }
        let number = self.cards.lock().unwrap_or_else(PoisonError::into_inner).closed(id);
        match (action, number) {
            (Some("reply"), Some(number)) => vec![Command::Open { number: Some(number) }],
            _ => vec![],
        }
    }
}

/// Commands of bubble button `action`; rejected first: the window must not wait for the end of the ringing.
fn bubble_commands(action: &str, reply: Option<String>) -> Vec<Command> {
    match action {
        "answer" => vec![Command::Answer],
        "reject" => vec![Command::Reject],
        "quick_reply" => std::iter::once(Command::Reject).chain(reply.map(|number| Command::Open { number: Some(number) })).collect(),
        _ => vec![],
    }
}

/// SMS cards and the ringing bubble (Answer / Decline, and Quick reply when the caller is a mobile), replaced in
/// place (same id) while it rings; answered, outgoing: the `bluez-msg-call` window takes over, the bubble closes.
/// One session connection: a single thread receives the server's signals (broadcast or sent to the sender only).
struct Notifier<F> {
    /// Opened at the first card (the session bus may come up after the daemon); `None` again after a failure.
    link: Option<Connection>,
    /// The server of `link` reads markup in the body.
    markup: bool,
    shared: Arc<Shared>,
    on_command: F,
    /// Caller displayed while ringing; `None`: no bubble.
    ringing: Option<String>,
}

impl<F: Fn(Command) + Clone + Send + 'static> Notifier<F> {
    /// Session connection, opened with its listener if needed.
    fn connection(&mut self) -> zbus::Result<Connection> {
        if let Some(link) = &self.link {
            return Ok(link.clone());
        }
        let connection = session()?;
        listen(&connection, Arc::clone(&self.shared), self.on_command.clone())?;
        self.markup = markup(&connection);
        self.link = Some(connection.clone());
        Ok(connection)
    }

    /// Shows `card`; returns its id.
    fn show(&mut self, card: &Card<'_>) -> zbus::Result<u32> {
        let shown = self.connection().and_then(|connection| card.show(&connection, self.markup));
        match shown {
            Ok((id, server)) => {
                *self.shared.server.lock().unwrap_or_else(PoisonError::into_inner) = server;
                Ok(id)
            }
            Err(error) => Err(self.failed(error)),
        }
    }

    /// A broken connection is closed, which ends its listener, and reopened at the next card; a server's
    /// error reply (no notification server, timeout) keeps it: no new connection or listener per card.
    fn failed(&mut self, error: zbus::Error) -> zbus::Error {
        if !matches!(error, zbus::Error::MethodError(..) | zbus::Error::FDO(_))
            && let Some(link) = self.link.take()
            && let Err(close) = block_on(link.close())
        {
            tracing::debug!("notification connection close: {close}");
        }
        error
    }

    /// Shows the card; with `reply`, a "Reply" action that opens the conversation.
    fn sms(&mut self, from: &str, text: &str, reply: Option<String>) {
        let actions = if reply.is_some() { vec!["reply", translate!("Reply")] } else { vec![] };
        let card = Card { summary: from, body: text, icon: "phone", actions, replaces: 0, critical: false };
        match self.show(&card) {
            Ok(id) => {
                let old = self.shared.cards.lock().unwrap_or_else(PoisonError::into_inner).push(id, reply);
                if let Some(old) = old {
                    self.close(old);
                }
            }
            Err(error) => tracing::warn!("SMS notification: {error}"),
        }
    }

    fn close_all(&mut self) {
        let shown = std::mem::take(&mut self.shared.cards.lock().unwrap_or_else(PoisonError::into_inner).shown);
        for (id, _) in shown {
            self.close(id);
        }
    }

    fn ring(&mut self, call: &Call, reply: Option<String>) {
        if call.phase != Phase::Incoming {
            self.hang_up();
            return;
        }
        let number = call.caller("\n");
        *self.shared.reply.lock().unwrap_or_else(PoisonError::into_inner) = reply;
        self.display(&number);
        self.ringing = Some(number);
    }

    /// Keeps the bubble displayed; a closed one (button, ×) is not recreated.
    fn tick(&mut self) {
        if let Some(number) = self.ringing.clone()
            && self.shared.bubble.load(Ordering::Acquire) != 0
        {
            self.display(&number);
        }
    }

    fn hang_up(&mut self) {
        self.ringing = None;
        *self.shared.reply.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let id = self.shared.bubble.swap(0, Ordering::AcqRel);
        if id != 0 {
            self.close(id);
        }
    }

    fn display(&mut self, number: &str) {
        let mut actions = vec!["answer", translate!("Answer"), "reject", translate!("Decline")];
        if self.shared.reply.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
            actions.extend(["quick_reply", translate!("QUICK REPLY")]);
        }
        // Same id: pleamar updates the card without making it drop again.
        let replaces = self.shared.bubble.load(Ordering::Acquire);
        let card = Card { summary: translate!("Incoming call"), body: number, icon: "call-start", actions, replaces, critical: true };
        match self.show(&card) {
            // Closed by the listener meanwhile: left at 0, the button's command is under way.
            Ok(id) => {
                let _ = self.shared.bubble.compare_exchange(replaces, id, Ordering::AcqRel, Ordering::Acquire);
            }
            Err(error) => tracing::warn!("call notification: {error}"),
        }
    }

    /// Already closed (expired, dismissed): the server ignores it. Reconnects if needed: a ringing bubble
    /// must not outlive the call.
    fn close(&mut self, id: u32) {
        if let Err(error) = self.connection().and_then(|connection| close_on(&connection, id)) {
            tracing::debug!("closing notification: {}", self.failed(error));
        }
    }
}

/// Listens to the notification signals on `connection` in a thread that ends when the connection closes.
/// `on_command` must not block: this thread drives the signal stream.
fn listen(connection: &Connection, shared: Arc<Shared>, on_command: impl Fn(Command) + Send + 'static) -> zbus::Result<()> {
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(DEST).path(PATH).build()?;
    let signals = block_on(zbus::MessageStream::for_match_rule(rule, connection, std::num::NonZeroUsize::new(KEPT)))?;
    let closing = connection.clone();
    thread::spawn(move || block_on(async move {
        let mut signals = std::pin::pin!(signals.take_until(closing.closed()));
        while let Some(received) = signals.next().await {
            let message = match received {
                Ok(message) => message,
                Err(error) => {
                    tracing::debug!("notification signal: {error}");
                    continue;
                }
            };
            let header = message.header();
            let server = shared.server.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if server.is_none() || header.sender().map(ToString::to_string) != server {
                continue;
            }
            let commands = match header.member().map(zbus::names::MemberName::as_str) {
                Some("ActionInvoked") => match message.body().deserialize::<(u32, &str)>() {
                    Ok((id, action)) => shared.signal(id, Some(action)),
                    Err(_) => continue,
                },
                Some("NotificationClosed") => match message.body().deserialize::<(u32, u32)>() {
                    Ok((id, _reason)) => shared.signal(id, None),
                    Err(_) => continue,
                },
                _ => continue,
            };
            for command in commands {
                on_command(command);
            }
        }
    }));
    Ok(())
}

/// Plain card for the result of a history export, on its own connection (GUI or daemon).
pub fn exported(result: &Result<String, String>) {
    let (summary, body, icon) = match result {
        Ok(path) => (translate!("History exported"), path, "document-save"),
        Err(message) => (translate!("History not exported"), message, "dialog-error"),
    };
    let card = Card { summary, body, icon, actions: vec![], replaces: 0, critical: false };
    if let Err(error) = session().and_then(|connection| card.show(&connection, markup(&connection))) {
        tracing::warn!("export notification: {error}");
    }
}

/// Session bus connection whose method calls fail past [`CALL_TIMEOUT`] (hung server).
fn session() -> zbus::Result<Connection> {
    block_on(zbus::connection::Builder::session().method_timeout(CALL_TIMEOUT).build())
}

/// The server announces `body-markup`; without an answer, plain text: entities would show literally.
fn markup(connection: &Connection) -> bool {
    block_on(connection.call_method(Some(DEST), PATH, Some(DEST), "GetCapabilities", &()))
        .and_then(|reply| reply.body().deserialize::<Vec<String>>())
        .is_ok_and(|caps| caps.iter().any(|capability| capability == "body-markup"))
}

fn close_on(connection: &Connection, id: u32) -> zbus::Result<()> {
    block_on(connection.call_method(Some(DEST), PATH, Some(DEST), "CloseNotification", &(id,)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_cannot_open_a_tag() {
        assert_eq!(defuse_summary("<a href=\"x\">Bob</a> & Co"), "‹a href=\"x\"›Bob‹/a› & Co");
        assert_eq!(defuse_summary("Paul & Marie"), "Paul & Marie");
    }

    #[test]
    fn escapes_markup() {
        assert_eq!(escape("<a href=x>&</a>"), "&lt;a href=x&gt;&amp;&lt;/a&gt;");
    }

    #[test]
    fn caller_name() {
        let mut call = Call::default();
        assert_eq!(call.caller("\n"), translate!("Hidden number"));
        call.number = Some(String::new());
        assert_eq!(call.caller("\n"), translate!("Hidden number"));
        call.number = Some("+331".into());
        assert_eq!(call.caller("\n"), "+331");
        call.name = Some("Bob".into());
        assert_eq!(call.caller("\n"), "Bob\n+331");
    }

    #[test]
    fn cards_map_ids_to_numbers_within_bounds() {
        let mut cards = Cards::default();
        assert_eq!(cards.push(1, Some("+33600000001".into())), None);
        assert_eq!(cards.push(2, None), None);
        assert_eq!(cards.closed(2), None);
        // Reply action then close signal: opened once.
        assert_eq!(cards.closed(1).as_deref(), Some("+33600000001"));
        assert_eq!(cards.closed(1), None);
        for id in 10..10 + u32::try_from(KEPT).unwrap() {
            assert_eq!(cards.push(id, Some("+33600000002".into())), None);
        }
        // Beyond KEPT, the oldest is forgotten and handed back to close.
        assert_eq!(cards.push(99, None), Some(10));
        assert_eq!(cards.closed(10), None);
        assert_eq!(cards.shown.len(), KEPT);
    }

    #[test]
    fn bubble_buttons_reject_first() {
        let number = || Some("+33600000001".to_owned());
        assert_eq!(bubble_commands("answer", number()), vec![Command::Answer]);
        assert_eq!(bubble_commands("reject", number()), vec![Command::Reject]);
        assert_eq!(bubble_commands("quick_reply", number()), vec![Command::Reject, Command::Open { number: number() }]);
        // Number unknown when pressed: the call is still declined.
        assert_eq!(bubble_commands("quick_reply", None), vec![Command::Reject]);
        assert_eq!(bubble_commands("unknown", number()), vec![]);
    }

    #[test]
    fn signals_route_bubble_then_cards() {
        let shared = Shared::default();
        shared.bubble.store(7, Ordering::Release);
        shared.cards.lock().unwrap().push(8, Some("+33600000002".into()));
        // Button then close signal: one command only, the bubble is released.
        assert_eq!(shared.signal(7, Some("answer")), vec![Command::Answer]);
        assert_eq!(shared.signal(7, None), vec![]);
        assert_eq!(shared.bubble.load(Ordering::Acquire), 0);
        // A bubble closed by × sends nothing.
        shared.bubble.store(9, Ordering::Release);
        assert_eq!(shared.signal(9, None), vec![]);
        assert_eq!(shared.signal(8, Some("reply")), vec![Command::Open { number: Some("+33600000002".into()) }]);
        assert_eq!(shared.signal(8, Some("reply")), vec![]);
        assert_eq!(shared.signal(0, Some("reply")), vec![]);
    }
}
