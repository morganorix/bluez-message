//! Read marks: unread counts, marks set on the PC or reported by the phone, and their expiry.

use std::collections::HashMap;
use std::time::Instant;

use crate::model::numbering::{self, Id};
use crate::model::protocol::Out;
use crate::model::sms::{Sms, sms_peer};
use crate::t;

use super::history_pages::Older;
use super::message::{Conv, Delivery, Msg};
use super::{Rev, State};

/// Longest wait for a page of search results or older messages: past it the reply is taken as lost.
pub const REPLY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Unread: arrived unread after the last recorded read mark.
pub(super) fn unread_count(conversation: &Conv, read_until: Option<&String>) -> usize {
    unread_where(conversation, read_until, |_| true)
}

fn unread_where(conversation: &Conv, read_until: Option<&String>, keep: impl Fn(&Msg) -> bool) -> usize {
    conversation.msgs.iter().filter(|message| message.fresh && read_until.is_none_or(|until| message.timestamp > *until) && keep(message)).count()
}

impl State {
    /// Gives up the pages asked [`REPLY_WAIT`] ago or more without a reply (lost on the way), so that
    /// they can be asked again; a search result being reached through them is given up too.
    /// Returns how long until the next page on its way expires, if any.
    pub fn expire_reads(&mut self, now: Instant) -> Option<std::time::Duration> {
        let mut soonest: Option<std::time::Duration> = None;
        let mut expired = |at: Instant| {
            let left = REPLY_WAIT.saturating_sub(now.saturating_duration_since(at));
            if left.is_zero() {
                return true;
            }
            soonest = Some(soonest.map_or(left, |soonest| soonest.min(left)));
            false
        };
        let mut lost = false;
        if let Some(at) = self.hits_asked.filter(|_| self.hits.busy)
            && expired(at)
        {
            (self.hits.busy, self.hits_asked, lost) = (false, None, true);
        }
        for older in self.older.values_mut() {
            if let Older::Asked(cursor, at) = older
                && expired(*at)
            {
                *older = Older::More(cursor.clone());
                lost = true;
            }
        }
        if lost {
            self.rev = Rev::next();
            // Pending only while its page is on its way.
            if self.jump.as_ref().is_some_and(|jump| !matches!(self.older.get(&jump.hit.key), Some(Older::Asked(..)))) {
                self.jump = None;
            }
            self.error = Some(t!("no reply from the daemon").to_owned());
        }
        soonest
    }

    /// Date up to which conversation `key` is read.
    #[must_use]
    pub fn read_until(&self, key: &str) -> Option<&str> {
        self.reads.get(key).map(String::as_str)
    }

    /// Unread calls of `c` (badge of the Calls tab).
    #[must_use]
    pub fn unread_calls(&self, conversation: &Conv) -> usize {
        if conversation.unread == 0 { 0 } else { unread_where(conversation, self.reads.get(&conversation.key), |message| message.call.is_some()) }
    }

    /// Conversation displayed: read up to its last item. `Some(until)` if something was unread
    /// (to be passed to the daemon, which records it).
    /// `calls_only`: only the calls are displayed; nothing is marked while an SMS is unread.
    pub fn mark_read(&mut self, key: &str, calls_only: bool) -> Option<String> {
        let conversation = self.convs.iter().find(|conversation| conversation.key == key && conversation.unread > 0)?;
        let read_until = self.reads.get(key);
        if calls_only && unread_where(conversation, read_until, |message| message.call.is_none()) > 0 {
            return None;
        }
        // Excluding the pending bubble: the daemon does not know it and would refuse a date past its last item.
        let until = conversation.msgs.iter().rev().find(|message| message.delivery != Delivery::Pending)?.timestamp.clone();
        self.apply(Out::Read { key: key.to_owned(), until: until.clone() });
        Some(until)
    }
}

/// Read marks reported by the iPhone (inbox listing): per conversation, the date of the latest received SMS
/// such that it and all the earlier ones are read. A conversation whose oldest listed SMS is unread gives nothing.
#[must_use]
pub fn phone_reads(items: &[Sms], home: Option<Id>) -> Vec<(String, String)> {
    let mut by_key: HashMap<String, Vec<&Sms>> = HashMap::new();
    for sms in items {
        by_key.entry(numbering::key(sms_peer(sms, false).0, home)).or_default().push(sms);
    }
    let mut out: Vec<_> = by_key
        .into_iter()
        .filter_map(|(key, mut list)| {
            list.sort_by(|first, second| first.timestamp.cmp(&second.timestamp));
            let until = list.iter().take_while(|sms| sms.read).last()?.timestamp.clone();
            Some((key, until))
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crate::model::numbering::Id;
    use crate::model::protocol::{CallKind, Out};
    use crate::model::sms::Sms;
    use crate::model::state::State;
    use crate::model::state::test_support::{hit, sms};

    use super::*;

    fn inbox(addr: &str, ts: &str, read: bool) -> Sms {
        Sms { address: addr.into(), timestamp: ts.into(), read, ..Default::default() }
    }

    #[test]
    fn reads_reported_by_the_phone() {
        assert!(phone_reads(&[], None).is_empty());
        let items = [
            inbox("0612345678", "20261015T120000", false),
            inbox("0612345678", "20261015T100000", true),
            inbox("0612345678", "20261015T110000", true),
            inbox("0698765432", "20261015T090000", false),
            inbox("0698765432", "20261015T100000", true),
        ];
        // Stops at the first unread one; an unread oldest SMS gives nothing.
        assert_eq!(phone_reads(&items, None), [("612345678".to_owned(), "20261015T110000".to_owned())]);
    }

    #[test]
    fn lost_reads_expire() {
        let mut st = State::default();
        st.search_all("été");
        drop(st.take_cmds());
        let now = Instant::now();
        assert!(st.expire_reads(now).is_some_and(|wait| wait <= REPLY_WAIT), "search on its way");
        assert!(st.hits.busy && st.error.is_none());
        assert!(st.expire_reads(now + REPLY_WAIT).is_none());
        assert!(!st.hits.busy && st.hits.query == "été" && st.error.is_some(), "search given up, kept");
        // Lost older page during a jump: page asked again later, jump given up.
        let mut st = State::default();
        st.jump(&hit(1, "20261001T080000", "ancient"));
        let first = st.take_cmds();
        assert!(!st.has_older("600000001") && st.jump.is_some());
        assert!(st.expire_reads(Instant::now() + REPLY_WAIT).is_none());
        assert!(st.has_older("600000001") && st.jump.is_none() && st.error.is_some());
        st.older("600000001");
        assert_eq!(st.take_cmds(), first, "same page asked again");
    }

    #[test]
    fn reads_survive_replay() {
        let mut st = State::default();
        st.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        st.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        assert_eq!(st.convs[0].unread, 2);
        let until = st.mark_read("612345678", false).expect("unread to send");
        assert_eq!((until.as_str(), st.convs[0].unread), ("20261015T110000", 0));
        assert_eq!(st.mark_read("612345678", false), None, "already read: nothing to send");
        // New client: snapshot replayed (unread SMS then read mark) → nothing unread.
        let mut fresh = State::default();
        fresh.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        fresh.apply(Out::Read { key: "612345678".into(), until: "20261015T100000".into() });
        fresh.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        assert_eq!(fresh.convs[0].unread, 1, "only the message after the read mark");
        fresh.apply(Out::Read { key: "612345678".into(), until: "20261015T090000".into() });
        assert_eq!(fresh.convs[0].unread, 1, "a read mark never moves back");
    }

    #[test]
    fn calls_tab_reads_and_landlines() {
        let log = |number: &str, ts: &str| Out::CallLog { number: number.into(), timestamp: ts.into(), kind: CallKind::Missed, secs: 0, read: false };
        let mut st = State::default();
        st.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        st.apply(log("0612345678", "20261015T110000"));
        assert_eq!(st.mark_read("612345678", true), None, "unread SMS hidden in the Calls tab");
        assert_eq!(st.convs[0].unread, 2);
        assert_eq!(st.unread_calls(&st.convs[0]), 1, "Calls badge: calls only");
        assert!(st.mark_read("612345678", false).is_some());
        st.apply(log("0612345678", "20261015T120000"));
        assert_eq!(st.mark_read("612345678", true).as_deref(), Some("20261015T120000"), "only calls unread");
        // Landline with calls only: out of the SMS list, unless the country is unknown.
        st.apply(log("03 89 00 00 00", "20261015T130000"));
        let fr = Some(Id::FR);
        let fixed = st.convs.iter().find(|conversation| conversation.number.starts_with("03")).unwrap();
        assert!(!fixed.textable(fr) && fixed.textable(None));
        assert_eq!(fixed.last_call().map(|message| message.timestamp.as_str()), Some("20261015T130000"));
        assert!(st.convs.iter().find(|conversation| conversation.key == "612345678").unwrap().textable(fr));
    }
}
