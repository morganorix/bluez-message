//! Sends waiting for the phone's answer, and their expiry.

use std::time::Instant;

use crate::core::support::timestamp;

use super::message::{Delivery, Msg, PENDING_MAX};
use super::{Rev, State};

impl State {
    /// Bubble shown as soon as the send is requested, pending the transfer result.
    /// A resend replaces the failed bubble with the same text.
    pub fn pending(&mut self, to: &str, text: &str) {
        self.rev = Rev::next();
        self.take_unsent(to, text, false);
        let msg = Msg { text: text.to_owned(), timestamp: timestamp::now(), outgoing: true, local: true, delivery: Delivery::Pending, asked: Some(Instant::now()), ..Msg::default() };
        self.push(to, "", msg, false);
    }

    /// Bubbles left pending too long, or all of them (`all`: link to the daemon lost): failed.
    /// `true` if some are still pending (animation to keep running).
    pub fn expire_pending(&mut self, all: bool) -> bool {
        let mut left = false;
        for message in self.convs.iter_mut().flat_map(|conversation| conversation.msgs.iter_mut()).filter(|message| message.delivery == Delivery::Pending) {
            if all || message.asked.is_none_or(|asked_at| asked_at.elapsed() > PENDING_MAX) {
                message.delivery = Delivery::Failed;
                self.rev = Rev::next();
            } else {
                left = true;
            }
        }
        left
    }

    /// Removes the failed bubble (and, if `pending`, the pending one first) with this text, replaced by the
    /// send result or by a resend; `true` if a pending bubble was removed.
    pub(super) fn take_unsent(&mut self, to: &str, text: &str, pending: bool) -> bool {
        let key = self.key(to);
        let mut was_pending = false;
        if let Some(conversation) = self.convs.iter_mut().find(|conversation| conversation.key == key) {
            let find = |delivery: Delivery| conversation.msgs.iter().position(|message| message.delivery == delivery && message.text == text);
            let i = if pending { find(Delivery::Pending).inspect(|_| was_pending = true).or_else(|| find(Delivery::Failed)) } else { find(Delivery::Failed) };
            if let Some(i) = i {
                conversation.msgs.remove(i);
            }
        }
        self.convs.retain(|conversation| !conversation.msgs.is_empty());
        was_pending
    }
}

#[cfg(test)]
mod tests {
    use crate::model::protocol::Out;
    use crate::model::state::State;
    use crate::model::state::effect::Effect;
    use crate::model::state::message::Delivery;
    use crate::model::state::test_support::sms;

    #[test]
    fn local_send_replaced_by_sent_folder() {
        let mut st = State::default();
        st.apply(Out::Sent { to: "+33712345601".into(), text: "salut".into(), ok: true, error: None, timestamp: "20261015T100000".into() });
        assert!(st.convs[0].msgs[0].local);
        st.apply(sms("9", "+33712345601", "99991231T235959", "salut", true));
        assert_eq!(st.convs[0].msgs.len(), 1);
        assert!(!st.convs[0].msgs[0].local);
    }

    fn sent(text: &str, ok: bool, ts: &str) -> Out {
        Out::Sent { to: "+33712345601".into(), text: text.into(), ok, error: (!ok).then(|| "MAP".into()), timestamp: ts.into() }
    }

    #[test]
    fn pending_then_done_or_failed_then_resent() {
        let mut st = State::default();
        st.pending("0712345601", "a");
        assert_eq!(st.convs[0].msgs[0].delivery, Delivery::Pending, "immediate bubble");
        st.apply(sent("a", true, "20261015T100000"));
        assert_eq!(st.convs[0].msgs.iter().map(|message| message.delivery).collect::<Vec<_>>(), [Delivery::Done]);
        st.pending("0712345601", "b");
        st.apply(sent("b", false, "20261015T100100"));
        let failed = st.convs[0].msgs.last().unwrap().clone();
        assert_eq!((failed.delivery, failed.timestamp.as_str()), (Delivery::Failed, "20261015T100100"));
        st.pending("0712345601", "b");
        assert_eq!(st.convs[0].msgs.len(), 2, "the resend replaces the failed bubble");
        st.apply(sent("b", true, "20261015T100200"));
        assert!(st.convs[0].msgs.iter().all(|message| message.delivery == Delivery::Done));
        assert_eq!(st.convs[0].msgs.len(), 2);
    }

    #[test]
    fn sent_folder_before_transfer_result_no_duplicate() {
        let mut st = State::default();
        st.pending("+33712345601", "a");
        st.apply(sms("9", "+33712345601", "20261015T191343", "a", true));
        st.apply(sent("a", true, "20261015T191342"));
        assert_eq!(st.convs[0].msgs.len(), 1);
        assert!(!st.convs[0].msgs[0].local);
        // Same text resent much later: recorded.
        st.apply(sent("a", true, "20261015T193000"));
        assert_eq!(st.convs[0].msgs.len(), 2);
    }

    #[test]
    fn failed_send_sets_error() {
        let mut st = State::default();
        // Failure replayed (no send tracked here): failed bubble, no banner.
        st.apply(Out::Sent { to: "+331".into(), text: "x".into(), ok: false, error: Some("MAP".into()), timestamp: String::new() });
        assert_eq!((st.convs[0].msgs[0].delivery, st.error.is_none()), (Delivery::Failed, true));
        st.pending("+331", "x");
        assert_eq!(st.convs[0].msgs.len(), 1, "the resend replaces the failure");
        st.apply(Out::Sent { to: "+331".into(), text: "x".into(), ok: false, error: Some("MAP".into()), timestamp: String::new() });
        assert!(st.error.as_deref().unwrap().contains("MAP"));
        // Two identical sends back to back: two bubbles; link loss: failed.
        st.pending("+331", "ok");
        st.pending("+331", "ok");
        assert!(!st.expire_pending(true));
        assert_eq!(st.convs[0].msgs.iter().filter(|message| message.delivery == Delivery::Failed).count(), 3);
    }

    #[test]
    fn failed_send_notifies_even_untracked() {
        let mut st = State::default();
        st.apply(Out::Contacts { names: vec![("612345678".into(), "Bob".into())] });
        let fx = st.apply(Out::Sent { to: "+33612345678".into(), text: "x".into(), ok: false, error: Some("MAP".into()), timestamp: String::new() });
        assert_eq!(fx, [Effect::Unsent { to: "Bob".into(), error: "MAP".into(), reply: Some("+33612345678".into()) }]);
        let fx = st.apply(Out::Sent { to: "+33600000001".into(), text: "x".into(), ok: false, error: None, timestamp: String::new() });
        assert!(matches!(&fx[..], [Effect::Unsent { to, reply: Some(_), .. }] if to == "+33600000001"));
    }
}
