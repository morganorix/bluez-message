//! Interface state, UI-free (testable): conversations, call, links.
//! [`State::apply`] folds in an engine event and returns the effects to notify.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::core::support::timestamp;
use crate::model::numbering::{self, Id};
use crate::model::phone::fold;
use crate::model::protocol::{CallKind, Command, ConversationFlags, Out, Profile};
use crate::model::sms::SENT_ECHO_SECONDS;
use crate::translate;

use history_pages::{Jump, Older};
use reads::unread_count;

pub use crate::model::phone::matches;
pub use crate::model::sms::sms_peer;

mod message;
mod effect;
mod call;
mod device;
mod conversation;
mod history_pages;
mod sending;
mod reads;
#[cfg(test)]
mod test_support;

pub use call::{Call, Phase, shown_number};
pub use device::{Adapter, Pairing, PublishedSettings};
pub use effect::{Effect, Ended};
pub use history_pages::{FOCUS_FOR, Focus, Hits, OLDER_PAGE};
pub use message::{Conversation, Delivery, Message, PENDING_MAXIMUM};
pub use reads::{REPLY_WAIT, phone_reads};

/// Revision of a [`State`]'s conversations and contacts, unique in the process: two states never
/// share one, so a cache keyed by it (thread fold, contact search) cannot outlive its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Revision(u64);

impl Revision {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for Revision {
    fn default() -> Self {
        Self::next()
    }
}

#[derive(Default)]
pub struct State {
    /// Sorted by last message, most recent first.
    pub conversations: Vec<Conversation>,
    pub map_up: bool,
    pub hfp_up: bool,
    pub service_level_connection: bool,
    /// Last contacts synchronisation: `None` before the first attempt.
    pub pbap: Option<bool>,
    /// Phone battery level (0..=100), `None` if unknown.
    pub battery: Option<u8>,
    pub call: Call,
    pub error: Option<String>,
    /// Report of a command (purge…), displayed without alarm.
    pub info: Option<String>,
    /// Settings published by the daemon (`None`: not received yet).
    pub settings: Option<PublishedSettings>,
    pub pairing: Pairing,
    /// `error` comes from a link (`Out::Error`): cleared when a link comes back.
    link_error: bool,
    handles: HashSet<String>,
    /// iPhone contacts: number key → name.
    names: HashMap<String, String>,
    /// Full contacts (name, number, folded name), sorted by name: lookup of a correspondent.
    book: Vec<(String, String, String)>,
    /// Read up to (MAP timestamp), per conversation; recorded by the daemon.
    reads: HashMap<String, String>,
    /// Muted / archived conversations (absent: neither); recorded by the daemon.
    flags: HashMap<String, ConversationFlags>,
    /// Changes with every change made through the methods (not through direct access to `convs`).
    revision: Revision,
    pub hits: Hits,
    /// When the page of `hits` on its way was asked.
    hits_asked: Option<Instant>,
    pub focus: Option<Focus>,
    /// Per conversation key; absent: not asked yet.
    older: HashMap<String, Older>,
    jump: Option<Jump>,
    /// Commands to send to the daemon, see [`State::take_commands`].
    out: Vec<Command>,
}

impl State {
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Country numbers are read with, as published by the daemon.
    #[must_use]
    pub fn home(&self) -> Option<Id> {
        self.settings.as_ref().and_then(|preferences| preferences.home)
    }

    /// Grouping key of `number` (see [`numbering::key`]).
    #[must_use]
    pub fn key(&self, number: &str) -> String {
        numbering::key(number, self.home())
    }

    pub fn apply(&mut self, event: Out) -> Vec<Effect> {
        self.revision = Revision::next();
        match event {
            Out::Sms { sms, folder, new } => self.on_sms(sms, folder.is_sent(), new),
            Out::Sent { to, text, ok: true, timestamp, .. } => {
                self.take_unsent(&to, &text, true);
                // Already came back through the `sent` folder (phone clock): no duplicate.
                let echo = self.conversation(&self.key(&to)).is_some_and(|conversation| {
                    let sent_at = timestamp::seconds(&timestamp);
                    conversation.messages.iter().any(|message| {
                        message.outgoing && !message.local && message.call.is_none() && message.text == text
                            && timestamp::seconds(&message.timestamp).zip(sent_at).is_some_and(|(stored_at, echoed_at)| (stored_at - echoed_at).abs() <= SENT_ECHO_SECONDS)
                    })
                });
                if !echo {
                    self.push(&to, "", Message { text, timestamp, outgoing: true, local: true, ..Message::default() }, false);
                }
                vec![]
            }
            Out::CallLog { number, timestamp, kind, seconds, read } => {
                let message = Message { timestamp, outgoing: kind == CallKind::Out, call: Some((kind, seconds)), ..Message::default() };
                self.push(&number, "", message, kind == CallKind::Missed && !read);
                vec![]
            }
            Out::Contacts { names } => {
                self.names = names.iter().map(|(number, name)| (self.key(number), name.clone())).collect();
                self.book = names.into_iter().map(|(number, name)| (fold(&name), name, number)).map(|(folded, name, number)| (name, number, folded)).collect();
                self.book.sort_by(|first, second| first.2.cmp(&second.2));
                for conversation in &mut self.conversations {
                    if let Some(name) = self.names.get(&conversation.key) {
                        conversation.name = name.clone();
                    }
                }
                self.call.name = self.call.number.as_deref().and_then(|number| self.name_of(number));
                vec![]
            }
            Out::Muted { on } => self.set_muted(on),
            Out::Read { key, until } => {
                let read_until = self.reads.entry(key.clone()).or_default();
                if until > *read_until {
                    *read_until = until;
                }
                if let Some(conversation) = self.conversations.iter_mut().find(|conversation| conversation.key == key) {
                    conversation.unread = unread_count(conversation, self.reads.get(&key));
                }
                vec![]
            }
            Out::Sent { to, text, error, timestamp, .. } => {
                // Banner only for a send tracked here (not for an old failure replayed on connection).
                if self.take_unsent(&to, &text, true) {
                    self.error = Some(translate!("SMS not sent: {0}", error.as_deref().unwrap_or(translate!("unknown error"))));
                    self.link_error = false;
                }
                let timestamp = if timestamp.is_empty() { timestamp::now() } else { timestamp };
                let unsent = Effect::Unsent {
                    to: self.name_of(&to).unwrap_or_else(|| to.clone()),
                    error: error.unwrap_or_else(|| translate!("unknown error").to_owned()),
                    reply: Some(crate::model::phone::strip_separators(&to)).filter(|number| crate::model::bmessage::validate_number(number).is_ok()),
                };
                self.push(&to, "", Message { text, timestamp, outgoing: true, local: true, delivery: Delivery::Failed, ..Message::default() }, false);
                vec![unsent]
            }
            Out::Deleted { key, item } => {
                self.delete(&key, item.as_ref());
                vec![]
            }
            Out::Conversation { key, flags } => {
                if flags == ConversationFlags::default() {
                    self.flags.remove(&key);
                } else {
                    self.flags.insert(key, flags);
                }
                vec![]
            }
            Out::Status { link: Profile::Pbap, up } => {
                self.pbap = Some(up);
                vec![]
            }
            Out::Status { up: true, .. } if self.link_error => {
                self.error = None;
                self.link_error = false;
                self.apply(event)
            }
            Out::Battery { percent } => {
                self.battery = percent.filter(|preferences| *preferences <= 100);
                vec![]
            }
            Out::Status { link: Profile::Map, up } => {
                self.map_up = up;
                self.forget_pbap();
                vec![]
            }
            Out::Status { link: Profile::Hfp, up } => {
                self.hfp_up = up;
                self.forget_pbap();
                if up {
                    return vec![];
                }
                self.service_level_connection = false;
                self.end_call()
            }
            Out::Call(call_event) => {
                let before = self.call.view();
                let effects = self.on_call(call_event);
                self.call_changed(&before, effects)
            }
            Out::Error { message } => {
                self.error = Some(message);
                self.link_error = true;
                vec![]
            }
            Out::Info { message } => {
                self.info = Some(message);
                vec![]
            }
            Out::Settings { settings, langs, devices, device, home, auto } => {
                let (home, auto) = (home.as_deref().and_then(numbering::parse_code), auto.as_deref().and_then(numbering::parse_code));
                self.settings = Some(PublishedSettings { settings, langs, devices, device, home, auto });
                vec![]
            }
            // Call in progress kept: only the history is cleared.
            Out::Cleared => {
                self.conversations.clear();
                self.reads.clear();
                self.handles.clear();
                self.older.clear();
                (self.hits, self.focus, self.jump) = (Hits::default(), None, None);
                vec![]
            }
            Out::Adapter { present, powered, discovering } => {
                self.pairing.adapter = Some(Adapter { present, powered, discovering });
                vec![]
            }
            Out::Found { devices } => {
                self.pairing.found = devices;
                vec![]
            }
            Out::Confirm { address, passkey } => {
                self.pairing.confirm = Some((address, passkey));
                vec![]
            }
            Out::Paired { address, ok, error } => {
                self.pairing.confirm = None;
                let outcome = if ok { Ok(()) } else { Err(error.unwrap_or_default()) };
                self.pairing.paired = Some((address, outcome));
                vec![]
            }
            Out::Hits { query, items, next } => {
                if query == self.hits.query && self.hits.busy {
                    self.hits.items.extend(items);
                    (self.hits.next, self.hits.busy) = (next, false);
                }
                vec![]
            }
            Out::Older { key, items, next } => {
                self.on_older(&key, items, next);
                vec![]
            }
            Out::Exported { path } => vec![Effect::Exported(Ok(path))],
            Out::ExportFailed { message } => vec![Effect::Exported(Err(message))],
            // Never leaves the daemon.
            Out::Flags { .. } | Out::Open { .. } => vec![],
        }
    }

    /// Commands queued for the daemon (search, older pages), in order.
    pub fn take_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.out)
    }

    /// The iPhone is gone (MAP and HFP down): the last contacts sync no longer says anything.
    fn forget_pbap(&mut self) {
        if !self.map_up && !self.hfp_up {
            self.pbap = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::protocol::{Out, Profile};
    use crate::model::state::effect::Effect;

    use super::*;

    #[test]
    fn pbap_status_keeps_link_error() {
        let mut state = State::default();
        assert_eq!(state.pbap, None);
        state.apply(Out::Error { message: "service unavailable".into() });
        state.apply(Out::Status { link: Profile::Pbap, up: true });
        assert_eq!((state.error.as_deref(), state.pbap), (Some("service unavailable"), Some(true)));
        state.apply(Out::Status { link: Profile::Pbap, up: false });
        assert_eq!(state.pbap, Some(false));
    }

    #[test]
    fn pbap_forgotten_once_the_iphone_is_gone() {
        let mut state = State::default();
        state.apply(Out::Status { link: Profile::Map, up: true });
        state.apply(Out::Status { link: Profile::Hfp, up: true });
        state.apply(Out::Status { link: Profile::Pbap, up: true });
        state.apply(Out::Status { link: Profile::Map, up: false });
        assert_eq!(state.pbap, Some(true), "HFP still up");
        state.apply(Out::Status { link: Profile::Hfp, up: false });
        assert_eq!(state.pbap, None);
    }

    #[test]
    fn link_up_clears_link_error() {
        let mut state = State::default();
        state.apply(Out::Error { message: "service unavailable".into() });
        state.apply(Out::Status { link: Profile::Hfp, up: true });
        assert_eq!((state.error.as_deref(), state.hfp_up), (None, true));
        state.pending("+331", "x");
        state.apply(Out::Sent { to: "+331".into(), text: "x".into(), ok: false, error: None, timestamp: String::new() });
        state.apply(Out::Status { link: Profile::Map, up: true });
        assert!(state.error.is_some());
    }

    #[test]
    fn battery_bounded() {
        let mut state = State::default();
        assert!(state.apply(Out::Battery { percent: Some(42) }).is_empty());
        assert_eq!(state.battery, Some(42));
        state.apply(Out::Battery { percent: Some(101) });
        assert_eq!(state.battery, None, "out of range");
    }

    #[test]
    fn export_result_is_notified_not_bannered() {
        let mut state = State::default();
        assert_eq!(state.apply(Out::Exported { path: "/tmp/x.json".into() }), [Effect::Exported(Ok("/tmp/x.json".into()))]);
        assert_eq!(state.apply(Out::ExportFailed { message: "x".into() }), [Effect::Exported(Err("x".into()))]);
        assert!(state.info.is_none() && state.error.is_none());
    }
}
