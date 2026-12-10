//! Settings view (right panel), in tabs: General (language, text size), Notifications, Devices, History,
//! Replies (quick replies of declined calls).
//! The settings belong to the daemon: each change goes out as a command, the display follows its reply.

use std::time::{Duration, Instant};

use crate::core::i18n;
use crate::model::address::BtAddr;
use crate::model::numbering;
use crate::model::protocol::Cmd;
use crate::model::settings::{QUICK_REPLIES_MAX, QUICK_REPLY_LEN, RETENTIONS, Settings, TextSize, clean_reply};
use crate::model::state::Prefs;
use crate::t;
use crate::view::widget;
use crate::view::theme::icons::Icon;
use crate::view::theme::{CORNER, Palette, font, size};
use eframe::egui::{self, Key, ScrollArea};

/// Time during which an action awaiting confirmation waits for its second trigger.
const ARM: Duration = Duration::from_secs(5);
/// Second trigger too close to the first (accidental double click): ignored.
const ARM_MIN: Duration = Duration::from_millis(300);

/// Action to confirm (second click or second Enter).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Armed {
    Device(BtAddr),
    Clear,
}

/// What the window does with the view after this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Stay,
    Close,
    /// Setup wizard requested (Devices tab).
    Setup,
}

#[derive(Default)]
pub struct View {
    /// Tab shown.
    tab: Page,
    /// Row chosen with the keyboard; `None`: mouse.
    cursor: Option<usize>,
    armed: Option<(Armed, Instant)>,
    /// Drop-down list open, with its row chosen with the keyboard.
    menu: Option<(Menu, usize)>,
    /// The list scrolls to its keyboard row (just opened or moved).
    follow: bool,
    /// Quick reply being edited (Replies tab): its index (`None`: new one), the typed text and the original one;
    /// kept while another tab is shown.
    edit: Option<(Option<usize>, String, String)>,
    /// The editor field takes the focus at its first frame.
    focus_edit: bool,
}

/// Tabs, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    General,
    Notifications,
    Devices,
    History,
    Replies,
}

impl Page {
    const ALL: [Self; 5] = [Self::General, Self::Notifications, Self::Devices, Self::History, Self::Replies];

    fn label(self) -> &'static str {
        match self {
            Self::General => t!("General"),
            Self::Notifications => t!("Notifications"),
            Self::Devices => t!("Devices"),
            Self::History => t!("History"),
            Self::Replies => t!("Replies"),
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&preferences| preferences == self).unwrap_or(0)
    }

    /// Tab at `i`, clamped to the last one.
    fn at(i: usize) -> Self {
        let [.., last] = Self::ALL;
        Self::ALL.get(i).copied().unwrap_or(last)
    }
}

/// Editor button pressed.
enum Edit {
    Save,
    First,
    Delete,
    Cancel,
}

/// Settings chosen from a drop-down list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Lang,
    Country,
}

/// Choices of a list: stored value (`None`: automatic) and label.
type Choices<'a> = Vec<(Option<&'a str>, &'a str)>;

/// View row: its rendering and what it triggers.
struct Item<'a> {
    row: widget::Row<'a>,
    ctl: Ctl,
    act: Act,
}

/// Command shown on the right of the row.
enum Ctl {
    None,
    /// Switch and its state.
    Switch(bool),
    /// Text size choice and the size in effect.
    Size(TextSize),
}

/// Section: title and rows.
type Section<'a> = (&'a str, Vec<Item<'a>>);

#[derive(Clone)]
enum Act {
    Menu(Menu),
    Size(TextSize),
    LinkPreviews,
    Sms,
    Calls,
    Preview,
    Device(BtAddr),
    Reconnect,
    AutoConnect,
    Retention(Option<u32>),
    Export,
    Purge,
    Clear,
    Setup,
    /// Edits this quick reply (`None`: adds one).
    Reply(Option<usize>),
}

/// Label of the choice `i`; empty if the list was not built.
fn chosen<'a>(code: &Choices<'a>, i: usize) -> &'a str {
    code.get(i).map_or("", |(_, label)| label)
}

/// Key pressed at this frame, auto-repeat excluded: holding Enter confirms nothing.
fn pressed(ui: &egui::Ui, key: Key) -> bool {
    ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Key { key: pressed, pressed: true, repeat: false, .. } if *pressed == key)))
}

impl View {
    /// Rendering; returns the commands to send to the daemon and what the window does next.
    pub fn show(&mut self, ui: &mut egui::Ui, pal: &Palette, prefs: Option<&Prefs>, links: (bool, bool, bool)) -> (Vec<Cmd>, Nav) {
        if self.armed.as_ref().is_some_and(|(_, armed_at)| armed_at.elapsed() > ARM) {
            self.armed = None;
        }
        if self.armed.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        // Keyboard only if no field has focus.
        let free = ui.ctx().memory(egui::Memory::focused).is_none() && !egui::Popup::is_any_open(ui.ctx());
        let (down, up, go, esc) = if free {
            let (device, up) = ui.input(|input| (input.key_pressed(Key::ArrowDown), input.key_pressed(Key::ArrowUp)));
            (device, up, pressed(ui, Key::Enter) || pressed(ui, Key::Space), pressed(ui, Key::Escape))
        } else {
            (false, false, false, false)
        };
        let (left, right) = if free && self.menu.is_none() { ui.input(|input| (input.key_pressed(Key::ArrowLeft), input.key_pressed(Key::ArrowRight))) } else { (false, false) };
        let rect = widget::header_with(ui, pal, Icon::Cog, t!("SETTINGS"), 60.0);
        let mut close = widget::header_button(ui, pal, rect, Icon::Close).on_hover_text(t!("Close (Esc)")).clicked();
        widget::rule(ui, pal);
        ui.add_space(12.0);
        let Some(preferences) = prefs else {
            widget::hint(ui, pal, t!("Settings unavailable: daemon not connected"));
            return (vec![], if close || esc { Nav::Close } else { Nav::Stay });
        };
        let labels = Page::ALL.map(Page::label);
        let tab = self.tab.index();
        // Click: mouse mode; arrows: keyboard cursor on the first row of the tab.
        let switch = match widget::tabs(ui, pal, &labels, tab) {
            Some(i) => Some((i, None)),
            None if left => Some((tab.saturating_sub(1), Some(0))),
            None if right => Some((tab + 1, Some(0))),
            None => None,
        };
        if let Some((i, cursor)) = switch {
            (self.tab, self.cursor, self.armed, self.menu) = (Page::at(i), cursor, None, None);
        }
        ui.add_space(widget::GAP);
        let settings = &preferences.settings;
        let mut cmds = if self.tab == Page::Replies { self.editor(ui, pal, settings) } else { vec![] };

        // Drop-down lists of the General tab only: about 250 countries not gathered for nothing.
        let general = self.tab == Page::General;
        // Language choice: system, then each available language under its name.
        let langs: Choices = if general {
            std::iter::once((None, t!("System language"))).chain(preferences.langs.iter().map(|code| (Some(code.as_str()), i18n::native_name(code)))).collect()
        } else {
            vec![]
        };
        let lang = langs.iter().position(|(code, _)| *code == settings.lang.as_deref()).unwrap_or(0);
        // Country choice: automatic (the one of the chosen language, else of the system locale, as the daemon
        // resolves it), then each country.
        let auto = if general { preferences.auto.map_or_else(|| t!("Automatic").to_owned(), |id| t!("Automatic ({0})", numbering::label(id))) } else { String::new() };
        let countries: Choices = if general {
            std::iter::once((None, auto.as_str())).chain(numbering::countries().iter().map(|(id, label)| (Some(id.as_ref()), label.as_str()))).collect()
        } else {
            vec![]
        };
        let country = countries.iter().position(|(code, _)| code.zip(settings.country.as_deref()).is_some_and(|(first, second)| first.eq_ignore_ascii_case(second))).unwrap_or(0);
        let lists = |menu: Menu| match menu {
            Menu::Lang => (&langs, lang),
            Menu::Country => (&countries, country),
        };
        let sections = self.sections(preferences, chosen(&langs, lang), chosen(&countries, country), links);

        let mut fire: Option<Act> = None;
        let mut pick: Option<(Menu, usize)> = None;
        // List open: it takes the keyboard; Escape closes it without closing the view.
        if let Some((menu, cursor)) = self.menu.as_mut() {
            if down {
                *cursor = (*cursor + 1).min(lists(*menu).0.len().saturating_sub(1));
            }
            if up {
                *cursor = cursor.saturating_sub(1);
            }
            self.follow |= down || up;
            if go {
                pick = Some((*menu, *cursor));
            }
            if esc {
                self.menu = None;
            }
        } else {
            close |= esc;
            let total: usize = sections.iter().map(|(_, items)| items.len()).sum();
            if down || up {
                let cursor = self.cursor.map_or(0, |cursor| if down { (cursor + 1).min(total.saturating_sub(1)) } else { cursor.saturating_sub(1) });
                self.cursor = Some(cursor);
            }
            if go && let Some(cursor) = self.cursor {
                fire = sections.iter().flat_map(|(_, items)| items).nth(cursor).map(|item| item.act.clone());
            }
        }
        let moved = self.menu.is_none() && (down || up);
        let anchor = self.rows(ui, pal, &sections, moved, &mut fire);
        if anchor.is_none() {
            self.menu = None;
        }
        if let (Some((menu, cursor)), Some(anchor)) = (self.menu, anchor) {
            let (choices, current) = lists(menu);
            let (clicked, inside) = list(ui, pal, anchor, choices, cursor, current, std::mem::take(&mut self.follow));
            if let Some(i) = clicked {
                pick = Some((menu, i));
            } else if !inside && fire.is_none() && ui.input(|input| input.pointer.any_click()) {
                // Click elsewhere: the list closes.
                self.menu = None;
            }
        }
        if let Some((menu, i)) = pick {
            self.menu = None;
            let (choices, current) = lists(menu);
            if i != current
                && let Some(choice) = choices.get(i)
            {
                let mut next = settings.clone();
                let value = choice.0.map(str::to_owned);
                match menu {
                    // The automatic country follows the new language.
                    Menu::Lang => (next.lang, next.country) = (value, None),
                    Menu::Country => next.country = value.map(|code| code.to_ascii_lowercase()),
                }
                cmds.push(Cmd::Settings { settings: next });
            }
        }
        match fire {
            Some(Act::Menu(menu)) => {
                self.menu = if self.menu.is_some_and(|(open_menu, _)| open_menu == menu) { None } else { Some((menu, lists(menu).1)) };
                self.follow = self.menu.is_some();
            }
            Some(Act::Setup) => return (cmds, Nav::Setup),
            Some(action) => {
                self.menu = None;
                cmds.extend(self.run(action, settings, preferences.device.as_ref()));
            }
            None => {}
        }
        (cmds, if close { Nav::Close } else { Nav::Stay })
    }

    /// Rows per section of the open tab, in display order (keyboard cursor target); `lang`: chosen
    /// language; `country`: country national numbers are read with (landlines stay out of SMS).
    fn sections<'a>(&self, preferences: &'a Prefs, lang: &'a str, country: &'a str, links: (bool, bool, bool)) -> Vec<Section<'a>> {
        let settings = &preferences.settings;
        let mut out: Vec<Section> = vec![];
        // Only the rows of the open tab.
        match self.tab {
            Page::General => {
            // Chosen language on the right, before the chevron.
            let open = |menu: Menu| self.menu.is_some_and(|(open_menu, _)| open_menu == menu);
            let lang_row = widget::Row { hint: lang, ..row(Some(Icon::Translate), t!("Language"), "", open(Menu::Lang)) };
            let country_row = widget::Row { sub: Some(t!("Landlines stay out of SMS")), hint: country, ..row(Some(Icon::Earth), t!("Country of phone numbers"), "", open(Menu::Country)) };
            let language = vec![
                Item { row: lang_row, ctl: Ctl::None, act: Act::Menu(Menu::Lang) },
                Item { row: country_row, ctl: Ctl::None, act: Act::Menu(Menu::Country) },
            ];
            out.push((t!("Language"), language));
            // Click on the row or Enter: next size; click on a segment: that size.
            let size_row = Item { row: row(Some(Icon::Font), t!("Text size"), "", false), ctl: Ctl::Size(settings.text_size), act: Act::Size(settings.text_size.next()) };
            let previews = Item { row: widget::Row { sub: Some(t!("Contacts the site of the link")), ..row(Some(Icon::Link), t!("Link previews"), "", false) }, ctl: Ctl::Switch(settings.link_previews), act: Act::LinkPreviews };
            out.push((t!("Display"), vec![size_row]));
            out.push((t!("Links"), vec![previews]));
            }
            Page::Notifications => {
            let notify = vec![
                Item { row: row(Some(Icon::Message), t!("New SMS"), "", false), ctl: Ctl::Switch(settings.notify_sms), act: Act::Sms },
                Item { row: row(Some(Icon::Phone), t!("Incoming calls"), "", false), ctl: Ctl::Switch(settings.notify_calls), act: Act::Calls },
                Item { row: row(Some(Icon::EyeOff), t!("Hide message text"), "", false), ctl: Ctl::Switch(settings.hide_preview), act: Act::Preview },
            ];
            out.push((t!("Notifications"), notify));
            }
            Page::Devices => {
            let mut devs = vec![];
            for device in &preferences.devices {
                let current = preferences.device.as_ref() == Some(&device.addr);
                let hint = match (current, &self.armed) {
                    (false, Some((Armed::Device(armed_device), _))) if *armed_device == device.addr => t!("Confirm: daemon restarts"),
                    (true, _) => match profiles(links) {
                        "" if device.connected => t!("connected, no profile"),
                        "" => t!("disconnected"),
                        up => up,
                    },
                    (false, _) if device.connected => t!("connected"),
                    _ => "",
                };
                devs.push(Item { row: row(Some(Icon::PhoneBluetooth), &device.name, hint, current), ctl: Ctl::None, act: Act::Device(device.addr.clone()) });
            }
            if let Some(dev) = &preferences.device
                && !preferences.devices.iter().any(|device| device.addr == *dev)
            {
                devs.insert(0, Item { row: row(Some(Icon::PhoneBluetooth), dev.as_str(), t!("not paired"), true), ctl: Ctl::None, act: Act::Device(dev.clone()) });
            }
            devs.push(Item { row: row(Some(Icon::Refresh), t!("Reconnect"), "", false), ctl: Ctl::None, act: Act::Reconnect });
            devs.push(Item { row: row(Some(Icon::BluetoothConnect), t!("Connect automatically"), "", false), ctl: Ctl::Switch(settings.auto_connect), act: Act::AutoConnect });
            devs.push(Item { row: row(Some(Icon::Bluetooth), t!("Set up a device"), "", false), ctl: Ctl::None, act: Act::Setup });
            out.push((t!("Bluetooth device"), devs));
            }
            Page::History => {
            let mut hist = vec![Item { row: row(Some(Icon::History), t!("Keep everything"), "", settings.retention_days.is_none()), ctl: Ctl::None, act: Act::Retention(None) }];
            for days in RETENTIONS {
                let label = match days {
                    30 => t!("Keep 30 days"),
                    90 => t!("Keep 90 days"),
                    _ => t!("Keep 1 year"),
                };
                hist.push(Item { row: row(Some(Icon::History), label, "", settings.retention_days == Some(days)), ctl: Ctl::None, act: Act::Retention(Some(days)) });
            }
            hist.push(Item {
                row: widget::Row { sub: Some(t!("JSON file in the Downloads folder")), ..row(Some(Icon::Download), t!("Export history"), "", false) },
                ctl: Ctl::None,
                act: Act::Export,
            });
            hist.push(Item {
                row: widget::Row { sub: Some(t!("Erase their text from this PC")), ..row(Some(Icon::Broom), t!("Purge deleted messages"), "", false) },
                ctl: Ctl::None,
                act: Act::Purge,
            });
            let clear_hint = if matches!(self.armed, Some((Armed::Clear, _))) { t!("Press again to confirm") } else { t!("Messages and calls on this PC") };
            hist.push(Item { row: widget::Row { sub: Some(clear_hint), ..row(Some(Icon::Delete), t!("Clear history"), "", false) }, ctl: Ctl::None, act: Act::Clear });
            out.push((t!("History"), hist));
            }
            Page::Replies => {
            let editing = |i: Option<usize>| self.edit.as_ref().is_some_and(|(edited, ..)| *edited == i);
            let mut replies: Vec<Item> = settings
                .quick_replies
                .iter()
                .enumerate()
                .map(|(i, reply)| Item { row: row(Some(Icon::MessageText), reply, if i == 0 { t!("default") } else { "" }, editing(Some(i))), ctl: Ctl::None, act: Act::Reply(Some(i)) })
                .collect();
            if replies.len() < QUICK_REPLIES_MAX {
                let add = widget::Row { sub: None, ..row(Some(Icon::Plus), t!("Add a reply"), "", editing(None)) };
                replies.push(Item { row: add, ctl: Ctl::None, act: Act::Reply(None) });
            }
            out.push((t!("Quick replies"), replies));
            }
        }
        out
    }

    /// Sections and rows; a click fills `fire`. Returns the row of the open list if it is visible
    /// (anchor point of the list).
    fn rows(&mut self, ui: &mut egui::Ui, pal: &Palette, sections: &[Section], moved: bool, fire: &mut Option<Act>) -> Option<egui::Rect> {
        let mut anchor: Option<egui::Rect> = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
            let mut idx = 0;
            for (title, items) in sections {
                ui.add_space(widget::GAP * 2.0);
                ui.label(widget::text(*title, font::SMALL, pal.muted()));
                ui.add_space(widget::GAP);
                for it in items {
                    let here = self.cursor == Some(idx) && self.menu.is_none();
                    let mut row = widget::Row { selected: it.row.selected || here, ..it.row };
                    let menu = if let Act::Menu(menu) = it.act { Some(menu) } else { None };
                    if menu.is_some() {
                        // Chevron position: the chosen language shifts to the left.
                        row.hint = "";
                    }
                    let resp = widget::row(ui, pal, &row);
                    match it.ctl {
                        Ctl::None => {}
                        Ctl::Switch(on) => widget::switch(ui, pal, &resp, on),
                        Ctl::Size(cur) => {
                            let labels = TextSize::ALL.map(TextSize::label);
                            let on = TextSize::ALL.iter().position(|size| *size == cur).unwrap_or(0);
                            if let Some(size) = widget::segments(ui, pal, &labels, on).and_then(|i| TextSize::ALL.get(i)) {
                                self.cursor = None;
                                *fire = Some(Act::Size(*size));
                            }
                        }
                    }
                    if let Some(menu) = menu {
                        let y = resp.rect.center().y;
                        let open = self.menu.is_some_and(|(open_menu, _)| open_menu == menu);
                        let chevron = if open { Icon::ChevronUp } else { Icon::ChevronDown };
                        widget::paint_icon(ui, chevron, egui::pos2(resp.rect.right() - size::EDGE - 7.0, y), 14.0, pal.dim(0.5));
                        ui.painter().text(
                            egui::pos2(resp.rect.right() - 36.0, y),
                            egui::Align2::RIGHT_CENTER,
                            it.row.hint,
                            widget::regular(font::BODY),
                            pal.dim(0.7),
                        );
                        // Row scrolled out of the visible area: the list has no anchor point anymore.
                        if open {
                            anchor = ui.clip_rect().intersects(resp.rect).then_some(resp.rect);
                        }
                    }
                    if here && moved {
                        resp.scroll_to_me(None);
                    }
                    if resp.clicked() {
                        self.cursor = None;
                        *fire = Some(it.act.clone());
                    }
                    idx += 1;
                }
            }
            ui.add_space(widget::GAP * 2.0);
        });
        anchor
    }

    fn run(&mut self, act: Act, settings: &Settings, device: Option<&BtAddr>) -> Vec<Cmd> {
        let with = |change: &dyn Fn(&mut Settings)| {
            let mut next = settings.clone();
            change(&mut next);
            vec![Cmd::Settings { settings: next }]
        };
        match act {
            Act::Menu(_) | Act::Setup => vec![],
            Act::Size(size) if size == settings.text_size => vec![],
            Act::Size(size) => with(&|next| next.text_size = size),
            Act::Sms => with(&|next| next.notify_sms = !next.notify_sms),
            Act::Calls => with(&|next| next.notify_calls = !next.notify_calls),
            Act::Preview => with(&|next| next.hide_preview = !next.hide_preview),
            Act::LinkPreviews => with(&|next| next.link_previews = !next.link_previews),
            Act::Retention(days) => with(&|next| next.retention_days = days),
            Act::Reconnect => vec![Cmd::Reconnect],
            Act::AutoConnect => with(&|next| next.auto_connect = !next.auto_connect),
            Act::Export => vec![Cmd::Export { key: None }],
            Act::Purge => vec![Cmd::PurgeHidden],
            Act::Device(address) if device == Some(&address) => vec![],
            Act::Device(address) => self.confirm(Armed::Device(address.clone()), Cmd::SetDevice { addr: address }),
            Act::Clear => self.confirm(Armed::Clear, Cmd::ClearHistory),
            Act::Reply(i) => {
                let text = i.and_then(|i| settings.quick_replies.get(i)).cloned().unwrap_or_default();
                (self.edit, self.focus_edit) = (Some((i, text.clone(), text)), true);
                vec![]
            }
        }
    }

    /// Field and buttons of the quick reply being edited; the new list goes out as a command.
    fn editor(&mut self, ui: &mut egui::Ui, pal: &Palette, settings: &Settings) -> Vec<Cmd> {
        let Some((at, text, orig)) = self.edit.as_mut() else { return vec![] };
        // The list may have changed since (other window, daemon reply): the edited text is looked up again,
        // and becomes a new one if it is gone.
        let at = at.and_then(|i| if settings.quick_replies.get(i) == Some(orig) { Some(i) } else { settings.quick_replies.iter().position(|reply| reply == orig) });
        let response = ui.add(widget::field(text, t!("Quick reply")).char_limit(QUICK_REPLY_LEN).desired_width(f32::INFINITY));
        if std::mem::take(&mut self.focus_edit) {
            response.request_focus();
        }
        let (enter, esc) = if response.lost_focus() { ui.input(|input| (input.key_pressed(Key::Enter), input.key_pressed(Key::Escape))) } else { (false, false) };
        ui.add_space(widget::GAP);
        let mut act = enter.then_some(Edit::Save).or(esc.then_some(Edit::Cancel));
        ui.horizontal_wrapped(|ui| {
            if widget::button(ui, pal, t!("Save"), widget::Tone::Accent).clicked() {
                act = Some(Edit::Save);
            }
            if let Some(i) = at {
                if i > 0 && widget::button(ui, pal, t!("Make default"), widget::Tone::Neutral).clicked() {
                    act = Some(Edit::First);
                }
                if widget::button(ui, pal, t!("Delete"), widget::Tone::Danger).clicked() {
                    act = Some(Edit::Delete);
                }
            }
            if widget::button(ui, pal, t!("Cancel"), widget::Tone::Neutral).clicked() {
                act = Some(Edit::Cancel);
            }
        });
        ui.add_space(widget::GAP);
        let Some(act) = act else { return vec![] };
        let mut next = settings.clone();
        let list = &mut next.quick_replies;
        match (act, at) {
            (Edit::Save, _) => {
                let clean = clean_reply(text);
                if clean.is_empty() {
                    // Nothing to keep: the field stays open.
                    self.focus_edit = true;
                    return vec![];
                }
                match at {
                    Some(i) => {
                        // `at` indexes `list` (edited reply); a stale index changes nothing.
                        if let Some(slot) = list.get_mut(i) {
                            *slot = clean;
                        }
                    }
                    None if list.len() < QUICK_REPLIES_MAX => list.push(clean),
                    None => {}
                }
            }
            (Edit::First, Some(i)) => {
                let removed = list.remove(i);
                list.insert(0, removed);
            }
            (Edit::Delete, Some(i)) => drop(list.remove(i)),
            _ => {}
        }
        self.edit = None;
        if next.quick_replies == settings.quick_replies { vec![] } else { vec![Cmd::Settings { settings: next }] }
    }

    /// First trigger: armed; second within the delay (and not too early): command.
    fn confirm(&mut self, what: Armed, cmd: Cmd) -> Vec<Cmd> {
        match &self.armed {
            Some((armed, armed_at)) if *armed == what && armed_at.elapsed() < ARM_MIN => vec![],
            Some((armed, _)) if *armed == what => {
                self.armed = None;
                vec![cmd]
            }
            _ => {
                self.armed = Some((what, Instant::now()));
                vec![]
            }
        }
    }
}

/// Drop-down list under `anchor` (bar menu: surface, `line` border), in the foreground, as high as
/// the window allows below it then scrolling; `follow`: brings the `cursor` row into view.
/// Returns the clicked row and whether the pointer is over it.
fn list(ui: &egui::Ui, pal: &Palette, anchor: egui::Rect, choices: &[(Option<&str>, &str)], cursor: usize, current: usize, follow: bool) -> (Option<usize>, bool) {
    let top = anchor.left_bottom() + egui::vec2(0.0, 4.0);
    let max_h = (ui.ctx().content_rect().bottom() - top.y - 16.0).max(120.0);
    let area = egui::Area::new(ui.id().with("menu_list")).order(egui::Order::Foreground).fixed_pos(top);
    let response = area.show(ui.ctx(), |ui| {
        egui::Frame::new()
            .fill(pal.surface(0.06))
            .stroke(egui::Stroke::new(1.0, pal.line()))
            .corner_radius(CORNER)
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(anchor.width() - 8.0);
                ScrollArea::vertical()
                    .max_height(max_h)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
                        let mut hit = None;
                        for (i, (code, name)) in choices.iter().enumerate() {
                            let icon = (i == current).then_some(Icon::Check);
                            let response = widget::row(ui, pal, &widget::Row { selected: i == cursor, ..row(icon, name, code.unwrap_or(""), i == current) });
                            if follow && i == cursor {
                                response.scroll_to_me(None);
                            }
                            if response.clicked() {
                                hit = Some(i);
                            }
                        }
                        hit
                    })
                    .inner
            })
            .inner
    });
    (response.inner, response.response.contains_pointer())
}

/// Active profiles (MAP, HFP, PBAP), acronyms not translated.
fn profiles((map, hfp, pbap): (bool, bool, bool)) -> &'static str {
    match (map, hfp, pbap) {
        (true, true, true) => "MAP · HFP · PBAP",
        (true, true, false) => "MAP · HFP",
        (true, false, true) => "MAP · PBAP",
        (false, true, true) => "HFP · PBAP",
        (true, false, false) => "MAP",
        (false, true, false) => "HFP",
        (false, false, true) => "PBAP",
        (false, false, false) => "",
    }
}

fn row<'a>(icon: Option<Icon>, label: &'a str, hint: &'a str, selected: bool) -> widget::Row<'a> {
    widget::Row { icon, label, sub: None, hint, badge: 0, selected, strong: selected }
}
