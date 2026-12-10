//! What a client receives on connection: the state rebuilt from the published events, within bounds.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::core::support::timestamp;
use crate::model::call::HandsFreeEvent;
use crate::model::numbering;
use crate::model::protocol::{CallKind, Item, Out, Profile};
use crate::model::sms::{Folder, SENT_ECHO_SECONDS, sms_peer};

const MAXIMUM_SMS: usize = 1000;
const MAXIMUM_SENT: usize = 200;
const MAXIMUM_CALL: usize = 64;

/// Call history replayed to the clients.
const MAXIMUM_LOG: usize = 500;

/// Conversations whose read mark is replayed; beyond it the oldest mark is dropped.
const MAXIMUM_READS: usize = 4096;

/// Read marks dropped together once [`MAXIMUM_READS`] is reached.
const EVICT: usize = MAXIMUM_READS / 4;

/// What a connecting client must replay. Entries are shared (`Arc`): the replay taken under
/// the hub lock copies pointers, not the phonebook.
#[derive(Debug, Default)]
pub struct Snapshot {
    status: BTreeMap<Profile, bool>,
    service_level_connection: bool,
    sms: VecDeque<Arc<Out>>,
    keys: HashSet<(Folder, String)>,
    sent: VecDeque<Arc<Out>>,
    /// Events of the current call; cleared when the call ends.
    call: Vec<Arc<Out>>,
    log: VecDeque<Arc<Out>>,
    contacts: Option<Arc<Out>>,
    battery: Option<Arc<Out>>,
    settings: Option<Arc<Out>>,
    adapter: Option<Arc<Out>>,
    found: Option<Arc<Out>>,
    /// Passkey awaiting an answer; cleared by the end of the pairing.
    confirm: Option<Arc<Out>>,
    /// Read up to, per conversation.
    reads: BTreeMap<String, String>,
}

fn push_capped(queue: &mut VecDeque<Arc<Out>>, event: Out, cap: usize) -> Option<Arc<Out>> {
    queue.push_back(Arc::new(event));
    if queue.len() > cap { queue.pop_front() } else { None }
}

impl Snapshot {
    /// `call_idle`: no call in progress after applying `event` (the daemon's state machine).
    pub fn record(&mut self, event: &Out, call_idle: bool) {
        match event {
            Out::Status { link, up } => {
                self.status.insert(*link, *up);
                if *link == Profile::Hfp && !up {
                    self.service_level_connection = false;
                    self.call.clear();
                }
            }
            Out::Sms { sms, folder, .. } => {
                let event = Out::Sms { sms: sms.clone(), folder: *folder, new: false };
                if !self.keys.insert((*folder, sms.handle.clone())) {
                    // Already known: the most recent version is kept (read status, etc.).
                    let same = |candidate: &Out| matches!(candidate, Out::Sms { sms: stored, folder: stored_folder, .. } if stored_folder == folder && stored.handle == sms.handle);
                    if let Some(slot) = self.sms.iter_mut().find(|candidate| same(candidate)) {
                        *slot = Arc::new(event);
                    }
                } else if let Some(old) = push_capped(&mut self.sms, event, MAXIMUM_SMS)
                    && let Out::Sms { sms, folder, .. } = &*old
                {
                    self.keys.remove(&(*folder, sms.handle.clone()));
                }
            }
            // Failures included: the "not sent" bubble is still there when the app reopens.
            Out::Sent { .. } => {
                push_capped(&mut self.sent, event.clone(), MAXIMUM_SENT);
            }
            Out::Deleted { key, item } => self.forget(key, item.as_ref()),
            Out::CallLog { .. } => {
                push_capped(&mut self.log, event.clone(), MAXIMUM_LOG);
            }
            Out::Contacts { .. } => self.contacts = Some(Arc::new(event.clone())),
            Out::Battery { .. } => self.battery = Some(Arc::new(event.clone())),
            Out::Settings { .. } => self.settings = Some(Arc::new(event.clone())),
            Out::Adapter { .. } => self.adapter = Some(Arc::new(event.clone())),
            Out::Found { .. } => self.found = Some(Arc::new(event.clone())),
            Out::Confirm { .. } => self.confirm = Some(Arc::new(event.clone())),
            Out::Paired { .. } => self.confirm = None,
            Out::Cleared => {
                self.sms.clear();
                self.keys.clear();
                self.sent.clear();
                self.log.clear();
                self.reads.clear();
            }
            Out::Read { key, until } => {
                if self.reads.len() >= MAXIMUM_READS && !self.reads.contains_key(key) {
                    // Oldest quarter at once: one linear pass per `MAXIMUM_READS / 4` new conversations.
                    let mut marks: Vec<(&String, &String)> = self.reads.iter().map(|(mark_key, mark_until)| (mark_until, mark_key)).collect();
                    marks.select_nth_unstable(EVICT);
                    let old: Vec<String> = marks.iter().take(EVICT).map(|(_, old_key)| (*old_key).clone()).collect();
                    for old_key in &old {
                        self.reads.remove(old_key);
                    }
                }
                let read_until = self.reads.entry(key.clone()).or_default();
                if until > read_until {
                    read_until.clone_from(until);
                }
            }
            Out::Muted { .. } if !call_idle => {
                self.call.retain(|stored| !matches!(**stored, Out::Muted { .. }));
                self.call.push(Arc::new(event.clone()));
            }
            Out::Call(HandsFreeEvent::ServiceLevelConnectionReady) => self.service_level_connection = true,
            Out::Call(_) if call_idle => self.call.clear(),
            Out::Call(_) if self.call.len() < MAXIMUM_CALL => self.call.push(Arc::new(event.clone())),
            _ => {}
        }
    }

    /// Removes what was deleted from the history (item or whole conversation).
    fn forget(&mut self, key: &str, item: Option<&Item>) {
        let home = match self.settings.as_deref() {
            Some(Out::Settings { home, .. }) => home.as_deref().and_then(numbering::parse_code),
            _ => None,
        };
        let number_key = |number: &str| numbering::key(number, home);
        let hit = |event: &Arc<Out>| match &**event {
            Out::Sms { sms, folder, .. } => {
                let sent = folder.is_sent();
                number_key(sms_peer(sms, sent).0) == key
                    && item.is_none_or(|wanted| !wanted.call && wanted.outgoing == sent && wanted.timestamp == sms.timestamp && wanted.text == sms.text)
            }
            // The kept send carries the PC time; the deleted item, often the phone's (`sent` return).
            Out::Sent { to, text, timestamp, .. } => {
                number_key(to) == key
                    && item.is_none_or(|wanted| {
                        !wanted.call && wanted.outgoing && wanted.text == *text
                            && (wanted.timestamp == *timestamp
                                || timestamp::seconds(&wanted.timestamp).zip(timestamp::seconds(timestamp)).is_some_and(|(sent_at, other_at)| (sent_at - other_at).abs() <= SENT_ECHO_SECONDS))
                    })
            }
            Out::CallLog { number, timestamp, kind, .. } => {
                number_key(number) == key && item.is_none_or(|wanted| wanted.call && wanted.timestamp == *timestamp && wanted.outgoing == (*kind == CallKind::Out))
            }
            _ => false,
        };
        let keys = &mut self.keys;
        self.sms.retain(|event| {
            let gone = hit(event);
            if gone && let Out::Sms { sms, folder, .. } = &**event {
                keys.remove(&(*folder, sms.handle.clone()));
            }
            !gone
        });
        self.sent.retain(|event| !hit(event));
        self.log.retain(|event| !hit(event));
    }

    /// Bounded by the caps above; cheap to take under the hub lock (shared entries).
    #[must_use]
    pub fn replay(&self) -> Vec<Arc<Out>> {
        // Settings first: they tell the client which device (or setup mode) the rest belongs to.
        let mut events: Vec<Arc<Out>> = [&self.settings, &self.adapter, &self.found, &self.confirm].into_iter().flatten().cloned().collect();
        events.extend(self.status.iter().map(|(link, up)| Arc::new(Out::Status { link: *link, up: *up })));
        if self.service_level_connection {
            events.push(Arc::new(Out::Call(HandsFreeEvent::ServiceLevelConnectionReady)));
        }
        events.extend(self.battery.iter().cloned());
        events.extend(self.contacts.iter().cloned());
        events.extend(self.sms.iter().cloned());
        events.extend(self.log.iter().cloned());
        events.extend(self.sent.iter().cloned());
        events.extend(self.reads.iter().map(|(key, until)| Arc::new(Out::Read { key: key.clone(), until: until.clone() })));
        events.extend(self.call.iter().cloned());
        events
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HandsFreeEvent;
    use crate::model::protocol::{CallKind, Item, Out, Profile};
    use crate::model::sms::{Folder, Sms};
    use crate::service::ipc::test_support::{indicator, sms};

    use super::*;

    fn replayed(snapshot: &Snapshot) -> Vec<Out> {
        snapshot.replay().iter().map(|event| (**event).clone()).collect()
    }

    #[test]
    fn snapshot_replays_state_without_new_flags() {
        let mut snapshot = Snapshot::default();
        snapshot.record(&Out::Status { link: Profile::Hfp, up: true }, true);
        snapshot.record(&Out::Call(HandsFreeEvent::ServiceLevelConnectionReady), true);
        snapshot.record(&sms("1", true), true);
        snapshot.record(&sms("1", true), true); // duplicate: replaces without duplicating
        snapshot.record(&Out::Call(HandsFreeEvent::IncomingCall), false);
        snapshot.record(&Out::Error { message: "x".into() }, false);
        let read_until = replayed(&snapshot);
        assert_eq!(
            read_until,
            [Out::Status { link: Profile::Hfp, up: true }, Out::Call(HandsFreeEvent::ServiceLevelConnectionReady), sms("1", false), Out::Call(HandsFreeEvent::IncomingCall)]
        );
        // End of call: nothing of the call is replayed any more.
        snapshot.record(&indicator("callsetup", 0), true);
        assert_eq!(replayed(&snapshot).len(), 3);
        // HFP link lost: SLC forgotten.
        snapshot.record(&Out::Status { link: Profile::Hfp, up: false }, true);
        assert!(!replayed(&snapshot).contains(&Out::Call(HandsFreeEvent::ServiceLevelConnectionReady)));
    }

    #[test]
    fn snapshot_forgets_deleted_and_keeps_failures() {
        let mut snapshot = Snapshot::default();
        let mut message = Sms { handle: "1".into(), address: "+33612345678".into(), timestamp: "20261015T100000".into(), text: "a".into(), ..Default::default() };
        snapshot.record(&Out::Sms { sms: message.clone(), folder: Folder::Inbox, new: true }, true);
        message.handle = "2".into();
        message.text = "b".into();
        snapshot.record(&Out::Sms { sms: message, folder: Folder::Inbox, new: true }, true);
        let fail = Out::Sent { to: "0612345678".into(), text: "c".into(), ok: false, error: None, timestamp: "20261015T110000".into() };
        snapshot.record(&fail, true);
        snapshot.record(&Out::CallLog { number: "0612345678".into(), timestamp: "20261015T120000".into(), kind: CallKind::Out, seconds: 3, read: false }, true);
        assert_eq!(replayed(&snapshot).len(), 4, "send failure replayed");
        let item = Item { timestamp: "20261015T100000".into(), text: "a".into(), outgoing: false, call: false };
        snapshot.record(&Out::Deleted { key: "612345678".into(), item: Some(item) }, true);
        assert_eq!(replayed(&snapshot).len(), 3);
        assert!(!snapshot.keys.contains(&(Folder::Inbox, "1".into())));
        snapshot.record(&Out::Deleted { key: "612345678".into(), item: None }, true);
        assert!(replayed(&snapshot).is_empty());
    }

    #[test]
    fn snapshot_forgets_by_country_key() {
        let mut snapshot = Snapshot::default();
        let settings = Out::Settings {
            settings: crate::model::settings::Settings::default(),
            langs: vec![],
            devices: vec![],
            device: Some("00:11:22:33:44:55".parse().unwrap()),
            home: Some("fr".into()),
            auto: Some("fr".into()),
        };
        snapshot.record(&settings, true);
        snapshot.record(&Out::CallLog { number: "03 89 00 00 00".into(), timestamp: "20261015T120000".into(), kind: CallKind::Out, seconds: 3, read: false }, true);
        snapshot.record(&Out::Deleted { key: "+33389000000".into(), item: None }, true);
        assert_eq!(replayed(&snapshot), [settings], "conversation keyed in E.164 forgotten");
    }

    #[test]
    fn snapshot_replays_setup_after_settings() {
        let mut snapshot = Snapshot::default();
        let address: crate::model::address::BluetoothAddress = "00:11:22:33:44:55".parse().unwrap();
        let settings = Out::Settings { settings: crate::model::settings::Settings::default(), langs: vec![], devices: vec![], device: None, home: None, auto: None };
        let adapter = Out::Adapter { present: true, powered: true, discovering: false };
        let confirm = Out::Confirm { address: address.clone(), passkey: 123_456 };
        snapshot.record(&Out::Status { link: Profile::Map, up: false }, true);
        snapshot.record(&adapter, true);
        snapshot.record(&confirm, true);
        snapshot.record(&settings, true);
        assert_eq!(replayed(&snapshot), [settings.clone(), adapter.clone(), confirm, Out::Status { link: Profile::Map, up: false }]);
        // Pairing over: the confirmation is no longer replayed.
        snapshot.record(&Out::Paired { address, ok: true, error: None }, true);
        assert_eq!(replayed(&snapshot), [settings, adapter, Out::Status { link: Profile::Map, up: false }]);
    }

    #[test]
    fn snapshot_caps_read_marks_dropping_oldest() {
        let mut snapshot = Snapshot::default();
        let read = |index: usize, until: &str| Out::Read { key: format!("+3361234{index:04}"), until: until.into() };
        snapshot.record(&read(0, "20260101T000000"), true);
        for index in 1..MAXIMUM_READS {
            snapshot.record(&read(index, "20260601T000000"), true);
        }
        snapshot.record(&read(MAXIMUM_READS, "20260701T000000"), true);
        assert_eq!(snapshot.reads.len(), MAXIMUM_READS - EVICT + 1);
        assert!(!snapshot.reads.contains_key("+33612340000"), "oldest mark dropped");
        assert!(snapshot.reads.contains_key(&format!("+3361234{MAXIMUM_READS:04}")), "new mark kept");
        // Updating a known conversation never evicts.
        let length = snapshot.reads.len();
        let known = snapshot.reads.keys().next().cloned().unwrap();
        snapshot.record(&Out::Read { key: known, until: "20260801T000000".into() }, true);
        assert_eq!(snapshot.reads.len(), length);
    }

    #[test]
    fn snapshot_replays_last_battery() {
        let mut snapshot = Snapshot::default();
        snapshot.record(&Out::Battery { percent: Some(80) }, true);
        snapshot.record(&Out::Battery { percent: Some(79) }, true);
        assert_eq!(replayed(&snapshot), [Out::Battery { percent: Some(79) }]);
        snapshot.record(&Out::Battery { percent: None }, true);
        assert_eq!(replayed(&snapshot), [Out::Battery { percent: None }]);
    }

    #[test]
    fn snapshot_skips_open() {
        let mut snapshot = Snapshot::default();
        snapshot.record(&Out::Open { number: Some("+331".into()) }, true);
        assert!(replayed(&snapshot).is_empty());
    }

    #[test]
    fn snapshot_caps_sms() {
        let mut snapshot = Snapshot::default();
        for i in 0..MAXIMUM_SMS + 5 {
            snapshot.record(&sms(&i.to_string(), false), true);
        }
        assert_eq!(snapshot.sms.len(), MAXIMUM_SMS);
        assert_eq!(snapshot.keys.len(), MAXIMUM_SMS);
        assert!(!snapshot.keys.contains(&(Folder::Inbox, "0".into())));
    }
}
