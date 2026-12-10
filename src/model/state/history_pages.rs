//! Pages of the daemon's history: full-text search, older messages, jump to a search hit.

use std::time::Instant;

use crate::model::protocol::{Command, Cursor, Hit, MAXIMUM_QUERY};
use crate::translate;

use super::message::Message;
use super::{Revision, State};

/// Search through the whole history (done by the daemon), one page after the other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hits {
    /// Query sent; a reply for another one is stale.
    pub query: String,
    /// Newest first.
    pub items: Vec<Hit>,
    pub next: Option<Cursor>,
    /// A page is on its way.
    pub busy: bool,
}

/// Message to bring into view (search result), highlighted for [`FOCUS_FOR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    pub key: String,
    pub timestamp: String,
    pub text: String,
    pub outgoing: bool,
    pub at: Instant,
}

impl Focus {
    /// `message` is the message to bring into view.
    #[must_use]
    pub fn is(&self, message: &Message) -> bool {
        message.call.is_none() && message.timestamp == self.timestamp && message.outgoing == self.outgoing && message.text == self.text
    }
}

/// Highlight length of a search result reached.
pub const FOCUS_FOR: std::time::Duration = std::time::Duration::from_secs(2);

/// Messages asked per "older" page.
pub const OLDER_PAGE: u32 = 50;

/// Pages loaded at most to reach a search result, then given up.
const JUMP_PAGES: u32 = 50;

/// Paging of a conversation's older messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Older {
    More(Cursor),
    /// Page before this cursor asked at this instant.
    Asked(Cursor, Instant),
    End,
}

/// Search result being reached through "older" pages.
#[derive(Debug, Clone)]
pub(super) struct Jump {
    pub(super) hit: Hit,
    pages: u32,
}

impl State {
    /// Searches `query` through the whole history (from 2 characters, cut to [`MAXIMUM_QUERY`]); a new
    /// query drops the previous results.
    pub fn search_all(&mut self, query: &str) {
        let query: String = query.trim().chars().take(MAXIMUM_QUERY).collect();
        if query == self.hits.query {
            return;
        }
        self.revision = Revision::next();
        let short = query.chars().count() < 2;
        self.hits = Hits { busy: !short, ..Hits::default() };
        self.hits_asked = (!short).then(Instant::now);
        if !short {
            self.out.push(Command::Search { query: query.clone(), before: None });
        }
        self.hits.query = query;
    }

    /// Asks for the following page of search results, if any and none is on its way.
    pub fn more_hits(&mut self) {
        if let Some(cursor) = self.hits.next.clone().filter(|_| !self.hits.busy) {
            (self.hits.busy, self.hits_asked) = (true, Some(Instant::now()));
            self.out.push(Command::Search { query: self.hits.query.clone(), before: Some(cursor) });
        }
    }

    /// Conversation `key` may have older messages in the history (unknown until asked).
    #[must_use]
    pub fn has_older(&self, key: &str) -> bool {
        self.older.get(key).is_none_or(|older| matches!(older, Older::More(_)))
    }

    /// A page of conversation `key` is on its way (jump to a message not loaded yet).
    #[must_use]
    pub fn loading(&self, key: &str) -> bool {
        matches!(self.older.get(key), Some(Older::Asked(..)))
    }

    /// Asks for the page of messages before the oldest one shown in conversation `key`.
    pub fn older(&mut self, key: &str) {
        let before = match self.older.get(key) {
            Some(Older::More(cursor)) => cursor.clone(),
            Some(Older::Asked(..) | Older::End) => return,
            None => {
                let oldest = self.conversation(key).and_then(|conversation| conversation.messages.iter().find(|message| message.call.is_none()));
                Cursor::after(oldest.map_or("99991231T235959", |message| message.timestamp.as_str()))
            }
        };
        self.older.insert(key.to_owned(), Older::Asked(before.clone(), Instant::now()));
        self.out.push(Command::Older { key: key.to_owned(), before, limit: OLDER_PAGE });
    }

    /// Opens on search result `hit`: brought into view once present, older pages loaded meanwhile.
    pub fn jump(&mut self, hit: &Hit) {
        self.revision = Revision::next();
        self.focus = None;
        self.jump = Some(Jump { hit: hit.clone(), pages: 0 });
        self.reach();
    }

    /// Next step towards the pending search result: focus if loaded, else one more page or give up.
    fn reach(&mut self) {
        let Some(jump) = &self.jump else { return };
        let key = jump.hit.key.clone();
        let target = Focus { key: key.clone(), timestamp: jump.hit.timestamp.clone(), text: jump.hit.text.clone(), outgoing: jump.hit.outgoing, at: Instant::now() };
        if self.conversation(&key).is_some_and(|conversation| conversation.messages.iter().any(|message| target.is(message))) {
            (self.focus, self.jump) = (Some(target), None);
        } else if matches!(self.older.get(&key), Some(Older::Asked(..))) {
            // Wait for the page on its way.
        } else if jump.pages < JUMP_PAGES && self.has_older(&key) {
            if let Some(jump) = self.jump.as_mut() {
                jump.pages += 1;
            }
            self.older(&key);
        } else {
            self.jump = None;
            self.info = Some(translate!("Message not found in the history").to_owned());
        }
    }

    /// Merges a page of older messages, without duplicates (already shown, or same date, direction, text).
    pub(super) fn on_older(&mut self, key: &str, items: Vec<Hit>, next: Option<Cursor>) {
        self.older.insert(key.to_owned(), next.map_or(Older::End, Older::More));
        for hit in items {
            if !self.handles.insert(format!("db{}", hit.id)) {
                continue;
            }
            let entry = Message { text: hit.text, timestamp: hit.timestamp, outgoing: hit.outgoing, ..Message::default() };
            let same = |message: &Message| message.call.is_none() && message.timestamp == entry.timestamp && message.outgoing == entry.outgoing && message.text == entry.text;
            if !self.conversation(&hit.key).is_some_and(|conversation| conversation.messages.iter().any(same)) {
                self.push(&hit.number, "", entry, false);
            }
        }
        if self.jump.as_ref().is_some_and(|jump| jump.hit.key == key) {
            self.reach();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::protocol::{Command, Cursor, MAXIMUM_QUERY, Out};
    use crate::model::sms::{Folder, Sms};
    use crate::model::state::State;
    use crate::model::state::test_support::hit;

    use super::*;

    #[test]
    fn search_pages_and_stale_replies() {
        let mut state = State::default();
        state.search_all("e");
        assert!(state.take_commands().is_empty(), "under 2 characters: nothing asked");
        state.search_all(" été ");
        assert_eq!(state.take_commands(), [Command::Search { query: "été".into(), before: None }]);
        state.search_all("été");
        assert!(state.take_commands().is_empty(), "same query: not asked again");
        drop(state.apply(Out::Hits { query: "ét".into(), items: vec![hit(9, "20261015T100000", "x")], next: None }));
        assert!(state.hits.items.is_empty() && state.hits.busy, "reply for another query ignored");
        let next = Some(Cursor { timestamp: "20261015T100000".into(), id: 1 });
        drop(state.apply(Out::Hits { query: "été".into(), items: vec![hit(1, "20261015T100000", "été")], next: next.clone() }));
        assert_eq!(state.hits.items.len(), 1);
        state.more_hits();
        state.more_hits();
        assert_eq!(state.take_commands(), [Command::Search { query: "été".into(), before: next }], "one page at a time");
        drop(state.apply(Out::Hits { query: "été".into(), items: vec![hit(0, "20261014T100000", "été 2")], next: None }));
        assert_eq!(state.hits.items.len(), 2);
        state.more_hits();
        assert!(state.take_commands().is_empty(), "last page reached");
        state.search_all("x".repeat(MAXIMUM_QUERY + 5).as_str());
        assert!(matches!(&state.take_commands()[..], [Command::Search { query, .. }] if query.len() == MAXIMUM_QUERY));
    }

    #[test]
    fn older_merges_and_jump_reaches_the_hit() {
        let mut state = State::default();
        let sms = Sms { handle: "db5".into(), address: "+33600000001".into(), timestamp: "20261015T120000".into(), text: "recent".into(), ..Default::default() };
        drop(state.apply(Out::Sms { sms, folder: Folder::Inbox, new: false }));
        assert!(state.has_older("600000001"));
        // Target not loaded: older pages asked one after the other, from the oldest message shown.
        let target = hit(1, "20261001T080000", "ancient");
        state.jump(&target);
        let first = Command::Older { key: "600000001".into(), before: Cursor::after("20261015T120000"), limit: OLDER_PAGE };
        assert_eq!(state.take_commands(), [first]);
        assert!(!state.has_older("600000001"), "page on its way");
        assert!(state.loading("600000001") && !state.loading("600000002"));
        let c2 = Cursor { timestamp: "20261010T000000".into(), id: 3 };
        // Already shown (same handle, or same date/direction/text): not duplicated.
        let page = vec![hit(5, "20261015T120000", "recent"), hit(4, "20261015T120000", "recent"), hit(3, "20261010T000000", "mid")];
        drop(state.apply(Out::Older { key: "600000001".into(), items: page, next: Some(c2.clone()) }));
        let texts: Vec<_> = state.conversation("600000001").unwrap().messages.iter().map(|message| message.text.as_str()).collect();
        assert_eq!(texts, ["mid", "recent"]);
        assert_eq!(state.take_commands(), [Command::Older { key: "600000001".into(), before: c2, limit: OLDER_PAGE }]);
        assert!(state.focus.is_none());
        drop(state.apply(Out::Older { key: "600000001".into(), items: vec![target.clone()], next: None }));
        let focus = state.focus.clone().unwrap();
        assert!(focus.key == "600000001" && focus.text == "ancient");
        assert!(!state.has_older("600000001"), "start of the history reached");
        assert!(!state.loading("600000001"), "page received");
        // Already loaded: focused at once, nothing asked.
        state.jump(&target);
        assert!(state.take_commands().is_empty() && state.focus.is_some());
        // Not found before the start of the history: given up with a notice.
        state.jump(&hit(2, "20261002T000000", "gone"));
        assert!(state.focus.is_none() && state.take_commands().is_empty() && state.info.is_some());
        // Unknown conversation: newest page asked first.
        let mut state = State::default();
        state.older("700000000");
        assert!(matches!(&state.take_commands()[..], [Command::Older { before, .. }] if *before == Cursor::after("99991231T235959")));
    }
}
