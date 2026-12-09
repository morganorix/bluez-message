//! What a client receives on connection: the state rebuilt from the published events, within bounds.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::core::support::timestamp;
use crate::model::call::HfEvent;
use crate::model::numbering;
use crate::model::protocol::{CallKind, Item, Out, Profile};
use crate::model::sms::{Folder, SENT_ECHO_SECS, sms_peer};

const MAX_SMS: usize = 1000;

const MAX_SENT: usize = 200;

const MAX_CALL: usize = 64;

/// Call history replayed to the clients.
const MAX_LOG: usize = 500;

/// Conversations whose read mark is replayed; beyond it the oldest mark is dropped.
const MAX_READS: usize = 4096;

/// Read marks dropped together once [`MAX_READS`] is reached.
const EVICT: usize = MAX_READS / 4;

/// What a connecting client must replay. Entries are shared (`Arc`): the replay taken under
/// the hub lock copies pointers, not the phonebook.
#[derive(Debug, Default)]
pub struct Snapshot {
    status: BTreeMap<Profile, bool>,
    slc: bool,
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

fn push_capped(q: &mut VecDeque<Arc<Out>>, o: Out, cap: usize) -> Option<Arc<Out>> {
    q.push_back(Arc::new(o));
    if q.len() > cap { q.pop_front() } else { None }
}

impl Snapshot {
    /// `call_idle`: no call in progress after applying `o` (the daemon's state machine).
    pub fn record(&mut self, o: &Out, call_idle: bool) {
        match o {
            Out::Status { link, up } => {
                self.status.insert(*link, *up);
                if *link == Profile::Hfp && !up {
                    self.slc = false;
                    self.call.clear();
                }
            }
            Out::Sms { sms, folder, .. } => {
                let o = Out::Sms { sms: sms.clone(), folder: *folder, new: false };
                if !self.keys.insert((*folder, sms.handle.clone())) {
                    // Already known: the most recent version is kept (read status, etc.).
                    let same = |x: &Out| matches!(x, Out::Sms { sms: s, folder: f, .. } if f == folder && s.handle == sms.handle);
                    if let Some(slot) = self.sms.iter_mut().find(|x| same(x)) {
                        *slot = Arc::new(o);
                    }
                } else if let Some(old) = push_capped(&mut self.sms, o, MAX_SMS)
                    && let Out::Sms { sms, folder, .. } = &*old
                {
                    self.keys.remove(&(*folder, sms.handle.clone()));
                }
            }
            // Failures included: the "not sent" bubble is still there when the app reopens.
            Out::Sent { .. } => {
                push_capped(&mut self.sent, o.clone(), MAX_SENT);
            }
            Out::Deleted { key, item } => self.forget(key, item.as_ref()),
            Out::CallLog { .. } => {
                push_capped(&mut self.log, o.clone(), MAX_LOG);
            }
            Out::Contacts { .. } => self.contacts = Some(Arc::new(o.clone())),
            Out::Battery { .. } => self.battery = Some(Arc::new(o.clone())),
            Out::Settings { .. } => self.settings = Some(Arc::new(o.clone())),
            Out::Adapter { .. } => self.adapter = Some(Arc::new(o.clone())),
            Out::Found { .. } => self.found = Some(Arc::new(o.clone())),
            Out::Confirm { .. } => self.confirm = Some(Arc::new(o.clone())),
            Out::Paired { .. } => self.confirm = None,
            Out::Cleared => {
                self.sms.clear();
                self.keys.clear();
                self.sent.clear();
                self.log.clear();
                self.reads.clear();
            }
            Out::Read { key, until } => {
                if self.reads.len() >= MAX_READS && !self.reads.contains_key(key) {
                    // Oldest quarter at once: one linear pass per `MAX_READS / 4` new conversations.
                    let mut marks: Vec<(&String, &String)> = self.reads.iter().map(|(k, v)| (v, k)).collect();
                    marks.select_nth_unstable(EVICT);
                    let old: Vec<String> = marks.iter().take(EVICT).map(|(_, k)| (*k).clone()).collect();
                    for k in &old {
                        self.reads.remove(k);
                    }
                }
                let r = self.reads.entry(key.clone()).or_default();
                if until > r {
                    r.clone_from(until);
                }
            }
            Out::Muted { .. } if !call_idle => {
                self.call.retain(|c| !matches!(**c, Out::Muted { .. }));
                self.call.push(Arc::new(o.clone()));
            }
            Out::Call(HfEvent::SlcReady) => self.slc = true,
            Out::Call(_) if call_idle => self.call.clear(),
            Out::Call(_) if self.call.len() < MAX_CALL => self.call.push(Arc::new(o.clone())),
            _ => {}
        }
    }

    /// Removes what was deleted from the history (item or whole conversation).
    fn forget(&mut self, key: &str, item: Option<&Item>) {
        let home = match self.settings.as_deref() {
            Some(Out::Settings { home, .. }) => home.as_deref().and_then(numbering::parse_code),
            _ => None,
        };
        let number_key = |n: &str| numbering::key(n, home);
        let hit = |o: &Arc<Out>| match &**o {
            Out::Sms { sms, folder, .. } => {
                let sent = folder.is_sent();
                number_key(sms_peer(sms, sent).0) == key
                    && item.is_none_or(|i| !i.call && i.outgoing == sent && i.timestamp == sms.timestamp && i.text == sms.text)
            }
            // The kept send carries the PC time; the deleted item, often the phone's (`sent` return).
            Out::Sent { to, text, timestamp, .. } => {
                number_key(to) == key
                    && item.is_none_or(|i| {
                        !i.call && i.outgoing && i.text == *text
                            && (i.timestamp == *timestamp
                                || timestamp::secs(&i.timestamp).zip(timestamp::secs(timestamp)).is_some_and(|(a, b)| (a - b).abs() <= SENT_ECHO_SECS))
                    })
            }
            Out::CallLog { number, timestamp, kind, .. } => {
                number_key(number) == key && item.is_none_or(|i| i.call && i.timestamp == *timestamp && i.outgoing == (*kind == CallKind::Out))
            }
            _ => false,
        };
        let keys = &mut self.keys;
        self.sms.retain(|o| {
            let gone = hit(o);
            if gone && let Out::Sms { sms, folder, .. } = &**o {
                keys.remove(&(*folder, sms.handle.clone()));
            }
            !gone
        });
        self.sent.retain(|o| !hit(o));
        self.log.retain(|o| !hit(o));
    }

    /// Bounded by the caps above; cheap to take under the hub lock (shared entries).
    #[must_use]
    pub fn replay(&self) -> Vec<Arc<Out>> {
        // Settings first: they tell the client which device (or setup mode) the rest belongs to.
        let mut v: Vec<Arc<Out>> = [&self.settings, &self.adapter, &self.found, &self.confirm].into_iter().flatten().cloned().collect();
        v.extend(self.status.iter().map(|(link, up)| Arc::new(Out::Status { link: *link, up: *up })));
        if self.slc {
            v.push(Arc::new(Out::Call(HfEvent::SlcReady)));
        }
        v.extend(self.battery.iter().cloned());
        v.extend(self.contacts.iter().cloned());
        v.extend(self.sms.iter().cloned());
        v.extend(self.log.iter().cloned());
        v.extend(self.sent.iter().cloned());
        v.extend(self.reads.iter().map(|(key, until)| Arc::new(Out::Read { key: key.clone(), until: until.clone() })));
        v.extend(self.call.iter().cloned());
        v
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HfEvent;
    use crate::model::protocol::{CallKind, Item, Out, Profile};
    use crate::model::sms::{Folder, Sms};
    use crate::service::ipc::test_support::{ind, sms};

    use super::*;

    fn replayed(s: &Snapshot) -> Vec<Out> {
        s.replay().iter().map(|o| (**o).clone()).collect()
    }

    #[test]
    fn snapshot_replays_state_without_new_flags() {
        let mut s = Snapshot::default();
        s.record(&Out::Status { link: Profile::Hfp, up: true }, true);
        s.record(&Out::Call(HfEvent::SlcReady), true);
        s.record(&sms("1", true), true);
        s.record(&sms("1", true), true); // duplicate: replaces without duplicating
        s.record(&Out::Call(HfEvent::IncomingCall), false);
        s.record(&Out::Error { msg: "x".into() }, false);
        let r = replayed(&s);
        assert_eq!(
            r,
            [Out::Status { link: Profile::Hfp, up: true }, Out::Call(HfEvent::SlcReady), sms("1", false), Out::Call(HfEvent::IncomingCall)]
        );
        // End of call: nothing of the call is replayed any more.
        s.record(&ind("callsetup", 0), true);
        assert_eq!(replayed(&s).len(), 3);
        // HFP link lost: SLC forgotten.
        s.record(&Out::Status { link: Profile::Hfp, up: false }, true);
        assert!(!replayed(&s).contains(&Out::Call(HfEvent::SlcReady)));
    }

    #[test]
    fn snapshot_forgets_deleted_and_keeps_failures() {
        let mut s = Snapshot::default();
        let mut a = Sms { handle: "1".into(), address: "+33612345678".into(), timestamp: "20261015T100000".into(), text: "a".into(), ..Default::default() };
        s.record(&Out::Sms { sms: a.clone(), folder: Folder::Inbox, new: true }, true);
        a.handle = "2".into();
        a.text = "b".into();
        s.record(&Out::Sms { sms: a, folder: Folder::Inbox, new: true }, true);
        let fail = Out::Sent { to: "0612345678".into(), text: "c".into(), ok: false, error: None, timestamp: "20261015T110000".into() };
        s.record(&fail, true);
        s.record(&Out::CallLog { number: "0612345678".into(), timestamp: "20261015T120000".into(), kind: CallKind::Out, secs: 3, read: false }, true);
        assert_eq!(replayed(&s).len(), 4, "send failure replayed");
        let item = Item { timestamp: "20261015T100000".into(), text: "a".into(), outgoing: false, call: false };
        s.record(&Out::Deleted { key: "612345678".into(), item: Some(item) }, true);
        assert_eq!(replayed(&s).len(), 3);
        assert!(!s.keys.contains(&(Folder::Inbox, "1".into())));
        s.record(&Out::Deleted { key: "612345678".into(), item: None }, true);
        assert!(replayed(&s).is_empty());
    }

    #[test]
    fn snapshot_forgets_by_country_key() {
        let mut s = Snapshot::default();
        let settings = Out::Settings {
            settings: crate::model::settings::Settings::default(),
            langs: vec![],
            devices: vec![],
            device: Some("00:11:22:33:44:55".parse().unwrap()),
            home: Some("fr".into()),
            auto: Some("fr".into()),
        };
        s.record(&settings, true);
        s.record(&Out::CallLog { number: "03 89 00 00 00".into(), timestamp: "20261015T120000".into(), kind: CallKind::Out, secs: 3, read: false }, true);
        s.record(&Out::Deleted { key: "+33389000000".into(), item: None }, true);
        assert_eq!(replayed(&s), [settings], "conversation keyed in E.164 forgotten");
    }

    #[test]
    fn snapshot_replays_setup_after_settings() {
        let mut s = Snapshot::default();
        let addr: crate::model::address::BtAddr = "00:11:22:33:44:55".parse().unwrap();
        let settings = Out::Settings { settings: crate::model::settings::Settings::default(), langs: vec![], devices: vec![], device: None, home: None, auto: None };
        let adapter = Out::Adapter { present: true, powered: true, discovering: false };
        let confirm = Out::Confirm { addr: addr.clone(), passkey: 123_456 };
        s.record(&Out::Status { link: Profile::Map, up: false }, true);
        s.record(&adapter, true);
        s.record(&confirm, true);
        s.record(&settings, true);
        assert_eq!(replayed(&s), [settings.clone(), adapter.clone(), confirm, Out::Status { link: Profile::Map, up: false }]);
        // Pairing over: the confirmation is no longer replayed.
        s.record(&Out::Paired { addr, ok: true, error: None }, true);
        assert_eq!(replayed(&s), [settings, adapter, Out::Status { link: Profile::Map, up: false }]);
    }

    #[test]
    fn snapshot_caps_read_marks_dropping_oldest() {
        let mut s = Snapshot::default();
        let read = |k: usize, until: &str| Out::Read { key: format!("+3361234{k:04}"), until: until.into() };
        s.record(&read(0, "20260101T000000"), true);
        for k in 1..MAX_READS {
            s.record(&read(k, "20260601T000000"), true);
        }
        s.record(&read(MAX_READS, "20260701T000000"), true);
        assert_eq!(s.reads.len(), MAX_READS - EVICT + 1);
        assert!(!s.reads.contains_key("+33612340000"), "oldest mark dropped");
        assert!(s.reads.contains_key(&format!("+3361234{MAX_READS:04}")), "new mark kept");
        // Updating a known conversation never evicts.
        let len = s.reads.len();
        let known = s.reads.keys().next().cloned().unwrap();
        s.record(&Out::Read { key: known, until: "20260801T000000".into() }, true);
        assert_eq!(s.reads.len(), len);
    }

    #[test]
    fn snapshot_replays_last_battery() {
        let mut s = Snapshot::default();
        s.record(&Out::Battery { percent: Some(80) }, true);
        s.record(&Out::Battery { percent: Some(79) }, true);
        assert_eq!(replayed(&s), [Out::Battery { percent: Some(79) }]);
        s.record(&Out::Battery { percent: None }, true);
        assert_eq!(replayed(&s), [Out::Battery { percent: None }]);
    }

    #[test]
    fn snapshot_skips_open() {
        let mut s = Snapshot::default();
        s.record(&Out::Open { number: Some("+331".into()) }, true);
        assert!(replayed(&s).is_empty());
    }

    #[test]
    fn snapshot_caps_sms() {
        let mut s = Snapshot::default();
        for i in 0..MAX_SMS + 5 {
            s.record(&sms(&i.to_string(), false), true);
        }
        assert_eq!(s.sms.len(), MAX_SMS);
        assert_eq!(s.keys.len(), MAX_SMS);
        assert!(!s.keys.contains(&(Folder::Inbox, "0".into())));
    }
}
