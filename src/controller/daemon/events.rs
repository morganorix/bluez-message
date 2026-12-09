//! Engine, setup and contact events folded into the daemon state, then published and notified.

use crate::model::protocol::{ConvFlags, Out, Profile};
use crate::model::settings::Settings;
use crate::model::sms::Sms;
use crate::model::state::{Effect, Phase, State, phone_reads, sms_peer};
use crate::service::history::History;
use crate::{model::numbering, t};

use super::Daemon;
use super::commands::settings_out;
use super::link_watch::Links;

impl Daemon {
    pub(super) async fn on_event(&mut self, o: Out) {
        let o = match o {
            Out::Flags { items } => return self.on_flags(&items),
            o => o,
        };
        let Some(dev) = self.dev.as_ref() else { return };
        if !admit(&dev.history, &o) {
            return;
        }
        // Received SMS just recorded: its conversation leaves the archive; a muted one stays out of the summary.
        let mut unarchive = None;
        if let Some((key, flags, recap, fresh)) = received(&self.state, &o) {
            self.recap += usize::from(recap);
            if flags.archived && fresh {
                unarchive = Some((key, ConvFlags { archived: false, ..flags }));
            }
        }
        let mut logs = vec![];
        for fx in self.state.apply(o.clone()) {
            if let Effect::CallEnd(e) = &fx
                && !e.number.is_empty()
            {
                if let Err(err) = dev.history.add_call(&e.number, &e.timestamp, e.kind, e.secs) {
                    tracing::warn!("call history: {err}");
                }
                logs.push(Out::CallLog { number: e.number.clone(), timestamp: e.timestamp.clone(), kind: e.kind, secs: e.secs, read: false });
            }
            if let Effect::Call(c) = &fx
                && matches!(c.phase, Phase::Active | Phase::Outgoing)
            {
                self.popin.ensure();
            }
            if let Some(fx) = for_notify(fx, &self.settings, self.state.home()) {
                let _ = self.fx_tx.send(fx);
            }
        }
        if self.state.call.is_idle()
            && let Some(h) = self.mic.take()
        {
            h.restore().await;
        }
        self.publish(o);
        for log in logs {
            self.state.apply(log.clone());
            self.hub.publish(log, true);
        }
        self.sync_links();
        if let Some((key, flags)) = unarchive {
            let _ = self.set_conv(key, flags);
        }
    }

    /// iPhone read marks (never backwards), then the summary of what the session's first listing brought.
    fn on_flags(&mut self, items: &[Sms]) {
        for (key, until) in phone_reads(items, self.state.home()) {
            if self.state.read_until(&key).is_none_or(|r| until.as_str() > r)
                && let Err(e) = self.mark_read(key, until)
            {
                tracing::debug!("read on the phone: {e}");
            }
        }
        let n = std::mem::take(&mut self.recap);
        if n > 0 && self.settings.notify_sms {
            let _ = self.fx_tx.send(Effect::Sms { from: "iPhone".to_owned(), text: t!("{0} new messages", n), reply: None });
        }
    }

    /// Setup events (adapter, search, pairing); a new pairing refreshes the paired devices.
    pub(super) async fn on_setup(&mut self, o: Out) {
        let paired = matches!(o, Out::Paired { ok: true, .. });
        self.publish(o);
        if paired {
            self.apply_publish(settings_out(&self.settings, self.addr()).await);
        }
    }

    /// Passes to the link watch what it needs to know (call, HFP, setting).
    pub(super) fn sync_links(&self) {
        let now = Links { hfp: self.state.hfp_up, call: !self.state.call.is_idle(), auto_connect: self.settings.auto_connect };
        self.links_tx.send_if_modified(|l| std::mem::replace(l, now) != now);
    }

    /// `None`: synchronisation failed (refusal, empty contacts), recorded contacts kept.
    pub(super) fn on_contacts(&mut self, list: Option<&[(String, String)]>) {
        let Some(dev) = self.dev.as_mut() else { return };
        let ok = match list.map(|l| dev.history.replace_contacts(l)) {
            Some(Ok(names)) => {
                tracing::info!(contacts = names.len(), "iPhone contacts synced");
                self.apply_publish(Out::Contacts { names });
                true
            }
            Some(Err(e)) => {
                tracing::warn!("contacts: {e}");
                false
            }
            None => false,
        };
        self.apply_publish(Out::Status { link: Profile::Pbap, up: ok });
    }
}

/// What the settings let through to Navi notifications; a ringing mobile caller gets "Quick reply".
fn for_notify(fx: Effect, s: &Settings, home: Option<numbering::Id>) -> Option<Effect> {
    match fx {
        Effect::Sms { .. } if !s.notify_sms => None,
        Effect::Sms { from, reply, .. } if s.hide_preview => Some(Effect::Sms { from, text: t!("New message").to_owned(), reply }),
        Effect::Call(_) if !s.notify_calls => None,
        Effect::Call(c) if c.phase == Phase::Incoming => {
            let reply = c.sms_number(home);
            Some(Effect::Ring(c, reply))
        }
        fx => Some(fx),
    }
}

/// Received SMS: its conversation key, its flags, whether it counts in the session summary
/// (listed, not new, unread, not muted), and whether it lifts the archive (new or unread).
fn received(state: &State, o: &Out) -> Option<(String, ConvFlags, bool, bool)> {
    let Out::Sms { sms, folder, new } = o else { return None };
    if folder.is_sent() {
        return None;
    }
    let key = state.key(sms_peer(sms, false).0);
    let flags = state.flags(&key);
    Some((key, flags, !new && !sms.read && !flags.muted, *new || !sms.read))
}

/// Filters and records: an SMS older than the history start, or already recorded, is not published.
fn admit(h: &History, o: &Out) -> bool {
    let r = match o {
        Out::Flags { .. } => Ok(false),
        Out::Sms { sms, new: false, .. } if sms.timestamp.as_str() < h.since() => Ok(false),
        Out::Sms { sms, folder, .. } => h.add_sms(sms, folder.is_sent()),
        Out::Sent { to, text, ok: true, timestamp, .. } => h.add_local_sent(to, timestamp, text).map(|_| true),
        _ => Ok(true),
    };
    r.unwrap_or_else(|e| {
        tracing::warn!("history: {e}");
        true
    })
}

#[cfg(test)]
mod tests {
    use crate::model::numbering;
    use crate::model::protocol::{ConvFlags, Out};
    use crate::model::settings::Settings;
    use crate::model::sms::Sms;
    use crate::model::state::{Effect, Phase, State};

    use super::*;

    #[test]
    fn received_sms_follows_conversation_flags() {
        use crate::model::sms::Folder;
        let sms = |handle: &str, read: bool| Sms { handle: handle.into(), address: "+33600000001".into(), timestamp: "20261015T100000".into(), text: "a".into(), read, ..Default::default() };
        let out = |sms, folder, new| Out::Sms { sms, folder, new };
        let mut st = State::default();
        st.apply(out(sms("1", true), Folder::Inbox, true));
        let key = st.convs[0].key.clone();
        let (k, flags, recap, fresh) = received(&st, &out(sms("2", false), Folder::Inbox, false)).unwrap();
        assert_eq!((k.as_str(), flags, recap, fresh), (key.as_str(), ConvFlags::default(), true, true));
        assert!(!received(&st, &out(sms("3", false), Folder::Inbox, true)).unwrap().2, "new: notified, not summed up");
        assert!(received(&st, &out(sms("3", false), Folder::Inbox, true)).unwrap().3, "new: lifts the archive");
        let late = received(&st, &out(sms("4", true), Folder::Inbox, false)).unwrap();
        assert!(!late.2, "already read");
        assert!(!late.3, "already read, listed late: stays archived");
        assert!(received(&st, &out(sms("5", false), Folder::Sent, false)).is_none());
        let both = ConvFlags { muted: true, archived: true };
        st.apply(Out::Conv { key: key.clone(), flags: both });
        assert_eq!(received(&st, &out(sms("6", false), Folder::Inbox, false)), Some((key, both, false, true)), "muted: out of the summary");
    }

    #[test]
    fn ringing_mobile_gets_quick_reply() {
        let fr = Some(numbering::Id::FR);
        let s = Settings::default();
        let ring = |number: Option<&str>, s: &Settings| {
            let mut c = crate::model::state::Call::default();
            (c.phase, c.number) = (Phase::Incoming, number.map(Into::into));
            match for_notify(Effect::Call(c), s, fr) {
                Some(Effect::Ring(_, d)) => d,
                fx => panic!("{fx:?}"),
            }
        };
        assert_eq!(ring(Some("+33 6 12 34 56 78"), &s).as_deref(), Some("+33612345678"), "mobile");
        assert_eq!(ring(Some("+33 1 23 45 67 89"), &s), None, "landline");
        assert_eq!(ring(Some("INFO"), &s), None, "not a number");
        assert_eq!(ring(None, &s), None, "hidden");
        let mut active = crate::model::state::Call::default();
        active.phase = Phase::Active;
        assert!(matches!(for_notify(Effect::Call(active), &s, fr), Some(Effect::Call(_))));
        let off = Settings { notify_calls: false, ..Settings::default() };
        assert_eq!(for_notify(Effect::Call(crate::model::state::Call::default()), &off, fr), None);
    }
}
