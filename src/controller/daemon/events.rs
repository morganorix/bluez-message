//! Engine, setup and contact events folded into the daemon state, then published and notified.

use crate::model::protocol::{ConversationFlags, Out, Profile};
use crate::model::settings::Settings;
use crate::model::sms::Sms;
use crate::model::state::{Effect, Phase, State, phone_reads, sms_peer};
use crate::service::history::History;
use crate::{model::numbering, translate};

use super::Daemon;
use super::commands::settings_out;
use super::link_watch::Links;

impl Daemon {
    pub(super) async fn on_event(&mut self, event: Out) {
        let event = match event {
            Out::Flags { items } => return self.on_flags(&items),
            event => event,
        };
        let Some(device) = self.device.as_ref() else { return };
        if !admit(&device.history, &event) {
            return;
        }
        // Received SMS just recorded: its conversation leaves the archive; a muted one stays out of the summary.
        let mut unarchive = None;
        if let Some((key, flags, recap, fresh)) = received(&self.state, &event) {
            self.recap += usize::from(recap);
            if flags.archived && fresh {
                unarchive = Some((key, ConversationFlags { archived: false, ..flags }));
            }
        }
        let mut logs = vec![];
        for effect in self.state.apply(event.clone()) {
            if let Effect::CallEnd(ended) = &effect
                && !ended.number.is_empty()
            {
                if let Err(err) = device.history.add_call(&ended.number, &ended.timestamp, ended.kind, ended.seconds) {
                    tracing::warn!("call history: {err}");
                }
                logs.push(Out::CallLog { number: ended.number.clone(), timestamp: ended.timestamp.clone(), kind: ended.kind, seconds: ended.seconds, read: false });
            }
            if let Effect::Call(call) = &effect
                && matches!(call.phase, Phase::Active | Phase::Outgoing)
            {
                self.popin.ensure();
            }
            if let Some(effect) = for_notify(effect, &self.settings, self.state.home()) {
                let _ = self.effects_tx.send(effect);
            }
        }
        if self.state.call.is_idle()
            && let Some(held) = self.microphone.take()
        {
            held.restore().await;
        }
        self.publish(event);
        for log in logs {
            self.state.apply(log.clone());
            self.hub.publish(log, true);
        }
        self.sync_links();
        if let Some((key, flags)) = unarchive {
            let _ = self.set_conversation(key, flags);
        }
    }

    /// iPhone read marks (never backwards), then the summary of what the session's first listing brought.
    fn on_flags(&mut self, items: &[Sms]) {
        for (key, until) in phone_reads(items, self.state.home()) {
            if self.state.read_until(&key).is_none_or(|read| until.as_str() > read)
                && let Err(ended) = self.mark_read(key, until)
            {
                tracing::debug!("read on the phone: {ended}");
            }
        }
        let count = std::mem::take(&mut self.recap);
        if count > 0 && self.settings.notify_sms {
            let _ = self.effects_tx.send(Effect::Sms { from: "iPhone".to_owned(), text: translate!("{0} new messages", count), reply: None });
        }
    }

    /// Setup events (adapter, search, pairing); a new pairing refreshes the paired devices.
    pub(super) async fn on_setup(&mut self, event: Out) {
        let paired = matches!(event, Out::Paired { ok: true, .. });
        self.publish(event);
        if paired {
            self.apply_publish(settings_out(&self.settings, self.address()).await);
        }
    }

    /// Passes to the link watch what it needs to know (call, HFP, setting).
    pub(super) fn sync_links(&self) {
        let now = Links { hfp: self.state.hfp_up, call: !self.state.call.is_idle(), auto_connect: self.settings.auto_connect };
        self.links_tx.send_if_modified(|links| std::mem::replace(links, now) != now);
    }

    /// `None`: synchronisation failed (refusal, empty contacts), recorded contacts kept.
    pub(super) fn on_contacts(&mut self, list: Option<&[(String, String)]>) {
        let Some(device) = self.device.as_mut() else { return };
        let ok = match list.map(|contacts| device.history.replace_contacts(contacts)) {
            Some(Ok(names)) => {
                tracing::info!(contacts = names.len(), "iPhone contacts synced");
                self.apply_publish(Out::Contacts { names });
                true
            }
            Some(Err(ended)) => {
                tracing::warn!("contacts: {ended}");
                false
            }
            None => false,
        };
        self.apply_publish(Out::Status { link: Profile::Pbap, up: ok });
    }
}

/// What the settings let through to Navi notifications; a ringing mobile caller gets "Quick reply".
fn for_notify(effect: Effect, settings: &Settings, home: Option<numbering::Id>) -> Option<Effect> {
    match effect {
        Effect::Sms { .. } if !settings.notify_sms => None,
        Effect::Sms { from, reply, .. } if settings.hide_preview => Some(Effect::Sms { from, text: translate!("New message").to_owned(), reply }),
        Effect::Call(_) if !settings.notify_calls => None,
        Effect::Call(call) if call.phase == Phase::Incoming => {
            let reply = call.sms_number(home);
            Some(Effect::Ring(call, reply))
        }
        effect => Some(effect),
    }
}

/// Received SMS: its conversation key, its flags, whether it counts in the session summary
/// (listed, not new, unread, not muted), and whether it lifts the archive (new or unread).
fn received(state: &State, event: &Out) -> Option<(String, ConversationFlags, bool, bool)> {
    let Out::Sms { sms, folder, new } = event else { return None };
    if folder.is_sent() {
        return None;
    }
    let key = state.key(sms_peer(sms, false).0);
    let flags = state.flags(&key);
    Some((key, flags, !new && !sms.read && !flags.muted, *new || !sms.read))
}

/// Filters and records: an SMS older than the history start, or already recorded, is not published.
fn admit(history: &History, event: &Out) -> bool {
    let result = match event {
        Out::Flags { .. } => Ok(false),
        Out::Sms { sms, new: false, .. } if sms.timestamp.as_str() < history.since() => Ok(false),
        Out::Sms { sms, folder, .. } => history.add_sms(sms, folder.is_sent()),
        Out::Sent { to, text, ok: true, timestamp, .. } => history.add_local_sent(to, timestamp, text).map(|_| true),
        _ => Ok(true),
    };
    result.unwrap_or_else(|ended| {
        tracing::warn!("history: {ended}");
        true
    })
}

#[cfg(test)]
mod tests {
    use crate::model::numbering;
    use crate::model::protocol::{ConversationFlags, Out};
    use crate::model::settings::Settings;
    use crate::model::sms::Sms;
    use crate::model::state::{Effect, Phase, State};

    use super::*;

    #[test]
    fn received_sms_follows_conversation_flags() {
        use crate::model::sms::Folder;
        let sms = |handle: &str, read: bool| Sms { handle: handle.into(), address: "+33600000001".into(), timestamp: "20261015T100000".into(), text: "a".into(), read, ..Default::default() };
        let out = |sms, folder, new| Out::Sms { sms, folder, new };
        let mut state = State::default();
        state.apply(out(sms("1", true), Folder::Inbox, true));
        let key = state.conversations[0].key.clone();
        let (peer_key, flags, recap, fresh) = received(&state, &out(sms("2", false), Folder::Inbox, false)).unwrap();
        assert_eq!((peer_key.as_str(), flags, recap, fresh), (key.as_str(), ConversationFlags::default(), true, true));
        assert!(!received(&state, &out(sms("3", false), Folder::Inbox, true)).unwrap().2, "new: notified, not summed up");
        assert!(received(&state, &out(sms("3", false), Folder::Inbox, true)).unwrap().3, "new: lifts the archive");
        let late = received(&state, &out(sms("4", true), Folder::Inbox, false)).unwrap();
        assert!(!late.2, "already read");
        assert!(!late.3, "already read, listed late: stays archived");
        assert!(received(&state, &out(sms("5", false), Folder::Sent, false)).is_none());
        let both = ConversationFlags { muted: true, archived: true };
        state.apply(Out::Conversation { key: key.clone(), flags: both });
        assert_eq!(received(&state, &out(sms("6", false), Folder::Inbox, false)), Some((key, both, false, true)), "muted: out of the summary");
    }

    #[test]
    fn ringing_mobile_gets_quick_reply() {
        let fr = Some(numbering::Id::FR);
        let settings = Settings::default();
        let ring = |number: Option<&str>, settings: &Settings| {
            let mut call = crate::model::state::Call::default();
            (call.phase, call.number) = (Phase::Incoming, number.map(Into::into));
            match for_notify(Effect::Call(call), settings, fr) {
                Some(Effect::Ring(_, device)) => device,
                effects => panic!("{effects:?}"),
            }
        };
        assert_eq!(ring(Some("+33 6 12 34 56 78"), &settings).as_deref(), Some("+33612345678"), "mobile");
        assert_eq!(ring(Some("+33 1 23 45 67 89"), &settings), None, "landline");
        assert_eq!(ring(Some("INFO"), &settings), None, "not a number");
        assert_eq!(ring(None, &settings), None, "hidden");
        let mut active = crate::model::state::Call::default();
        active.phase = Phase::Active;
        assert!(matches!(for_notify(Effect::Call(active), &settings, fr), Some(Effect::Call(_))));
        let off = Settings { notify_calls: false, ..Settings::default() };
        assert_eq!(for_notify(Effect::Call(crate::model::state::Call::default()), &off, fr), None);
    }
}
