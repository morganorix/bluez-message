//! Conversation thread: header (title, number, Call), bubbles, call lines, reactions.
//! Changes neither the state nor the daemon: returns the requested actions.

use std::borrow::Cow;
use std::sync::Arc;

use crate::model::attachment;
use crate::model::protocol::{CallKind, Item};
use crate::model::state::{Conversation, Delivery, FOCUS_FOR, Focus, Message, Revision};
use crate::model::tapback::{self, Badge};
use crate::translate;
use crate::view::theme::icons::Icon;
use crate::view::theme::{CORNER, Palette, font};
use crate::view::widget;
use crate::view::widget::emoji::{self, Emojis};
use crate::view::widget::link;
use crate::view::widget::preview::{Card, Previews};
use eframe::egui::{self, Align, Align2, Frame, Layout, Margin, ScrollArea};

/// Action requested in the thread, applied by the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadAction {
    Resend(String),
    React(&'static str, String),
    Delete(Item),
    Dial,
    /// Next page of older messages from the history.
    Older,
}

/// How a thread is shown.
pub struct DisplayOptions<'a> {
    /// State revision (cache of the folded reactions).
    pub revision: Revision,
    /// Call lines only.
    pub calls_only: bool,
    /// The history may hold older messages: "Older messages" offered at the top.
    pub older: bool,
    /// Message to bring into view and highlight (search result).
    pub focus: Option<&'a Focus>,
}

/// Thread of conversation `conversation` shown as `view`; `previews`: link previews, `None` when disabled.
pub fn show_conversation(ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, mut previews: Option<&mut Previews>, conversation: &Conversation, view: &DisplayOptions) -> Vec<ThreadAction> {
    let (revision, calls_only) = (view.revision, view.calls_only);
    let dial = header(ui, palette, &conversation.name, &conversation.number);
    if calls_only && conversation.last_call().is_none() {
        placeholder(ui, palette, translate!("No calls"));
        return if dial { vec![ThreadAction::Dial] } else { vec![] };
    }
    let maximum_width = ui.available_width() * 0.7;
    let mut requested = vec![];
    // First frame of the thread: emojis already present do not animate, only new ones.
    let now = ui.input(|input| input.time);
    let opened = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(egui::Id::new(("thread", &conversation.key)), || now));
    // Opening (another conversation, or no thread on the previous pass): a fresh scroll state, stuck to the end, so the
    // thread starts at the last message instead of the offset left by the previous one. A search jump scrolls itself.
    let (shown, pass, key) = (egui::Id::new("thread-shown"), ui.ctx().cumulative_pass_nr(), egui::Id::new(&conversation.key));
    let last = ui.data_mut(|data| data.get_temp::<(egui::Id, u64, u64)>(shown));
    let opening = last.is_none_or(|(index, shown_pass, _)| index != key || shown_pass + 1 < pass) && view.focus.is_none_or(|focus| focus.key != conversation.key);
    let generation = match last {
        Some((_, _, generation)) if !opening => generation,
        _ => pass,
    };
    ui.data_mut(|data| data.insert_temp(shown, (key, pass, generation)));
    ScrollArea::vertical().id_salt(("thread", generation)).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = widget::GAP;
        // Reactions folded into a badge on the targeted message: computed again only when the state changes.
        let fold = folded(ui, conversation, revision);
        // Rank of each emoji message among those with the same text and direction: stable identity
        // despite a deletion, a history loaded earlier or a pending bubble replaced at send time.
        let mut rank: std::collections::HashMap<(&str, bool), usize> = std::collections::HashMap::new();
        if view.older && !calls_only {
            ui.vertical_centered(|ui| {
                if widget::button(ui, palette, translate!("Older messages"), widget::Tone::Accent).clicked() {
                    requested.push(ThreadAction::Older);
                }
            });
        }
        // `fold` has one entry per message of `conversation`.
        for ((message, &folded), badges) in conversation.messages.iter().zip(&fold.folded).zip(&fold.badges) {
            if folded || (calls_only && message.call.is_none()) {
                continue;
            }
            if let Some(focus) = view.focus.filter(|focus| focus.key == conversation.key && focus.is(message)) {
                let response = ui.scope(|ui| bubble(ui, palette, emojis, previews.as_deref_mut(), message, badges, maximum_width, &mut requested)).response;
                spotlight(ui, palette, focus, &response);
                continue;
            }
            if let Some((kind, seconds)) = message.call {
                call_line(ui, palette, message, kind, seconds, &mut requested);
                continue;
            }
            if emoji::only(&message.text) {
                let count = rank.entry((message.text.as_str(), message.outgoing)).or_default();
                let id = egui::Id::new(("emoji", &conversation.key, &message.text, message.outgoing, *count));
                *count += 1;
                let seen = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(id, || now));
                big(ui, palette, emojis, message, badges, (seen > opened).then_some(now - seen), &mut requested);
                continue;
            }
            bubble(ui, palette, emojis, previews.as_deref_mut(), message, badges, maximum_width, &mut requested);
        }
    });
    if dial {
        requested.push(ThreadAction::Dial);
    }
    requested
}

/// Search result reached: brought into view once, outlined while [`FOCUS_FOR`] fades.
fn spotlight(ui: &egui::Ui, palette: &Palette, focus: &Focus, response: &egui::Response) {
    let id = egui::Id::new(("focus", &focus.key));
    if ui.data(|data| data.get_temp::<std::time::Instant>(id)) != Some(focus.at) {
        ui.data_mut(|data| data.insert_temp(id, focus.at));
        response.scroll_to_me(Some(Align::Center));
    }
    let left = FOCUS_FOR.saturating_sub(focus.at.elapsed()).as_secs_f32() / FOCUS_FOR.as_secs_f32();
    if left > 0.0 {
        let stroke = egui::Stroke::new(2.0, palette.accent.gamma_multiply(left));
        ui.painter().rect_stroke(response.rect.expand(3.0), CORNER, stroke, egui::StrokeKind::Outside);
        ui.ctx().request_repaint();
    }
}

/// [`tapback::fold`] of `conversation`, kept in egui's memory as long as the state stays at revision `revision`.
fn folded(ui: &egui::Ui, conversation: &Conversation, revision: Revision) -> Arc<tapback::Fold> {
    let id = egui::Id::new(("fold", &conversation.key));
    if let Some((cached_revision, fold)) = ui.data(|data| data.get_temp::<(Revision, Arc<tapback::Fold>)>(id))
        && cached_revision == revision
    {
        return fold;
    }
    let fold = Arc::new(tapback::fold(&conversation.messages));
    ui.data_mut(|data| data.insert_temp(id, (revision, Arc::clone(&fold))));
    fold
}

/// Contact or number without a conversation: header only; `true` if Call is clicked.
pub fn contact(ui: &mut egui::Ui, palette: &Palette, name: &str, number: &str, calls_only: bool) -> bool {
    let dial = header(ui, palette, name, number);
    placeholder(ui, palette, if calls_only { translate!("No calls yet") } else { translate!("No messages yet: write below or call") });
    dial
}

/// Text centred in the thread area.
pub fn placeholder(ui: &mut egui::Ui, palette: &Palette, message: &str) {
    ui.centered_and_justified(|ui| ui.label(widget::text(message, font::BODY, palette.muted())));
}

/// Centred call line, like a `Hint`: 11 at 40 % (missed in danger); deletion on right click.
fn call_line(ui: &mut egui::Ui, palette: &Palette, message: &Message, kind: CallKind, seconds: u64, requested: &mut Vec<ThreadAction>) {
    let color = if kind == CallKind::Missed { palette.danger } else { palette.muted() };
    let response = ui.vertical_centered(|ui| {
        let label = widget::text(format!("{}  ·  {}", call_label(kind, seconds), short_stamp(&message.timestamp)), font::SMALL, color);
        ui.add(egui::Button::image_and_text(widget::small_icon(Icon::Phone, color), label).frame(false))
    });
    response.inner.context_menu(|ui| {
        if widget::menu_item(ui, Icon::Delete, translate!("Delete")).clicked() {
            requested.push(ThreadAction::Delete(message.item()));
        }
    });
}

/// SMS bubble: pending (progress bar), failed (resend button), right-click menu
/// (react, resend, copy, delete); reactions as badges on the top corner; preview of the first
/// link below the text, once loaded.
#[expect(clippy::too_many_arguments)]
fn bubble(ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, previews: Option<&mut Previews>, message: &Message, badges: &[Badge], maximum_width: f32, requested: &mut Vec<ThreadAction>) {
    if !badges.is_empty() {
        ui.add_space(BADGE_R);
    }
    let layout = if message.outgoing { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
    // Height 0: the row takes the bubble's height, not that of the scrolling area.
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.0), layout, |ui| {
        // MapInfo inset (`foreground` 4 %, 12 margin); mine in accent 15 %, like the chips.
        let fill = match (message.outgoing, message.delivery) {
            (_, Delivery::Failed) => palette.danger.gamma_multiply(0.15),
            (true, _) => palette.accent.gamma_multiply(0.15),
            (false, _) => palette.dim(0.04),
        };
        let ink = if message.delivery == Delivery::Pending { palette.foreground.gamma_multiply(0.6) } else { palette.foreground };
        // Click sense registered below the content: links and the preview card keep their clicks.
        let shown = ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
            Frame::new().fill(fill).corner_radius(CORNER).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_max_width(maximum_width);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let label = emojis.label(ui, attachment::shown(&message.text).as_deref().unwrap_or(&message.text), font::BODY, ink);
                    if let Some(cache) = previews
                        && let Some(url) = link::links(&message.text).first().copied()
                        && let Some(found_card) = if ui.is_rect_visible(label.rect) { cache.get(ui.ctx(), url) } else { cache.ready(url) }
                    {
                        card(ui, palette, url, found_card);
                    }
                    match message.delivery {
                        Delivery::Pending => progress(ui, palette, label.rect.width().max(90.0)),
                        Delivery::Failed => drop(ui.label(widget::text(translate!("Not sent"), font::TINY, palette.danger))),
                        Delivery::Done => drop(ui.label(widget::text(short_stamp(&message.timestamp), font::TINY, palette.muted()))),
                    }
                });
            });
        });
        actions(ui, palette, emojis, message, &shown.response, badges, requested);
    });
}

/// Height of the thumbnail in a preview card.
const CARD_THUMB: f32 = 48.0;

/// Preview card of `url`: thumbnail, bold title, description on 2 lines, domain; a click opens `url`.
fn card(ui: &mut egui::Ui, palette: &Palette, url: &str, conversation: &Card) {
    let response = Frame::new().fill(palette.dim(0.06)).corner_radius(CORNER).inner_margin(Margin::same(6)).show(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(tex) = &conversation.image {
                let [tw, th] = tex.size().map(|side| side.max(1) as f32);
                let size = egui::vec2((tw * CARD_THUMB / th).min(2.0 * CARD_THUMB), CARD_THUMB);
                ui.add(egui::Image::new((tex.id(), size)).corner_radius(CORNER / 2));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let wrap = ui.available_width();
                let rows = |text: &str, font: egui::FontId, color, maximum_rows| {
                    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, wrap);
                    job.wrap.max_rows = maximum_rows;
                    job
                };
                let title = rows(&conversation.title, widget::bold_font(font::BODY), palette.foreground, 2);
                ui.add(egui::Label::new(title).selectable(false));
                if !conversation.description.is_empty() {
                    let description = rows(&conversation.description, widget::regular(font::SMALL), palette.muted(), 2);
                    ui.add(egui::Label::new(description).selectable(false));
                }
                ui.add(egui::Label::new(widget::text(&conversation.domain, font::TINY, palette.muted())).selectable(false));
            });
        });
    });
    let response = response.response.interact(egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, true, &conversation.title));
    if response.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

/// After the bubble (or emojis) of `message`: badges, resend button on failure, right-click menu
/// (react, resend, copy, delete); no menu while sending.
fn actions(ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, message: &Message, shown: &egui::Response, badges: &[Badge], requested: &mut Vec<ThreadAction>) {
    badges_on(ui, palette, emojis, shown.rect, message.outgoing, badges);
    if message.delivery == Delivery::Failed && widget::icon_button(ui, palette, Icon::Refresh).on_hover_text(translate!("Resend")).clicked() {
        requested.push(ThreadAction::Resend(message.text.clone()));
    }
    if message.delivery == Delivery::Pending {
        return;
    }
    shown.interact(egui::Sense::click()).context_menu(|ui| {
        if !message.outgoing {
            ui.horizontal(|ui| {
                for (emoji, _) in tapback::KINDS {
                    if ui.add(emojis.button(ui.ctx(), emoji, 20.0, palette.foreground).frame(false)).on_hover_text(tapback::label(emoji)).clicked() {
                        requested.push(ThreadAction::React(emoji, message.text.clone()));
                        ui.close();
                    }
                }
            });
            ui.separator();
        }
        if message.outgoing && widget::menu_item(ui, Icon::Refresh, translate!("Resend")).clicked() {
            requested.push(ThreadAction::Resend(message.text.clone()));
        }
        if widget::menu_item(ui, Icon::Copy, translate!("Copy")).clicked() {
            ui.ctx().copy_text(message.text.clone());
        }
        if widget::menu_item(ui, Icon::Delete, translate!("Delete")).clicked() {
            requested.push(ThreadAction::Delete(message.item()));
        }
    });
}

/// Duration of an emoji message's appearance (bounce then sway), in seconds.
const POP: f64 = 1.2;

/// Emoji-only message: large, frameless, timestamp (or send state) below;
/// `age`: seconds since it appeared on screen, `None` if it was there when the thread opened.
fn big(ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis, message: &Message, badges: &[Badge], age: Option<f64>, requested: &mut Vec<ThreadAction>) {
    if !badges.is_empty() {
        ui.add_space(BADGE_R);
    }
    let layout = if message.outgoing { Layout::right_to_left(Align::Min) } else { Layout::left_to_right(Align::Min) };
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.0), layout, |ui| {
        let ink = if message.delivery == Delivery::Pending { palette.foreground.gamma_multiply(0.6) } else { palette.foreground };
        // Stuck-together colour emojis (spaces removed); without the font, the text as is.
        let compact: String = message.text.split_whitespace().collect();
        let text = message.text.trim();
        let column = Layout::top_down(if message.outgoing { Align::Max } else { Align::Min });
        let shown = ui
            .with_layout(column, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                let wide = emojis.width(ui.ctx(), &compact, font::EMOJI);
                let wide = wide.unwrap_or_else(|| ui.painter().layout_no_wrap(text.to_owned(), widget::regular(font::EMOJI), ink).size().x);
                // Glyph height, without the font's line spacing: timestamp close to the emojis.
                let (rect, response) = ui.allocate_exact_size(egui::vec2(wide, font::EMOJI), egui::Sense::hover());
                pop(ui, emojis, rect, &compact, text, ink, age);
                match message.delivery {
                    Delivery::Pending => progress(ui, palette, rect.width().max(40.0)),
                    Delivery::Failed => drop(ui.label(widget::text(translate!("Not sent"), font::TINY, palette.danger))),
                    Delivery::Done => drop(ui.label(widget::text(short_stamp(&message.timestamp), font::TINY, palette.muted()))),
                }
                response
            })
            .inner;
        actions(ui, palette, emojis, message, &shown, badges, requested);
    });
}

/// Draws `compact` as colour emojis (otherwise `text`) large at the centre of `rect`; during [`POP`] after its arrival: pops up
/// slightly overshooting its size, then sways with damping.
fn pop(ui: &egui::Ui, emojis: &mut Emojis, rect: egui::Rect, compact: &str, text: &str, ink: egui::Color32, age: Option<f64>) {
    let (scale, angle) = match age {
        Some(elapsed) if elapsed < POP => {
            ui.ctx().request_repaint();
            let elapsed = elapsed as f32;
            // easeOutBack over 0.45 s: from 0 to 1 passing through ~1.1.
            let (c1, x) = (1.701_58_f32, (elapsed / 0.45).min(1.0) - 1.0);
            let grow = 1.0 + (c1 + 1.0) * x.powi(3) + c1 * x.powi(2);
            let damp = 1.0 - elapsed / POP as f32;
            (grow.max(0.1), 0.2 * (elapsed * std::f32::consts::TAU * 2.5).sin() * damp)
        }
        _ => (1.0, 0.0),
    };
    if emojis.paint(ui, compact, rect.center(), font::EMOJI * scale, angle, ink) {
        return;
    }
    // Size rounded to 2 px: few distinct sizes to rasterise in the glyph atlas.
    let size = (font::EMOJI * scale / 2.0).round().max(1.0) * 2.0;
    let galley = ui.painter().layout_no_wrap(text.to_owned(), widget::regular(size), ink);
    // Rotation around the centre: TextShape rotates around its top-left corner.
    let position = rect.center() - egui::emath::Rot2::from_angle(angle) * (galley.size() / 2.0);
    ui.painter().add(egui::epaint::TextShape::new(position, galley, ink).with_angle(angle));
}

const BADGE_R: f32 = 11.0;
/// Size of a colour reaction emoji (slightly under the pill's diameter).
const BADGE_EMOJI: f32 = 18.0;

/// Reaction badges straddling the bubble's top corner, like Messages: on the right for a received
/// message, on the left for a sent one; colour emoji without a pill, or as text on a pill
/// (mine in accent, the correspondent's in surface).
fn badges_on(ui: &egui::Ui, palette: &Palette, emojis: &mut Emojis, bubble: egui::Rect, outgoing: bool, badges: &[Badge]) {
    let painter = ui.painter();
    let surface = palette.background.lerp_to_gamma(palette.foreground, 0.18);
    for (index, badge) in badges.iter().enumerate() {
        // Several badges overlap slightly towards the inside of the bubble.
        let dx = 4.0 + index as f32 * (BADGE_R * 2.0 - 4.0);
        let center = egui::pos2(if outgoing { bubble.left() + dx } else { bubble.right() - dx }, bubble.top() - 2.0);
        let (fill, ink) = if badge.mine { (palette.accent, palette.on_accent) } else { (surface, palette.foreground) };
        let alpha = if badge.pending { 0.5 } else { 1.0 };
        // Colour emoji placed as is; as text (without the font), on a pill to stay legible.
        if !emojis.paint(ui, badge.emoji, center, BADGE_EMOJI, 0.0, ink.gamma_multiply(alpha)) {
            painter.circle(center, BADGE_R, fill.gamma_multiply(alpha), egui::Stroke::new(2.0, palette.background));
            painter.text(center, egui::Align2::CENTER_CENTER, badge.emoji, egui::FontId::proportional(font::BODY), ink.gamma_multiply(alpha));
        }
    }
}

/// Indeterminate send bar (3 high, accent): a segment that scrolls as long as the transfer lasts.
fn progress(ui: &mut egui::Ui, palette: &Palette, width: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 3.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 1.5, palette.accent.gamma_multiply(0.2));
    let phase = (ui.input(|input| input.time) * 0.8).fract() as f32;
    let seg = rect.width() * 0.35;
    let x0 = rect.left() + (rect.width() + seg) * phase - seg;
    let bar = egui::Rect::from_x_y_ranges(x0.max(rect.left())..=(x0 + seg).min(rect.right()), rect.y_range());
    painter.rect_filled(bar, 1.5, palette.accent);
}

/// Thread header, then rule: the name with the number on the right (or the number alone) and the Call button;
/// `true` if that button is clicked.
fn header(ui: &mut egui::Ui, palette: &Palette, name: &str, number: &str) -> bool {
    let (title, subtitle) = if name.is_empty() { (number, "") } else { (name, number) };
    let rect = widget::header(ui, palette, Icon::Chat, title);
    let dial = widget::header_button(ui, palette, rect, Icon::Phone).on_hover_text(translate!("Call"));
    ui.painter().text(dial.rect.left_center() - egui::vec2(12.0, 0.0), Align2::RIGHT_CENTER, subtitle, widget::regular(font::SMALL), palette.muted());
    widget::rule(ui, palette);
    ui.add_space(12.0);
    dial.clicked()
}

/// Conversation preview: call, attachment or reaction as a translated label, otherwise the first line of the text.
pub fn preview(message: &Message) -> Cow<'_, str> {
    if let Some((kind, seconds)) = message.call {
        return Cow::Owned(call_label(kind, seconds));
    }
    if let Some(attachment) = attachment::shown(&message.text) {
        return Cow::Owned(attachment);
    }
    match tapback::parse(&message.text) {
        Some((emoji, quote, cut)) => Cow::Owned(translate!("{0} “{1}”", tapback::label(emoji), if cut { format!("{quote}…") } else { quote.to_owned() })),
        None => Cow::Borrowed(message.text.lines().next().unwrap_or("")),
    }
}

/// "Incoming call · 2 min 13", "Missed call".
fn call_label(kind: CallKind, seconds: u64) -> String {
    let what = match kind {
        CallKind::In => translate!("Received call"),
        CallKind::Out => translate!("Placed call"),
        CallKind::Missed => return translate!("Missed call").to_owned(),
    };
    match (seconds / 60, seconds % 60) {
        (0, rest) => translate!("{0} · {1} s", what, rest),
        (minutes, rest) => translate!("{0} · {1} min {2}", what, minutes, format!("{rest:02}")),
    }
}

/// `20261015T103000` → `15/10 10:30`; other formats returned as is.
pub fn short_stamp(timestamp: &str) -> String {
    let part = |range: std::ops::Range<usize>| timestamp.get(range);
    match (timestamp.as_bytes().get(8), part(6..8), part(4..6), part(9..11), part(11..13)) {
        // Day {0}, month {1}, hour {2}, minutes {3}: order depends on the language.
        (Some(b'T'), Some(day), Some(month), Some(hour), Some(minutes)) if timestamp.is_ascii() => translate!("{1}/{0} {2}:{3}", day, month, hour, minutes),
        _ => timestamp.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_in_a_bubble_opens() {
        use egui::OutputCommand;
        use egui_kittest::kittest::Queryable;
        let message = Message { text: "see https://example.com/a now".into(), timestamp: "20261015T100000".into(), delivery: Delivery::Done, ..Message::default() };
        let mut emojis = Emojis::default();
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            bubble(ui, &Palette::default(), &mut emojis, None, &message, &[], 300.0, &mut Vec::new());
        });
        harness.get_by_label("https://example.com/a").click();
        harness.step();
        let opened = harness.output().platform_output.commands.iter().any(|command| matches!(command, OutputCommand::OpenUrl(open_url) if open_url.url == "https://example.com/a"));
        assert!(opened);
    }

    #[test]
    fn preview_card_opens_its_link() {
        use egui::OutputCommand;
        use egui_kittest::kittest::Queryable;
        let shown_card = Card { title: "Example title".into(), description: "Some text".into(), domain: "example.com".into(), image: None };
        // Fonts set at the first frame are bound from the next one only (`bold` family of the card).
        let mut fonts = false;
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            if !std::mem::replace(&mut fonts, true) {
                ui.ctx().set_fonts(crate::view::theme::fonts());
                ui.ctx().request_repaint();
                return;
            }
            card(ui, &Palette::default(), "https://example.com/a", &shown_card);
        });
        harness.get_by_role_and_label(egui::accesskit::Role::Link, "Example title").click();
        harness.step();
        let opened = harness.output().platform_output.commands.iter().any(|conversation| matches!(conversation, OutputCommand::OpenUrl(open_url) if open_url.url == "https://example.com/a"));
        assert!(opened);
    }

    #[test]
    fn older_messages_button_only_when_offered() {
        use egui_kittest::kittest::Queryable;
        let conversation = Conversation { key: "600000001".into(), number: "+33600000001".into(), name: "Alice".into(), messages: vec![], unread: 0 };
        let mut requested = vec![];
        let mut emojis = Emojis::default();
        for older in [false, true] {
            let mut fonts = false;
            let mut harness = egui_kittest::Harness::new_ui(|ui| {
                if !std::mem::replace(&mut fonts, true) {
                    ui.ctx().set_fonts(crate::view::theme::fonts());
                    ui.ctx().request_repaint();
                    return;
                }
                let view = DisplayOptions { revision: Revision::default(), calls_only: false, older, focus: None };
                requested.extend(show_conversation(ui, &Palette::default(), &mut emojis, None, &conversation, &view));
            });
            if older {
                harness.get_by_label(translate!("Older messages")).click();
                harness.run();
            } else {
                assert!(harness.query_by_label(translate!("Older messages")).is_none());
            }
        }
        assert!(matches!(requested.as_slice(), [ThreadAction::Older]));
    }

    #[test]
    // Expected values built with `translate!`: tests pass whatever the locale.
    fn stamps() {
        assert_eq!(short_stamp("20261015T103000"), translate!("{1}/{0} {2}:{3}", "15", "10", "10", "30"));
        assert_eq!(short_stamp("hier"), "hier");
    }

    #[test]
    fn call_labels() {
        assert_eq!(call_label(CallKind::In, 133), translate!("{0} · {1} min {2}", translate!("Received call"), 2, "13"));
        assert_eq!(call_label(CallKind::Out, 9), translate!("{0} · {1} s", translate!("Placed call"), 9));
        assert_eq!(call_label(CallKind::Missed, 0), translate!("Missed call"));
    }
}
