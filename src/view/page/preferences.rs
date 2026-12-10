//! Settings view (right panel), in tabs: General (language, text size), Notifications, Devices, History,
//! Replies (quick replies of declined calls).
//! The settings belong to the daemon: each change goes out as a command, the display follows its reply.

use std::time::{Duration, Instant};

use crate::core::i18n;
use crate::model::address::BluetoothAddress;
use crate::model::numbering;
use crate::model::protocol::Command;
use crate::model::settings::{QUICK_REPLIES_MAXIMUM, QUICK_REPLY_LENGTH, RETENTIONS, Settings, TextSize, clean_reply};
use crate::model::state::PublishedSettings;
use crate::translate;
use crate::view::widget;
use crate::view::theme::icons::Icon;
use crate::view::theme::{CORNER, Palette, font, size};
use eframe::egui::{self, Key, ScrollArea};

/// Time during which an action awaiting confirmation waits for its second trigger.
const ARM: Duration = Duration::from_secs(5);
/// Second trigger too close to the first (accidental double click): ignored.
const ARM_MINIMUM: Duration = Duration::from_millis(300);

/// Action to confirm (second click or second Enter).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Armed {
    Device(BluetoothAddress),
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
pub struct Preferences {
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
            Self::General => translate!("General"),
            Self::Notifications => translate!("Notifications"),
            Self::Devices => translate!("Devices"),
            Self::History => translate!("History"),
            Self::Replies => translate!("Replies"),
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&variant| variant == self).unwrap_or(0)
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
    Language,
    Country,
}

/// Choices of a list: stored value (`None`: automatic) and label.
type Choices<'a> = Vec<(Option<&'a str>, &'a str)>;

/// Preferences row: its rendering and what it triggers.
struct Item<'a> {
    row: widget::Row<'a>,
    control: Control,
    action: Action,
}

/// Command shown on the right of the row.
enum Control {
    None,
    /// Switch and its state.
    Switch(bool),
    /// Text size choice and the size in effect.
    Size(TextSize),
}

/// Section: title and rows.
type Section<'a> = (&'a str, Vec<Item<'a>>);

#[derive(Clone)]
enum Action {
    Menu(Menu),
    Size(TextSize),
    LinkPreviews,
    Sms,
    Calls,
    Preview,
    Device(BluetoothAddress),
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
fn chosen<'a>(choices: &Choices<'a>, i: usize) -> &'a str {
    choices.get(i).map_or("", |(_, label)| label)
}

/// Key pressed at this frame, auto-repeat excluded: holding Enter confirms nothing.
fn pressed(ui: &egui::Ui, key: Key) -> bool {
    ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Key { key: pressed, pressed: true, repeat: false, .. } if *pressed == key)))
}

impl Preferences {
    /// Rendering; returns the commands to send to the daemon and what the window does next.
    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette, preferences: Option<&PublishedSettings>, links: (bool, bool, bool)) -> (Vec<Command>, Nav) {
        if self.armed.as_ref().is_some_and(|(_, armed_at)| armed_at.elapsed() > ARM) {
            self.armed = None;
        }
        if self.armed.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        // Keyboard only if no field has focus.
        let free = ui.ctx().memory(egui::Memory::focused).is_none() && !egui::Popup::is_any_open(ui.ctx());
        let (down, up, go, esc) = if free {
            let (down, up) = ui.input(|input| (input.key_pressed(Key::ArrowDown), input.key_pressed(Key::ArrowUp)));
            (down, up, pressed(ui, Key::Enter) || pressed(ui, Key::Space), pressed(ui, Key::Escape))
        } else {
            (false, false, false, false)
        };
        let (left, right) = if free && self.menu.is_none() { ui.input(|input| (input.key_pressed(Key::ArrowLeft), input.key_pressed(Key::ArrowRight))) } else { (false, false) };
        let rect = widget::header_with(ui, palette, Icon::Cog, translate!("SETTINGS"), 60.0);
        let mut close = widget::header_button(ui, palette, rect, Icon::Close).on_hover_text(translate!("Close (Esc)")).clicked();
        widget::rule(ui, palette);
        ui.add_space(12.0);
        let Some(published) = preferences else {
            widget::hint(ui, palette, translate!("Settings unavailable: daemon not connected"));
            return (vec![], if close || esc { Nav::Close } else { Nav::Stay });
        };
        let labels = Page::ALL.map(Page::label);
        let tab = self.tab.index();
        // Click: mouse mode; arrows: keyboard cursor on the first row of the tab.
        let switch = match widget::tabs(ui, palette, &labels, tab) {
            Some(i) => Some((i, None)),
            None if left => Some((tab.saturating_sub(1), Some(0))),
            None if right => Some((tab + 1, Some(0))),
            None => None,
        };
        if let Some((i, cursor)) = switch {
            (self.tab, self.cursor, self.armed, self.menu) = (Page::at(i), cursor, None, None);
        }
        ui.add_space(widget::GAP);
        let settings = &published.settings;
        let mut commands = if self.tab == Page::Replies { self.editor(ui, palette, settings) } else { vec![] };

        // Drop-down lists of the General tab only: about 250 countries not gathered for nothing.
        let general = self.tab == Page::General;
        // Language choice: system, then each available language under its name.
        let langs: Choices = if general {
            std::iter::once((None, translate!("System language"))).chain(published.langs.iter().map(|code| (Some(code.as_str()), i18n::native_name(code)))).collect()
        } else {
            vec![]
        };
        let language = langs.iter().position(|(code, _)| *code == settings.language.as_deref()).unwrap_or(0);
        // Country choice: automatic (the one of the chosen language, else of the system locale, as the daemon
        // resolves it), then each country.
        let auto = if general { published.auto.map_or_else(|| translate!("Automatic").to_owned(), |id| translate!("Automatic ({0})", numbering::label(id))) } else { String::new() };
        let countries: Choices = if general {
            std::iter::once((None, auto.as_str())).chain(numbering::countries().iter().map(|(id, label)| (Some(id.as_ref()), label.as_str()))).collect()
        } else {
            vec![]
        };
        let country = countries.iter().position(|(code, _)| code.zip(settings.country.as_deref()).is_some_and(|(first, second)| first.eq_ignore_ascii_case(second))).unwrap_or(0);
        let lists = |menu: Menu| match menu {
            Menu::Language => (&langs, language),
            Menu::Country => (&countries, country),
        };
        let sections = self.sections(published, chosen(&langs, language), chosen(&countries, country), links);

        let mut fire: Option<Action> = None;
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
                fire = sections.iter().flat_map(|(_, items)| items).nth(cursor).map(|item| item.action.clone());
            }
        }
        let moved = self.menu.is_none() && (down || up);
        let anchor = self.rows(ui, palette, &sections, moved, &mut fire);
        if anchor.is_none() {
            self.menu = None;
        }
        if let (Some((menu, cursor)), Some(row_rect)) = (self.menu, anchor) {
            let (choices, current) = lists(menu);
            let (clicked, inside) = list(ui, palette, row_rect, choices, cursor, current, std::mem::take(&mut self.follow));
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
                    Menu::Language => (next.language, next.country) = (value, None),
                    Menu::Country => next.country = value.map(|code| code.to_ascii_lowercase()),
                }
                commands.push(Command::Settings { settings: next });
            }
        }
        match fire {
            Some(Action::Menu(menu)) => {
                self.menu = if self.menu.is_some_and(|(open_menu, _)| open_menu == menu) { None } else { Some((menu, lists(menu).1)) };
                self.follow = self.menu.is_some();
            }
            Some(Action::Setup) => return (commands, Nav::Setup),
            Some(action) => {
                self.menu = None;
                commands.extend(self.run(action, settings, published.device.as_ref()));
            }
            None => {}
        }
        (commands, if close { Nav::Close } else { Nav::Stay })
    }

    /// Rows per section of the open tab, in display order (keyboard cursor target); `language_name`: chosen
    /// language; `country`: country national numbers are read with (landlines stay out of SMS).
    fn sections<'a>(&self, published: &'a PublishedSettings, language_name: &'a str, country: &'a str, links: (bool, bool, bool)) -> Vec<Section<'a>> {
        let settings = &published.settings;
        let mut out: Vec<Section> = vec![];
        // Only the rows of the open tab.
        match self.tab {
            Page::General => {
            // Chosen language on the right, before the chevron.
            let open = |menu: Menu| self.menu.is_some_and(|(open_menu, _)| open_menu == menu);
            let language_row = widget::Row { hint: language_name, ..row(Some(Icon::Translate), translate!("Language"), "", open(Menu::Language)) };
            let country_row = widget::Row { subtitle: Some(translate!("Landlines stay out of SMS")), hint: country, ..row(Some(Icon::Earth), translate!("Country of phone numbers"), "", open(Menu::Country)) };
            let language = vec![
                Item { row: language_row, control: Control::None, action: Action::Menu(Menu::Language) },
                Item { row: country_row, control: Control::None, action: Action::Menu(Menu::Country) },
            ];
            out.push((translate!("Language"), language));
            // Click on the row or Enter: next size; click on a segment: that size.
            let size_row = Item { row: row(Some(Icon::Font), translate!("Text size"), "", false), control: Control::Size(settings.text_size), action: Action::Size(settings.text_size.next()) };
            let previews = Item { row: widget::Row { subtitle: Some(translate!("The site sees your IP address and when you read the message")), ..row(Some(Icon::Link), translate!("Link previews"), "", false) }, control: Control::Switch(settings.link_previews), action: Action::LinkPreviews };
            out.push((translate!("Display"), vec![size_row]));
            out.push((translate!("Links"), vec![previews]));
            }
            Page::Notifications => {
            let notify = vec![
                Item { row: row(Some(Icon::Message), translate!("New SMS"), "", false), control: Control::Switch(settings.notify_sms), action: Action::Sms },
                Item { row: row(Some(Icon::Phone), translate!("Incoming calls"), "", false), control: Control::Switch(settings.notify_calls), action: Action::Calls },
                Item { row: widget::Row { subtitle: Some(translate!("Recommended: verification codes stay hidden")), ..row(Some(Icon::EyeOff), translate!("Hide message text"), "", false) }, control: Control::Switch(settings.hide_preview), action: Action::Preview },
            ];
            out.push((translate!("Notifications"), notify));
            }
            Page::Devices => {
            let mut devices = vec![];
            for device in &published.devices {
                let current = published.device.as_ref() == Some(&device.address);
                let hint = match (current, &self.armed) {
                    (false, Some((Armed::Device(armed_device), _))) if *armed_device == device.address => translate!("Confirm: daemon restarts"),
                    (true, _) => match profiles(links) {
                        "" if device.connected => translate!("connected, no profile"),
                        "" => translate!("disconnected"),
                        up => up,
                    },
                    (false, _) if device.connected => translate!("connected"),
                    _ => "",
                };
                devices.push(Item { row: row(Some(Icon::PhoneBluetooth), &device.name, hint, current), control: Control::None, action: Action::Device(device.address.clone()) });
            }
            if let Some(current_address) = &published.device
                && !published.devices.iter().any(|device| device.address == *current_address)
            {
                devices.insert(0, Item { row: row(Some(Icon::PhoneBluetooth), current_address.as_str(), translate!("not paired"), true), control: Control::None, action: Action::Device(current_address.clone()) });
            }
            devices.push(Item { row: row(Some(Icon::Refresh), translate!("Reconnect"), "", false), control: Control::None, action: Action::Reconnect });
            devices.push(Item { row: row(Some(Icon::BluetoothConnect), translate!("Connect automatically"), "", false), control: Control::Switch(settings.auto_connect), action: Action::AutoConnect });
            devices.push(Item { row: row(Some(Icon::Bluetooth), translate!("Set up a device"), "", false), control: Control::None, action: Action::Setup });
            out.push((translate!("Bluetooth device"), devices));
            }
            Page::History => {
            let mut history = vec![Item { row: row(Some(Icon::History), translate!("Keep everything"), "", settings.retention_days.is_none()), control: Control::None, action: Action::Retention(None) }];
            for days in RETENTIONS {
                let label = match days {
                    30 => translate!("Keep 30 days"),
                    90 => translate!("Keep 90 days"),
                    _ => translate!("Keep 1 year"),
                };
                history.push(Item { row: row(Some(Icon::History), label, "", settings.retention_days == Some(days)), control: Control::None, action: Action::Retention(Some(days)) });
            }
            history.push(Item {
                row: widget::Row { subtitle: Some(translate!("JSON file in the Downloads folder")), ..row(Some(Icon::Download), translate!("Export history"), "", false) },
                control: Control::None,
                action: Action::Export,
            });
            history.push(Item {
                row: widget::Row { subtitle: Some(translate!("Deleted messages are only hidden until purged")), ..row(Some(Icon::Broom), translate!("Purge deleted messages"), "", false) },
                control: Control::None,
                action: Action::Purge,
            });
            let clear_hint = if matches!(self.armed, Some((Armed::Clear, _))) { translate!("Press again to confirm") } else { translate!("Messages and calls on this PC") };
            history.push(Item { row: widget::Row { subtitle: Some(clear_hint), ..row(Some(Icon::Delete), translate!("Clear history"), "", false) }, control: Control::None, action: Action::Clear });
            out.push((translate!("History"), history));
            }
            Page::Replies => {
            let editing = |i: Option<usize>| self.edit.as_ref().is_some_and(|(edited, ..)| *edited == i);
            let mut replies: Vec<Item> = settings
                .quick_replies
                .iter()
                .enumerate()
                .map(|(i, reply)| Item { row: row(Some(Icon::MessageText), reply, if i == 0 { translate!("default") } else { "" }, editing(Some(i))), control: Control::None, action: Action::Reply(Some(i)) })
                .collect();
            if replies.len() < QUICK_REPLIES_MAXIMUM {
                let add = widget::Row { subtitle: None, ..row(Some(Icon::Plus), translate!("Add a reply"), "", editing(None)) };
                replies.push(Item { row: add, control: Control::None, action: Action::Reply(None) });
            }
            out.push((translate!("Quick replies"), replies));
            }
        }
        out
    }

    /// Sections and rows; a click fills `fire`. Returns the row of the open list if it is visible
    /// (anchor point of the list).
    fn rows(&mut self, ui: &mut egui::Ui, palette: &Palette, sections: &[Section], moved: bool, fire: &mut Option<Action>) -> Option<egui::Rect> {
        let mut anchor: Option<egui::Rect> = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
            let mut index = 0;
            for (title, items) in sections {
                ui.add_space(widget::GAP * 2.0);
                ui.label(widget::text(*title, font::SMALL, palette.muted()));
                ui.add_space(widget::GAP);
                for it in items {
                    let here = self.cursor == Some(index) && self.menu.is_none();
                    let mut row = widget::Row { selected: it.row.selected || here, ..it.row };
                    let menu = if let Action::Menu(menu) = it.action { Some(menu) } else { None };
                    if menu.is_some() {
                        // Chevron position: the chosen language shifts to the left.
                        row.hint = "";
                    }
                    let response = widget::row(ui, palette, &row);
                    match it.control {
                        Control::None => {}
                        Control::Switch(on) => widget::switch(ui, palette, &response, on),
                        Control::Size(current) => {
                            let labels = TextSize::ALL.map(TextSize::label);
                            let on = TextSize::ALL.iter().position(|size| *size == current).unwrap_or(0);
                            if let Some(size) = widget::segments(ui, palette, &labels, on).and_then(|i| TextSize::ALL.get(i)) {
                                self.cursor = None;
                                *fire = Some(Action::Size(*size));
                            }
                        }
                    }
                    if let Some(opened) = menu {
                        let y = response.rect.center().y;
                        let open = self.menu.is_some_and(|(open_menu, _)| open_menu == opened);
                        let chevron = if open { Icon::ChevronUp } else { Icon::ChevronDown };
                        widget::paint_icon(ui, chevron, egui::pos2(response.rect.right() - size::EDGE - 7.0, y), 14.0, palette.dim(0.5));
                        ui.painter().text(
                            egui::pos2(response.rect.right() - 36.0, y),
                            egui::Align2::RIGHT_CENTER,
                            it.row.hint,
                            widget::regular(font::BODY),
                            palette.dim(0.7),
                        );
                        // Row scrolled out of the visible area: the list has no anchor point anymore.
                        if open {
                            anchor = ui.clip_rect().intersects(response.rect).then_some(response.rect);
                        }
                    }
                    if here && moved {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        self.cursor = None;
                        *fire = Some(it.action.clone());
                    }
                    index += 1;
                }
            }
            ui.add_space(widget::GAP * 2.0);
        });
        anchor
    }

    fn run(&mut self, action: Action, settings: &Settings, device: Option<&BluetoothAddress>) -> Vec<Command> {
        let with = |change: &dyn Fn(&mut Settings)| {
            let mut next = settings.clone();
            change(&mut next);
            vec![Command::Settings { settings: next }]
        };
        match action {
            Action::Menu(_) | Action::Setup => vec![],
            Action::Size(size) if size == settings.text_size => vec![],
            Action::Size(size) => with(&|next| next.text_size = size),
            Action::Sms => with(&|next| next.notify_sms = !next.notify_sms),
            Action::Calls => with(&|next| next.notify_calls = !next.notify_calls),
            Action::Preview => with(&|next| next.hide_preview = !next.hide_preview),
            Action::LinkPreviews => with(&|next| next.link_previews = !next.link_previews),
            Action::Retention(days) => with(&|next| next.retention_days = days),
            Action::Reconnect => vec![Command::Reconnect],
            Action::AutoConnect => with(&|next| next.auto_connect = !next.auto_connect),
            Action::Export => vec![Command::Export { key: None }],
            Action::Purge => vec![Command::PurgeHidden],
            Action::Device(address) if device == Some(&address) => vec![],
            Action::Device(address) => self.confirm(Armed::Device(address.clone()), Command::SetDevice { address }),
            Action::Clear => self.confirm(Armed::Clear, Command::ClearHistory),
            Action::Reply(i) => {
                let text = i.and_then(|i| settings.quick_replies.get(i)).cloned().unwrap_or_default();
                (self.edit, self.focus_edit) = (Some((i, text.clone(), text)), true);
                vec![]
            }
        }
    }

    /// Field and buttons of the quick reply being edited; the new list goes out as a command.
    fn editor(&mut self, ui: &mut egui::Ui, palette: &Palette, settings: &Settings) -> Vec<Command> {
        let Some((at, text, orig)) = self.edit.as_mut() else { return vec![] };
        // The list may have changed since (other window, daemon reply): the edited text is looked up again,
        // and becomes a new one if it is gone.
        let at = at.and_then(|i| if settings.quick_replies.get(i) == Some(orig) { Some(i) } else { settings.quick_replies.iter().position(|reply| reply == orig) });
        let response = ui.add(widget::field(text, translate!("Quick reply")).char_limit(QUICK_REPLY_LENGTH).desired_width(f32::INFINITY));
        if std::mem::take(&mut self.focus_edit) {
            response.request_focus();
        }
        let (enter, esc) = if response.lost_focus() { ui.input(|input| (input.key_pressed(Key::Enter), input.key_pressed(Key::Escape))) } else { (false, false) };
        ui.add_space(widget::GAP);
        let mut action = enter.then_some(Edit::Save).or(esc.then_some(Edit::Cancel));
        ui.horizontal_wrapped(|ui| {
            if widget::button(ui, palette, translate!("Save"), widget::Tone::Accent).clicked() {
                action = Some(Edit::Save);
            }
            if let Some(i) = at {
                if i > 0 && widget::button(ui, palette, translate!("Make default"), widget::Tone::Neutral).clicked() {
                    action = Some(Edit::First);
                }
                if widget::button(ui, palette, translate!("Delete"), widget::Tone::Danger).clicked() {
                    action = Some(Edit::Delete);
                }
            }
            if widget::button(ui, palette, translate!("Cancel"), widget::Tone::Neutral).clicked() {
                action = Some(Edit::Cancel);
            }
        });
        ui.add_space(widget::GAP);
        let Some(action) = action else { return vec![] };
        let mut next = settings.clone();
        let list = &mut next.quick_replies;
        match (action, at) {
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
                    None if list.len() < QUICK_REPLIES_MAXIMUM => list.push(clean),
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
        if next.quick_replies == settings.quick_replies { vec![] } else { vec![Command::Settings { settings: next }] }
    }

    /// First trigger: armed; second within the delay (and not too early): command.
    fn confirm(&mut self, what: Armed, command: Command) -> Vec<Command> {
        match &self.armed {
            Some((armed, armed_at)) if *armed == what && armed_at.elapsed() < ARM_MINIMUM => vec![],
            Some((armed, _)) if *armed == what => {
                self.armed = None;
                vec![command]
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
fn list(ui: &egui::Ui, palette: &Palette, anchor: egui::Rect, choices: &[(Option<&str>, &str)], cursor: usize, current: usize, follow: bool) -> (Option<usize>, bool) {
    let top = anchor.left_bottom() + egui::vec2(0.0, 4.0);
    let maximum_height = (ui.ctx().content_rect().bottom() - top.y - 16.0).max(120.0);
    let area = egui::Area::new(ui.id().with("menu_list")).order(egui::Order::Foreground).fixed_pos(top);
    let response = area.show(ui.ctx(), |ui| {
        egui::Frame::new()
            .fill(palette.surface(0.06))
            .stroke(egui::Stroke::new(1.0, palette.line()))
            .corner_radius(CORNER)
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(anchor.width() - 8.0);
                ScrollArea::vertical()
                    .max_height(maximum_height)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = widget::ROW_GAP;
                        let mut hit = None;
                        for (i, (code, name)) in choices.iter().enumerate() {
                            let icon = (i == current).then_some(Icon::Check);
                            let response = widget::row(ui, palette, &widget::Row { selected: i == cursor, ..row(icon, name, code.unwrap_or(""), i == current) });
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
    widget::Row { icon, label, subtitle: None, hint, badge: 0, selected, strong: selected }
}
