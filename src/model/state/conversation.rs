//! Conversations: received and sent SMS, contact names, deletion, flags and search by name.

use crate::model::phone::Query;
use crate::model::protocol::{ConvFlags, Item};
use crate::model::sms::{Sms, sms_peer};

use super::effect::Effect;
use super::message::{Conv, Msg};
use super::reads::unread_count;
use super::{Rev, State};

impl State {
    /// Contacts matching `q` (name, number), at most `max`, kept by `keep(number, conversation)`.
    #[must_use]
    pub fn search(&self, query: &str, max: usize, keep: impl Fn(&str, Option<&Conv>) -> bool) -> Vec<(&str, &str)> {
        if query.trim().is_empty() {
            return vec![];
        }
        let query = Query::new(query);
        self.book
            .iter()
            .filter(|(_, num, folded)| query.hits(folded, num) && keep(num, self.conv(&self.key(num))))
            .take(max)
            .map(|(name, number, _)| (name.as_str(), number.as_str()))
            .collect()
    }

    /// Removes an item, or the whole conversation (`None`); an emptied conversation disappears.
    pub fn delete(&mut self, key: &str, item: Option<&Item>) {
        self.rev = Rev::next();
        if let Some(conversation) = self.convs.iter_mut().find(|conversation| conversation.key == key)
            && let Some(item) = item
        {
            if let Some(i) = conversation.msgs.iter().position(|message| message.is(item)) {
                conversation.msgs.remove(i);
            }
            conversation.unread = unread_count(conversation, self.reads.get(key));
            if !conversation.msgs.is_empty() {
                self.convs.sort_by(|first, second| second.last_stamp().cmp(first.last_stamp()));
                return;
            }
        }
        self.convs.retain(|conversation| conversation.key != key);
        // As the daemon: its flags go with the whole conversation, not with its last item.
        if item.is_none() {
            self.flags.remove(key);
        }
    }

    /// Muted / archived state of conversation `key`.
    #[must_use]
    pub fn flags(&self, key: &str) -> ConvFlags {
        self.flags.get(key).copied().unwrap_or_default()
    }

    #[must_use]
    pub fn conv(&self, key: &str) -> Option<&Conv> {
        self.convs.iter().find(|conversation| conversation.key == key)
    }

    pub(super) fn on_sms(&mut self, sms: Sms, sent: bool, new: bool) -> Vec<Effect> {
        if !self.handles.insert(sms.handle.clone()) {
            return vec![];
        }
        let (number, name) = sms_peer(&sms, sent);
        let (number, name) = (number.to_owned(), name.to_owned());
        let msg = Msg { text: sms.text.clone(), timestamp: sms.timestamp.clone(), outgoing: sent, ..Msg::default() };
        if sent {
            // If the message sent from the app comes back through polling, it replaces the local entry.
            let key = self.key(&number);
            if let Some(conversation) = self.convs.iter_mut().find(|conversation| conversation.key == key)
                && let Some(i) = conversation.msgs.iter().position(|message| message.local && message.text == msg.text)
            {
                conversation.msgs.remove(i);
            }
        }
        self.push(&number, &name, msg, !sent && !sms.read);
        if new && !sent && !self.flags(&self.key(&number)).muted {
            let reply = Some(crate::model::phone::strip_separators(&number)).filter(|number| crate::model::bmessage::validate_number(number).is_ok());
            let from = self.name_of(&number).or((!sms.sender.is_empty()).then_some(sms.sender)).unwrap_or(number);
            let text = crate::model::attachment::shown(&sms.text).unwrap_or(sms.text);
            return vec![Effect::Sms { from, text, reply }];
        }
        vec![]
    }

    /// Contact name for this number.
    #[must_use]
    pub fn name_of(&self, number: &str) -> Option<String> {
        self.names.get(&self.key(number)).cloned()
    }

    pub(super) fn push(&mut self, number: &str, name: &str, msg: Msg, unread: bool) {
        let key = self.key(number);
        let known = self.names.get(&key);
        let name = known.map_or(name, String::as_str);
        let i = if let Some(i) = self.convs.iter().position(|conversation| conversation.key == key) {
            i
        } else {
            self.convs.push(Conv { key, number: number.to_owned(), name: String::new(), msgs: vec![], unread: 0 });
            self.convs.len() - 1
        };
        #[expect(clippy::indexing_slicing, reason = "`i` was just found in `convs` or is the entry just pushed")]
        let conversation = &mut self.convs[i];
        // The contact name wins over the MAP name.
        if (conversation.name.is_empty() || known.is_some()) && !name.is_empty() && name != number {
            name.clone_into(&mut conversation.name);
        }
        // Messages sorted by date: binary search, after those with the same date.
        let at = conversation.msgs.partition_point(|message| message.timestamp <= msg.timestamp);
        conversation.msgs.insert(at, Msg { fresh: unread, ..msg });
        conversation.unread = unread_count(conversation, self.reads.get(&conversation.key));
        // Only this conversation is out of place: the stable sort detects the sorted runs, linear cost.
        self.convs.sort_by(|first, second| second.last_stamp().cmp(first.last_stamp()));
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HfEvent;
    use crate::model::protocol::{CallKind, ConvFlags, Out};
    use crate::model::sms::{Folder, Sms};
    use crate::model::state::State;
    use crate::model::state::effect::Effect;
    use crate::model::state::message::Conv;
    use crate::model::state::test_support::{shown, sms};

    #[test]
    fn groups_and_sorts_conversations() {
        let mut st = State::default();
        st.apply(sms("1", "+33712345601", "20261015T100000", "a", false));
        st.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        st.apply(sms("3", "07 12 34 56 01", "20261015T120000", "c", true));
        st.apply(sms("3", "07 12 34 56 01", "20261015T120000", "c", true)); // duplicate ignored
        assert_eq!(st.convs.len(), 2);
        assert_eq!(st.convs[0].key, "712345601");
        assert_eq!(st.convs[0].msgs.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(st.convs[0].name, "Alice");
        assert_eq!(st.convs[0].unread, 1);
    }

    #[test]
    fn delete_message_or_conversation() {
        let mut st = State::default();
        st.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        st.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        st.apply(sms("3", "0700000000", "20261015T090000", "c", false));
        let item = st.conv("612345678").unwrap().msgs[1].item();
        st.apply(Out::Deleted { key: "612345678".into(), item: Some(item) });
        let conversation = st.conv("612345678").unwrap();
        assert_eq!((conversation.msgs.len(), conversation.unread), (1, 1));
        st.apply(Out::Deleted { key: "612345678".into(), item: None });
        assert!(st.conv("612345678").is_none());
        let item = st.convs[0].msgs[0].item();
        st.delete("700000000", Some(&item));
        assert!(st.convs.is_empty(), "emptied conversation removed");
    }

    #[test]
    fn new_inbox_sms_notifies() {
        let mut st = State::default();
        let Out::Sms { sms, .. } = sms("1", "+331234", "t", "yo", false) else { unreachable!() };
        let fx = st.apply(Out::Sms { sms, folder: Folder::Inbox, new: true });
        assert_eq!(fx, [Effect::Sms { from: "Alice".into(), text: "yo".into(), reply: Some("+331234".into()) }]);
        // Alphanumeric sender: nothing to reply to.
        let Out::Sms { sms: received, .. } = self::sms("2", "INFO", "t", "code", false) else { unreachable!() };
        let fx = st.apply(Out::Sms { sms: received, folder: Folder::Inbox, new: true });
        assert!(matches!(&fx[..], [Effect::Sms { reply: None, .. }]));
    }

    #[test]
    fn photo_placeholder_notifies_a_label() {
        let mut st = State::default();
        let Out::Sms { sms: received, .. } = sms("1", "+331234", "t", "Attachment: 1 Photo", false) else { unreachable!() };
        let fx = st.apply(Out::Sms { sms: received, folder: Folder::Inbox, new: true });
        let label = crate::model::attachment::label(crate::model::attachment::Kind::Photo, 1);
        assert!(matches!(&fx[..], [Effect::Sms { text, .. }] if *text == label), "{fx:?}");
        assert_eq!(st.convs[0].msgs[0].text, "Attachment: 1 Photo", "original kept");
    }

    #[test]
    fn contacts_name_convs_calls_and_log() {
        let mut st = State::default();
        st.apply(sms("1", "+33612345678", "20261015T100000", "a", false));
        st.apply(Out::Contacts { names: vec![("612345678".into(), "Bob".into())] });
        assert_eq!(st.convs[0].name, "Bob");
        let view = shown(&st.apply(Out::Call(HfEvent::Clip { number: "06 12 34 56 78".into() })));
        assert_eq!(view.name.as_deref(), Some("Bob"));
        st.apply(Out::CallLog { number: "0612345678".into(), timestamp: "20261015T110000".into(), kind: CallKind::Missed, secs: 0, read: false });
        let conversation = &st.convs[0];
        assert_eq!((conversation.msgs.len(), conversation.unread), (2, 2), "unread text + missed call");
        assert_eq!(conversation.msgs[1].call, Some((CallKind::Missed, 0)));
        // New SMS: the notification carries the contact name.
        let mut sms = Sms { handle: "9".into(), address: "+33612345678".into(), timestamp: "20261015T120000".into(), text: "b".into(), ..Default::default() };
        sms.sender = String::new();
        assert_eq!(st.apply(Out::Sms { sms, folder: Folder::Inbox, new: true }), [Effect::Sms { from: "Bob".into(), text: "b".into(), reply: Some("+33612345678".into()) }]);
    }

    #[test]
    fn muted_conversation_stays_silent() {
        let mut st = State::default();
        st.apply(sms("1", "+33600000001", "20261015T100000", "a", false));
        let key = st.convs[0].key.clone();
        let muted = ConvFlags { muted: true, archived: false };
        st.apply(Out::Conv { key: key.clone(), flags: muted });
        assert_eq!(st.flags(&key), muted);
        let sms = Sms { handle: "2".into(), address: "+33600000001".into(), timestamp: "20261015T110000".into(), text: "b".into(), ..Default::default() };
        assert!(st.apply(Out::Sms { sms, folder: Folder::Inbox, new: true }).is_empty(), "no notification");
        assert_eq!(st.convs[0].unread, 2, "still counted unread");
        // Whole conversation deleted: its flags go too.
        st.delete(&key, None);
        assert_eq!(st.flags(&key), ConvFlags::default());
        st.apply(Out::Conv { key: key.clone(), flags: muted });
        st.apply(Out::Conv { key: key.clone(), flags: ConvFlags::default() });
        assert_eq!(st.flags(&key), ConvFlags::default());
    }

    #[test]
    fn search_by_name_or_number() {
        let mut st = State::default();
        st.apply(Out::Contacts { names: vec![("+33 6 12 34 56 78".into(), "Émile Zola".into()), ("0700000000".into(), "Anne".into())] });
        // Contacts without a conversation.
        let alone = |_: &str, conversation: Option<&Conv>| conversation.is_none();
        assert_eq!(st.search("emi", 10, alone), [("Émile Zola", "+33 6 12 34 56 78")], "accents and case ignored");
        assert_eq!(st.search("ZOLA", 10, alone).len(), 1);
        assert_eq!(st.search("06 12", 10, alone).len(), 1, "forme nationale");
        assert_eq!(st.search("+336123", 10, alone).len(), 1, "forme internationale");
        assert_eq!(st.search("0", 10, alone).len(), 2);
        assert_eq!(st.search("0", 1, alone).len(), 1, "bounded");
        assert!(st.search("  ", 10, alone).is_empty());
        assert_eq!(st.search("", 10, alone), []);
        assert_eq!(st.search("a", 10, alone)[0].0, "Anne", "sorted by name");
        // A conversation hidden by the current tab leaves its contact in the results.
        st.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        assert!(st.search("emi", 10, alone).is_empty(), "conversation listed");
        let no_call = |_: &str, conversation: Option<&Conv>| conversation.is_none_or(|conversation| conversation.last_call().is_none());
        assert_eq!(st.search("emi", 10, no_call).len(), 1, "conversation hidden");
        assert_eq!(st.search("0", 10, |number, _| number.starts_with("07")), [("Anne", "0700000000")], "filtered by number");
    }
}
