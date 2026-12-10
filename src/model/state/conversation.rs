//! Conversations: received and sent SMS, contact names, deletion, flags and search by name.

use crate::model::phone::Query;
use crate::model::protocol::{ConversationFlags, Item};
use crate::model::sms::{Sms, sms_peer};

use super::effect::Effect;
use super::message::{Conversation, Message};
use super::reads::unread_count;
use super::{Revision, State};

impl State {
    /// Contacts matching `query` (name, number), at most `maximum`, kept by `keep(number, conversation)`.
    #[must_use]
    pub fn search(&self, query: &str, maximum: usize, keep: impl Fn(&str, Option<&Conversation>) -> bool) -> Vec<(&str, &str)> {
        if query.trim().is_empty() {
            return vec![];
        }
        let query = Query::new(query);
        self.book
            .iter()
            .filter(|(_, number, folded)| query.hits(folded, number) && keep(number, self.conversation(&self.key(number))))
            .take(maximum)
            .map(|(name, number, _)| (name.as_str(), number.as_str()))
            .collect()
    }

    /// Removes an item, or the whole conversation (`None`); an emptied conversation disappears.
    pub fn delete(&mut self, key: &str, item: Option<&Item>) {
        self.revision = Revision::next();
        if let Some(conversation) = self.conversations.iter_mut().find(|conversation| conversation.key == key)
            && let Some(item) = item
        {
            if let Some(i) = conversation.messages.iter().position(|message| message.is(item)) {
                conversation.messages.remove(i);
            }
            conversation.unread = unread_count(conversation, self.reads.get(key));
            if !conversation.messages.is_empty() {
                self.conversations.sort_by(|first, second| second.last_stamp().cmp(first.last_stamp()));
                return;
            }
        }
        self.conversations.retain(|conversation| conversation.key != key);
        // As the daemon: its flags go with the whole conversation, not with its last item.
        if item.is_none() {
            self.flags.remove(key);
        }
    }

    /// Muted / archived state of conversation `key`.
    #[must_use]
    pub fn flags(&self, key: &str) -> ConversationFlags {
        self.flags.get(key).copied().unwrap_or_default()
    }

    #[must_use]
    pub fn conversation(&self, key: &str) -> Option<&Conversation> {
        self.conversations.iter().find(|conversation| conversation.key == key)
    }

    pub(super) fn on_sms(&mut self, sms: Sms, sent: bool, new: bool) -> Vec<Effect> {
        if !self.handles.insert(sms.handle.clone()) {
            return vec![];
        }
        let (number, name) = sms_peer(&sms, sent);
        let (number, name) = (number.to_owned(), name.to_owned());
        let entry = Message { text: sms.text.clone(), timestamp: sms.timestamp.clone(), outgoing: sent, ..Message::default() };
        if sent {
            // If the message sent from the app comes back through polling, it replaces the local entry.
            let key = self.key(&number);
            if let Some(conversation) = self.conversations.iter_mut().find(|conversation| conversation.key == key)
                && let Some(i) = conversation.messages.iter().position(|message| message.local && message.text == entry.text)
            {
                conversation.messages.remove(i);
            }
        }
        self.push(&number, &name, entry, !sent && !sms.read);
        if new && !sent && !self.flags(&self.key(&number)).muted {
            let reply = Some(crate::model::phone::strip_separators(&number)).filter(|stripped| crate::model::bmessage::validate_number(stripped).is_ok());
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

    pub(super) fn push(&mut self, number: &str, name: &str, entry: Message, unread: bool) {
        let key = self.key(number);
        let known = self.names.get(&key);
        let name = known.map_or(name, String::as_str);
        let i = if let Some(i) = self.conversations.iter().position(|conversation| conversation.key == key) {
            i
        } else {
            self.conversations.push(Conversation { key, number: number.to_owned(), name: String::new(), messages: vec![], unread: 0 });
            self.conversations.len() - 1
        };
        #[expect(clippy::indexing_slicing, reason = "`i` was just found in `convs` or is the entry just pushed")]
        let conversation = &mut self.conversations[i];
        // The contact name wins over the MAP name.
        if (conversation.name.is_empty() || known.is_some()) && !name.is_empty() && name != number {
            name.clone_into(&mut conversation.name);
        }
        // Messages sorted by date: binary search, after those with the same date.
        let at = conversation.messages.partition_point(|message| message.timestamp <= entry.timestamp);
        conversation.messages.insert(at, Message { fresh: unread, ..entry });
        conversation.unread = unread_count(conversation, self.reads.get(&conversation.key));
        // Only this conversation is out of place: the stable sort detects the sorted runs, linear cost.
        self.conversations.sort_by(|first, second| second.last_stamp().cmp(first.last_stamp()));
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HandsFreeEvent;
    use crate::model::protocol::{CallKind, ConversationFlags, Out};
    use crate::model::sms::{Folder, Sms};
    use crate::model::state::State;
    use crate::model::state::effect::Effect;
    use crate::model::state::message::Conversation;
    use crate::model::state::test_support::{shown, sms};

    #[test]
    fn groups_and_sorts_conversations() {
        let mut state = State::default();
        state.apply(sms("1", "+33712345601", "20261015T100000", "a", false));
        state.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        state.apply(sms("3", "07 12 34 56 01", "20261015T120000", "c", true));
        state.apply(sms("3", "07 12 34 56 01", "20261015T120000", "c", true)); // duplicate ignored
        assert_eq!(state.conversations.len(), 2);
        assert_eq!(state.conversations[0].key, "712345601");
        assert_eq!(state.conversations[0].messages.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(state.conversations[0].name, "Alice");
        assert_eq!(state.conversations[0].unread, 1);
    }

    #[test]
    fn delete_message_or_conversation() {
        let mut state = State::default();
        state.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        state.apply(sms("2", "0612345678", "20261015T110000", "b", false));
        state.apply(sms("3", "0700000000", "20261015T090000", "c", false));
        let item = state.conversation("612345678").unwrap().messages[1].item();
        state.apply(Out::Deleted { key: "612345678".into(), item: Some(item) });
        let conversation = state.conversation("612345678").unwrap();
        assert_eq!((conversation.messages.len(), conversation.unread), (1, 1));
        state.apply(Out::Deleted { key: "612345678".into(), item: None });
        assert!(state.conversation("612345678").is_none());
        let item = state.conversations[0].messages[0].item();
        state.delete("700000000", Some(&item));
        assert!(state.conversations.is_empty(), "emptied conversation removed");
    }

    #[test]
    fn new_inbox_sms_notifies() {
        let mut state = State::default();
        let Out::Sms { sms, .. } = sms("1", "+331234", "t", "yo", false) else { unreachable!() };
        let effects = state.apply(Out::Sms { sms, folder: Folder::Inbox, new: true });
        assert_eq!(effects, [Effect::Sms { from: "Alice".into(), text: "yo".into(), reply: Some("+331234".into()) }]);
        // Alphanumeric sender: nothing to reply to.
        let Out::Sms { sms: received, .. } = self::sms("2", "INFO", "t", "code", false) else { unreachable!() };
        let effects = state.apply(Out::Sms { sms: received, folder: Folder::Inbox, new: true });
        assert!(matches!(&effects[..], [Effect::Sms { reply: None, .. }]));
    }

    #[test]
    fn photo_placeholder_notifies_a_label() {
        let mut state = State::default();
        let Out::Sms { sms: received, .. } = sms("1", "+331234", "t", "Attachment: 1 Photo", false) else { unreachable!() };
        let effects = state.apply(Out::Sms { sms: received, folder: Folder::Inbox, new: true });
        let label = crate::model::attachment::label(crate::model::attachment::Kind::Photo, 1);
        assert!(matches!(&effects[..], [Effect::Sms { text, .. }] if *text == label), "{effects:?}");
        assert_eq!(state.conversations[0].messages[0].text, "Attachment: 1 Photo", "original kept");
    }

    #[test]
    fn contacts_name_conversations_calls_and_log() {
        let mut state = State::default();
        state.apply(sms("1", "+33612345678", "20261015T100000", "a", false));
        state.apply(Out::Contacts { names: vec![("612345678".into(), "Bob".into())] });
        assert_eq!(state.conversations[0].name, "Bob");
        let view = shown(&state.apply(Out::Call(HandsFreeEvent::Clip { number: "06 12 34 56 78".into() })));
        assert_eq!(view.name.as_deref(), Some("Bob"));
        state.apply(Out::CallLog { number: "0612345678".into(), timestamp: "20261015T110000".into(), kind: CallKind::Missed, seconds: 0, read: false });
        let conversation = &state.conversations[0];
        assert_eq!((conversation.messages.len(), conversation.unread), (2, 2), "unread text + missed call");
        assert_eq!(conversation.messages[1].call, Some((CallKind::Missed, 0)));
        // New SMS: the notification carries the contact name.
        let mut sms = Sms { handle: "9".into(), address: "+33612345678".into(), timestamp: "20261015T120000".into(), text: "b".into(), ..Default::default() };
        sms.sender = String::new();
        assert_eq!(state.apply(Out::Sms { sms, folder: Folder::Inbox, new: true }), [Effect::Sms { from: "Bob".into(), text: "b".into(), reply: Some("+33612345678".into()) }]);
    }

    #[test]
    fn muted_conversation_stays_silent() {
        let mut state = State::default();
        state.apply(sms("1", "+33600000001", "20261015T100000", "a", false));
        let key = state.conversations[0].key.clone();
        let muted = ConversationFlags { muted: true, archived: false };
        state.apply(Out::Conversation { key: key.clone(), flags: muted });
        assert_eq!(state.flags(&key), muted);
        let sms = Sms { handle: "2".into(), address: "+33600000001".into(), timestamp: "20261015T110000".into(), text: "b".into(), ..Default::default() };
        assert!(state.apply(Out::Sms { sms, folder: Folder::Inbox, new: true }).is_empty(), "no notification");
        assert_eq!(state.conversations[0].unread, 2, "still counted unread");
        // Whole conversation deleted: its flags go too.
        state.delete(&key, None);
        assert_eq!(state.flags(&key), ConversationFlags::default());
        state.apply(Out::Conversation { key: key.clone(), flags: muted });
        state.apply(Out::Conversation { key: key.clone(), flags: ConversationFlags::default() });
        assert_eq!(state.flags(&key), ConversationFlags::default());
    }

    #[test]
    fn search_by_name_or_number() {
        let mut state = State::default();
        state.apply(Out::Contacts { names: vec![("+33 6 12 34 56 78".into(), "Émile Zola".into()), ("0700000000".into(), "Anne".into())] });
        // Contacts without a conversation.
        let alone = |_: &str, conversation: Option<&Conversation>| conversation.is_none();
        assert_eq!(state.search("emi", 10, alone), [("Émile Zola", "+33 6 12 34 56 78")], "accents and case ignored");
        assert_eq!(state.search("ZOLA", 10, alone).len(), 1);
        assert_eq!(state.search("06 12", 10, alone).len(), 1, "forme nationale");
        assert_eq!(state.search("+336123", 10, alone).len(), 1, "forme internationale");
        assert_eq!(state.search("0", 10, alone).len(), 2);
        assert_eq!(state.search("0", 1, alone).len(), 1, "bounded");
        assert!(state.search("  ", 10, alone).is_empty());
        assert_eq!(state.search("", 10, alone), []);
        assert_eq!(state.search("a", 10, alone)[0].0, "Anne", "sorted by name");
        // A conversation hidden by the current tab leaves its contact in the results.
        state.apply(sms("1", "0612345678", "20261015T100000", "a", false));
        assert!(state.search("emi", 10, alone).is_empty(), "conversation listed");
        let no_call = |_: &str, conversation: Option<&Conversation>| conversation.is_none_or(|conversation| conversation.last_call().is_none());
        assert_eq!(state.search("emi", 10, no_call).len(), 1, "conversation hidden");
        assert_eq!(state.search("0", 10, |number, _| number.starts_with("07")), [("Anne", "0700000000")], "filtered by number");
    }
}
