//! Left column: search, conversations, contacts and free number; keyboard navigation.
//! Changes neither the state nor the daemon: returns the chosen actions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::model::numbering::{self, Id};
use crate::model::phone::excerpt;
use crate::model::protocol::{ConversationFlags, Hit, dial_number};
use crate::model::state::{Conversation, Hits, Revision, State, matches, shown_number};
use crate::translate;
use crate::view::theme::icons::Icon;
use crate::view::theme::{Palette, font, size};
use crate::view::widget;
use crate::view::widget::emoji::Emojis;
use eframe::egui::{self, Key, Margin, ScrollArea, vec2};

use crate::view::page::thread::{preview, short_stamp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    None,
    Conversation(String),
    /// Contact or number without a conversation (chosen through the search): write or call.
    Contact { name: String, number: String },
}

/// Choice made in the list, applied by the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListAction {
    Open(Target),
    /// Confirmed deletion of a conversation.
    Delete(String),
    /// Confirmed deletion of the calls of a conversation, its SMS kept.
    DeleteCalls(String),
    /// Search through the whole history (typed text, settled).
    Search(String),
    /// Following page of the history search.
    More,
    /// Opens the conversation of a history search result on it.
    Jump(Hit),
    /// New muted / archived state of a conversation.
    Flags(String, ConversationFlags),
}

/// Pause after the last key before searching the whole history.
const SEARCH_DELAY: Duration = Duration::from_millis(300);
/// Characters kept on each side of the match in a history search result.
const AROUND: usize = 24;

/// List shown: conversations able to receive an SMS, or the calls only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Sms,
    Calls,
}

impl Tab {
    /// `conversation` belongs to this list: calls for Calls, numbers able to receive an SMS for SMS.
    fn lists(self, conversation: &Conversation, home: Option<Id>) -> bool {
        match self {
            Self::Sms => conversation.textable(home),
            Self::Calls => conversation.last_call().is_some(),
        }
    }

    /// Contact `number` offered by the search: its conversation is not listed here, and the SMS tab
    /// leaves out landlines.
    fn offers(self, number: &str, conversation: Option<&Conversation>, home: Option<Id>) -> bool {
        !conversation.is_some_and(|known| self.lists(known, home)) && (self == Self::Calls || !numbering::is_landline(number, home))
    }
}

/// (number, name) pairs matching a search.
type Found = Arc<Vec<(String, String)>>;

pub struct ConversationList {
    /// Search (name or number).
    query: String,
    /// Row chosen with the keyboard (conversations, contacts, free number).
    cursor: usize,
    /// List navigated with the keyboard (cursor shown, Enter opens its row); a click interrupts it.
    kbd: bool,
    /// Cursor to place in the search at the next frame.
    pub focus: bool,
    /// Contacts found for (query, state revision): the phonebook is not scanned again at each frame.
    found: Option<(String, Tab, Revision, Found)>,
    pub tab: Tab,
    /// Last change of the search, not yet sent to the history search.
    typed: Option<Instant>,
    /// "Archived" section unfolded.
    archived: bool,
}

impl Default for ConversationList {
    fn default() -> Self {
        Self { query: String::new(), cursor: 0, kbd: false, focus: true, found: None, tab: Tab::Sms, typed: None, archived: false }
    }
}

impl ConversationList {
    /// After opening a row: cursor at the top; search cleared except for a conversation.
    pub fn opened(&mut self, target: &Target) {
        if !matches!(target, Target::Conversation(_)) {
            self.query.clear();
        }
        (self.cursor, self.kbd) = (0, false);
    }

    /// Arrows in a list of `length` rows (non-empty); `true` if the cursor moved.
    fn navigate(&mut self, length: usize, down: bool, up: bool) -> bool {
        let moved = down || up;
        if moved {
            self.cursor = if down { (self.cursor + 1).min(length.saturating_sub(1)) } else { self.cursor.saturating_sub(1) };
            self.kbd = true;
        }
        self.cursor = self.cursor.min(length.saturating_sub(1));
        moved
    }

    /// Enter opens the cursor row: validated in the search, or list navigated with the keyboard.
    fn enter_opens(&self, search_left: bool, search_focused: bool) -> bool {
        search_left || (!search_focused && self.kbd)
    }

    /// Search field (34 high): Escape clears it, any input brings the cursor back to the top.
    fn search_field(&mut self, ui: &mut egui::Ui, palette: &Palette) -> egui::Response {
        ui.spacing_mut().interact_size.y = size::FIELD_H;
        let field = widget::field(&mut self.query, translate!("Search: SMS or contact  (Ctrl+F)")).margin(Margin { left: 32, ..Margin::symmetric(10, 10) });
        let response = ui.add(field.desired_width(f32::INFINITY));
        widget::paint_icon(ui, Icon::Magnify, response.rect.left_center() + vec2(16.0, 0.0), font::ICON, palette.muted());
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        if response.changed() {
            (self.cursor, self.typed) = (0, Some(Instant::now()));
        }
        if response.has_focus() && ui.input(|input| input.key_pressed(Key::Escape)) {
            self.query.clear();
            (self.cursor, self.typed) = (0, Some(Instant::now()));
        }
        response
    }

    /// History search of `query` once typing has settled for [`SEARCH_DELAY`] (at once when too short,
    /// to drop the results); a repaint is planned meanwhile.
    fn settled(&mut self, ctx: &egui::Context, query: &str) -> Option<ListAction> {
        let wait = SEARCH_DELAY.saturating_sub(self.typed?.elapsed());
        if query.chars().count() < 2 || wait.is_zero() {
            self.typed = None;
            return Some(ListAction::Search(query.to_owned()));
        }
        ctx.request_repaint_after(wait);
        None
    }

    /// Contacts matching `query` offered in `tab` (see [`Tab::offers`]), cached per query, tab and revision.
    fn contacts(&mut self, state: &State, query: &str, tab: Tab, home: Option<Id>) -> Found {
        let revision = state.revision();
        match &self.found {
            Some((fq, ft, fr, hits)) if fq == query && *ft == tab && *fr == revision => Arc::clone(hits),
            _ => {
                let hits = state.search(query, 50, |number, conversation| tab.offers(number, conversation, home));
                let hits: Arc<Vec<_>> = Arc::new(hits.into_iter().map(|(number, name)| (number.to_owned(), name.to_owned())).collect());
                self.found = Some((query.to_owned(), tab, revision, Arc::clone(&hits)));
                hits
            }
        }
    }

    /// Header of the "Archived" section, unfolds or folds it.
    fn archived_header(&mut self, ui: &mut egui::Ui, palette: &Palette, count: usize) {
        let icon = if self.archived { Icon::ChevronUp } else { Icon::ChevronDown };
        if widget::section_action(ui, palette, &translate!("Archived ({0})", count), icon).clicked() {
            self.archived = !self.archived;
        }
    }

    /// `keys`: arrows and Enter are for the list (no message input, menu or Settings).
    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, state: &State, target: &Target, keys: bool) -> Vec<ListAction> {
        if widget::section_action(ui, palette, translate!("Contacts"), Icon::Plus).on_hover_text(translate!("Write or call: search for a contact")).clicked() {
            self.focus = true;
        }
        let response = self.search_field(ui, palette);
        // Search under "Contacts +", set apart from the tabs that filter the list.
        ui.add_space(3.0 * widget::GAP);
        let tabs = [Tab::Sms, Tab::Calls];
        let on = tabs.iter().position(|tab| *tab == self.tab).unwrap_or_default();
        if let Some(tab) = widget::tabs(ui, palette, &[translate!("SMS"), translate!("Calls")], on).and_then(|i| tabs.get(i)) {
            (self.tab, self.cursor) = (*tab, 0);
        }
        // Arrows: outside message input (search or no active field), they navigate the list.
        let typing = ui.ctx().memory(egui::Memory::focused).is_some_and(|id| id != response.id);
        let nav = keys && !typing && !egui::Popup::is_any_open(ui.ctx());
        let (down, up, enter) = ui.input(|input| (input.key_pressed(Key::ArrowDown), input.key_pressed(Key::ArrowUp), input.key_pressed(Key::Enter)));
        ui.add_space(widget::GAP);
        let query = self.query.trim().to_owned();
        let search = self.settled(ui.ctx(), &query);
        let calls = self.tab == Tab::Calls;
        // History search results (SMS only), for the query shown.
        let hits = Some(&state.hits).filter(|hits| !calls && hits.query == query && (hits.busy || !hits.items.is_empty()));
        let home = state.home();
        let (mut conversations, archived): (Vec<_>, Vec<_>) = state
            .conversations
            .iter()
            .filter(|conversation| self.tab.lists(conversation, home))
            .filter(|conversation| matches(&query, &conversation.name, &conversation.number))
            // SMS tab: archived conversations set apart, except in a search.
            .partition(|conversation| calls || !query.is_empty() || !state.flags(&conversation.key).archived);
        // Folded: neither shown nor reachable with the keyboard.
        let folded = archived.len();
        if self.archived {
            conversations.extend(archived);
        }
        let first_archived = conversations.len() - if self.archived { folded } else { 0 };
        if calls {
            // Most recent call first (the conversations are sorted by their last item).
            conversations.sort_by(|first, second| second.last_call().map(|message| &message.timestamp).cmp(&first.last_call().map(|message| &message.timestamp)));
        }
        // Contacts without a displayed conversation (those are already listed); free number if it can be
        // dialled (and, for SMS, is not a landline).
        let contacts = self.contacts(state, &query, self.tab, home);
        let free = (!query.is_empty() && dial_number(&query).is_ok() && self.tab.offers(&query, None, home) && conversations.is_empty() && contacts.is_empty()).then_some(query.as_str());
        if conversations.is_empty() && folded == 0 && contacts.is_empty() && free.is_none() && hits.is_none() {
            let empty = if calls { translate!("No calls") } else { translate!("No conversations") };
            widget::hint(ui, palette, if query.is_empty() { empty } else { translate!("No results") });
            return search.into_iter().collect();
        }
        // Rows in display order (conversations, contacts, free number): keyboard cursor target, built only when picked.
        let rows = conversations.len() + contacts.len() + usize::from(free.is_some());
        #[expect(clippy::indexing_slicing, reason = "`checked_sub` returned `None`: `i < convs.len()`")]
        let row_target = |i: usize| match i.checked_sub(conversations.len()) {
            None => Target::Conversation(conversations[i].key.clone()),
            Some(j) => contacts.get(j).map_or_else(
                || Target::Contact { name: String::new(), number: free.unwrap_or_default().to_owned() },
                |(name, number)| Target::Contact { name: name.clone(), number: number.clone() },
            ),
        };
        // The search keeps focus during navigation: typing can continue.
        let moved = self.navigate(rows, nav && down, nav && up);
        // Cursor visible during a search or keyboard navigation.
        let cursor = (nav && (response.has_focus() || response.lost_focus() || self.kbd || !query.is_empty())).then_some(self.cursor);
        let mut pick = (nav && enter && rows > 0 && self.enter_opens(response.lost_focus(), response.has_focus())).then(|| row_target(self.cursor));
        let (mut jump, mut more) = (None, false);
        let mut action: Option<ListAction> = None;
        let mut index = 0usize;
        let mut line = |ui: &mut egui::Ui, emojis: &mut Emojis, row: &widget::Row| {
            let here = cursor == Some(index);
            // Previews: colour emojis, recognisable.
            let row_response = widget::row_with(ui, palette, &widget::Row { selected: row.selected || here, ..*row }, Some(emojis));
            if here && moved {
                row_response.scroll_to_me(None);
            }
            index += 1;
            row_response
        };
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
            for (i, conversation) in conversations.into_iter().enumerate() {
                if i == first_archived {
                    self.archived_header(ui, palette, folded);
                }
                let flags = state.flags(&conversation.key);
                let title = if conversation.name.is_empty() { shown_number(Some(&conversation.number)) } else { &conversation.name };
                let last = if calls { conversation.last_call() } else { conversation.messages.last() };
                let preview = last.map(preview).unwrap_or_default();
                let stamp = last.map(|message| short_stamp(&message.timestamp)).unwrap_or_default();
                let unread = if calls { state.unread_calls(conversation) } else { conversation.unread };
                let row = widget::Row {
                    icon: Some(if calls {
                        Icon::Phone
                    } else if flags.muted {
                        Icon::BellOff
                    } else if unread > 0 {
                        Icon::Message
                    } else {
                        Icon::Chat
                    }),
                    label: title,
                    subtitle: Some(&preview),
                    hint: &stamp,
                    badge: unread,
                    selected: matches!(target, Target::Conversation(key) if *key == conversation.key),
                    strong: unread > 0,
                };
                let row_response = line(ui, emojis, &row);
                if row_response.clicked() {
                    pick = Some(Target::Conversation(conversation.key.clone()));
                }
                // In the Calls tab, only the calls go: the SMS of the conversation stay.
                let label = if calls { translate!("Delete call history…") } else { translate!("Delete conversation…") };
                row_response.context_menu(|ui| {
                    // Calls always ring: muting and archiving are for the SMS.
                    if !calls {
                        let (icon, label) = if flags.muted { (Icon::Bell, translate!("Unmute")) } else { (Icon::BellOff, translate!("Mute")) };
                        if widget::menu_item(ui, icon, label).clicked() {
                            action = Some(ListAction::Flags(conversation.key.clone(), ConversationFlags { muted: !flags.muted, ..flags }));
                        }
                        let (icon, label) = if flags.archived { (Icon::Unarchive, translate!("Unarchive")) } else { (Icon::Archive, translate!("Archive")) };
                        if widget::menu_item(ui, icon, label).clicked() {
                            action = Some(ListAction::Flags(conversation.key.clone(), ConversationFlags { archived: !flags.archived, ..flags }));
                        }
                    }
                    ui.menu_image_text_button(widget::small_icon(Icon::Delete, ui.visuals().text_color()), label, |ui| {
                        if ui.button(translate!("Confirm deletion")).clicked() {
                            let key = conversation.key.clone();
                            action = Some(if calls { ListAction::DeleteCalls(key) } else { ListAction::Delete(key) });
                        }
                    });
                });
            }
            if folded > 0 && !self.archived {
                self.archived_header(ui, palette, folded);
            }
            if !contacts.is_empty() || free.is_some() {
                ui.add_space(widget::GAP * 2.0);
                ui.label(widget::text(translate!("Phonebook"), font::SMALL, palette.muted()));
                ui.add_space(widget::GAP);
            }
            for (name, number) in contacts.iter() {
                let row = widget::Row { icon: Some(Icon::Account), label: name, subtitle: Some(number), hint: "", badge: 0, selected: false, strong: false };
                if line(ui, emojis, &row).clicked() {
                    pick = Some(Target::Contact { name: name.to_owned(), number: number.to_owned() });
                }
            }
            if let Some(number) = free {
                let row = widget::Row { icon: Some(Icon::Plus), label: number, subtitle: Some(translate!("New number")), hint: "", badge: 0, selected: false, strong: false };
                if line(ui, emojis, &row).clicked() {
                    pick = Some(Target::Contact { name: String::new(), number: number.to_owned() });
                }
            }
            if let Some(results) = hits {
                (jump, more) = found_messages(ui, palette, emojis, state, results, &query);
            }
        });
        let found = jump.map(ListAction::Jump).into_iter().chain(more.then_some(ListAction::More));
        search.into_iter().chain(action).chain(pick.map(ListAction::Open)).chain(found).collect()
    }
}

/// "Messages" section: history search results (contact, match in bold, date), then "More results" or
/// the page on its way. Returns the result clicked and whether the next page is asked.
fn found_messages(ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, state: &State, hits: &Hits, query: &str) -> (Option<Hit>, bool) {
    ui.add_space(widget::GAP * 2.0);
    ui.label(widget::text(translate!("Messages"), font::SMALL, palette.muted()));
    ui.add_space(widget::GAP);
    let mut jump = None;
    for hit in &hits.items {
        let name = state.name_of(&hit.number);
        let (subtitle, mark) = excerpt(&hit.text, query, AROUND);
        let stamp = short_stamp(&hit.timestamp);
        let label = name.as_deref().unwrap_or_else(|| shown_number(Some(&hit.number)));
        let row = widget::Row { icon: Some(Icon::MessageText), label, subtitle: Some(&subtitle), hint: &stamp, badge: 0, selected: false, strong: false };
        if widget::hit_row(ui, palette, &row, mark, emojis).clicked() {
            jump = Some(hit.clone());
        }
    }
    ui.add_space(widget::GAP);
    let more = if hits.busy {
        widget::hint(ui, palette, translate!("Searching…"));
        false
    } else {
        hits.next.is_some() && widget::button(ui, palette, translate!("More results"), widget::Tone::Accent).clicked()
    };
    (jump, more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_stays_in_bounds() {
        let mut list = ConversationList::default();
        assert!(!list.navigate(3, false, false));
        assert!(!list.kbd);
        assert!(list.navigate(3, false, true));
        assert_eq!(list.cursor, 0);
        for _ in 0..5 {
            list.navigate(3, true, false);
        }
        assert_eq!(list.cursor, 2);
        assert!(list.kbd);
        // Shortened list (search): cursor brought back to the last row.
        assert!(!list.navigate(1, false, false));
        assert_eq!(list.cursor, 0);
    }

    #[test]
    fn enter_opens_from_search_or_keyboard() {
        let mut list = ConversationList::default();
        assert!(list.enter_opens(true, false));
        assert!(!list.enter_opens(false, false));
        assert!(!list.enter_opens(false, true));
        list.navigate(2, true, false);
        assert!(list.enter_opens(false, false));
        // Search active without validation: Enter stays with the input.
        assert!(!list.enter_opens(false, true));
    }

    #[test]
    fn opening_resets_cursor_and_query() {
        let mut list = ConversationList { query: "ma".into(), cursor: 2, kbd: true, focus: false, found: None, tab: Tab::Calls, typed: None, archived: false };
        list.opened(&Target::Conversation("k".into()));
        assert_eq!((list.query.as_str(), list.cursor, list.kbd), ("ma", 0, false));
        list.opened(&Target::Contact { name: "Ma".into(), number: "+331".into() });
        assert_eq!(list.query, "");
    }

    #[test]
    fn found_messages_section_asks_more() {
        use crate::model::protocol::Cursor;
        use egui_kittest::kittest::Queryable;
        let hit = Hit { id: 1, key: "600000001".into(), number: "+33600000001".into(), timestamp: "20261015T103000".into(), text: "☀️ Un bel été 🌊".into(), outgoing: false };
        let hits = Hits { query: "ete".into(), items: vec![hit], next: Some(Cursor { timestamp: "20261015T103000".into(), id: 1 }), busy: false };
        let state = State::default();
        let (mut more, mut jump) = (false, None);
        // Fonts set at the first frame are bound from the next one only (`bold` family of the match).
        let mut fonts = false;
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            if !std::mem::replace(&mut fonts, true) {
                ui.ctx().set_fonts(crate::view::theme::fonts());
                ui.ctx().request_repaint();
                return;
            }
            let (clicked, asked_more) = found_messages(ui, &Palette::default(), &mut Emojis::default(), &state, &hits, "ete");
            more |= asked_more;
            if clicked.is_some() {
                jump = clicked;
            }
        });
        harness.get_by_label(translate!("Messages"));
        harness.get_by_label(translate!("More results")).click();
        harness.run();
        harness.get_by_label("+33600000001").click();
        harness.run();
        drop(harness);
        assert!(more);
        assert_eq!(jump.map(|jumped| jumped.id), Some(1));
    }

    #[test]
    fn archived_section_and_flags_menu() {
        use crate::model::protocol::Out;
        use crate::model::sms::{Folder, Sms};
        use egui_kittest::kittest::Queryable;
        let mut state = State::default();
        for (handle, address) in [("1", "+33600000001"), ("2", "+33600000002")] {
            let sms = Sms { handle: handle.into(), address: address.into(), timestamp: format!("20261015T10000{handle}"), text: "a".into(), read: true, ..Sms::default() };
            state.apply(Out::Sms { sms, folder: Folder::Inbox, new: false });
        }
        let (open, kept) = (state.key("+33600000001"), state.key("+33600000002"));
        state.apply(Out::Conversation { key: kept.clone(), flags: ConversationFlags { muted: false, archived: true } });
        let title = |key: &str| shown_number(Some(&state.conversation(key).unwrap().number)).to_owned();
        let (open_title, kept_title) = (title(&open), title(&kept));
        let (mut list, mut emojis, mut actions) = (ConversationList::default(), Emojis::default(), vec![]);
        let mut fonts = false;
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            if !std::mem::replace(&mut fonts, true) {
                ui.ctx().set_fonts(crate::view::theme::fonts());
                ui.ctx().request_repaint();
                return;
            }
            actions.extend(list.show(ui, &Palette::default(), &mut emojis, &state, &Target::None, true));
        });
        harness.get_by_label(&open_title);
        assert!(harness.query_by_label(&kept_title).is_none(), "archived: folded");
        harness.get_by_label(&translate!("Archived ({0})", 1)).click();
        harness.run();
        harness.get_by_label(&kept_title).click_secondary();
        harness.run();
        harness.get_by_label(translate!("Unarchive"));
        harness.get_by_label(translate!("Mute")).click();
        harness.run();
        drop(harness);
        assert!(actions.contains(&ListAction::Flags(kept, ConversationFlags { muted: true, archived: true })), "{actions:?}");
    }

    #[test]
    fn found_messages_shows_the_page_on_its_way() {
        use egui_kittest::kittest::Queryable;
        let hits = Hits { query: "ete".into(), busy: true, ..Hits::default() };
        let state = State::default();
        let harness = egui_kittest::Harness::new_ui(|ui| {
            found_messages(ui, &Palette::default(), &mut Emojis::default(), &state, &hits, "ete");
        });
        harness.get_by_label(translate!("Searching…"));
        assert!(harness.query_by_label(translate!("More results")).is_none());
    }

    #[test]
    fn sms_tab_leaves_out_landlines() {
        let fr = Some(Id::FR);
        assert!(!Tab::Sms.offers("03 89 00 00 00", None, fr));
        assert!(Tab::Calls.offers("03 89 00 00 00", None, fr));
        assert!(Tab::Sms.offers("06 00 00 00 00", None, fr));
        assert!(Tab::Sms.offers("03 89 00 00 00", None, None), "home unknown: kept");
    }
}
