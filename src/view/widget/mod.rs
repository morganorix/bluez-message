//! Widgets shared by the windows: generic components, modelled value for value on the bar's menu
//! (ui/menu.plm, ui/menuview.plm, ui/common.plm, ui/wifi.plm, ui/energy.plm), colour emojis, and
//! links in a message with their preview card.

pub mod emoji;
pub mod link;
pub mod preview;

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    Align, Align2, Button, Color32, CursorIcon, FontFamily, FontId, Galley, Image, Label, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Sides,
    TextEdit, TextFormat, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType, vec2,
};

use crate::view::theme::icons::Icon;
use crate::view::theme::{BOLD, CORNER, Palette, font, size};
use crate::view::widget::emoji::Emojis;

/// Gap between the rows of a list (`gap: 2` of `rows`).
pub const ROW_GAP: f32 = 2.0;
/// Gap between the rows of a view (`viewGap`).
pub const GAP: f32 = 4.0;
/// Side margin of the content in the panel (list at 688 in a menu at 668).
pub const PAD: i8 = 20;
/// Top margin of the content (list at 60 under a panel at 48).
pub const TOP: i8 = 12;
/// Centre of the row and header icons.
const ICON_X: f32 = 22.0;
/// X position of the labels, after the icon.
const TEXT_X: f32 = 44.0;

#[must_use]
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

#[must_use]
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

/// Text of size `size`, colour `color`.
pub fn text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).size(size).color(color)
}

/// `icon` of side `size` centred on `center`, tinted `color`.
pub fn paint_icon(ui: &Ui, icon: Icon, center: Pos2, size: f32, color: Color32) {
    icon.image().tint(color).paint_at(ui, Rect::from_center_size(center, Vec2::splat(size)));
}

/// `icon` of side `size` tinted `color`, placed in the layout.
pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    ui.add(icon.image().tint(color).fit_to_exact_size(Vec2::splat(size)))
}

/// Icon of a button or menu entry with text: 14, tinted `color`.
pub fn small_icon(icon: Icon, color: Color32) -> Image<'static> {
    icon.image().tint(color).fit_to_exact_size(Vec2::splat(14.0))
}

/// Menu entry: icon then `label`, both in the text colour.
pub fn menu_item(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    ui.add(Button::image_and_text(small_icon(icon, ui.visuals().text_color()), label))
}

/// A line truncated with "…" at `maximum_width`.
fn line(ui: &Ui, text: &str, font: FontId, color: Color32, maximum_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping::truncate_at_width(maximum_width.max(0.0));
    ui.painter().layout_job(job)
}

/// Places `galley` anchored left (or right) and vertically centred on `position`.
fn put(ui: &Ui, galley: Arc<Galley>, position: Pos2, right: bool, color: Color32) -> f32 {
    let width = galley.size().x;
    let x = if right { position.x - width } else { position.x };
    ui.painter().galley(Pos2::new(x, position.y - galley.size().y / 2.0), galley, color);
    width
}

/// Rule: `foreground` at 10 %, 1 px, full width.
pub fn rule(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0, palette.dim(0.10));
}

/// `MenuHeader` / `ViewHeader` (44 high): icon 16 at 22 (50 %), title 15 bold at 44.
pub fn header(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str) -> Rect {
    header_with(ui, palette, icon, title, 200.0)
}

/// [`header`] whose title leaves `reserve` on the right (indicators, buttons).
pub fn header_with(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str, reserve: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), size::HEADER_H), Sense::hover());
    let y = rect.center().y;
    paint_icon(ui, icon, Pos2::new(rect.left() + ICON_X, y), font::ICON, palette.dim(0.5));
    let galley = line(ui, title, bold_font(font::TITLE), palette.foreground, rect.width() - TEXT_X - reserve);
    put(ui, galley, Pos2::new(rect.left() + TEXT_X, y), false, palette.foreground);
    rect
}

/// Square button (`icon_button`) to the right of a header drawn by `header`, 14 from the edge.
pub fn header_button(ui: &mut Ui, palette: &Palette, header: Rect, icon: Icon) -> Response {
    let zone = Rect::from_center_size(header.right_center() - vec2(size::EDGE + 20.0, 0.0), vec2(40.0, 32.0));
    ui.scope_builder(UiBuilder::new().max_rect(zone), |ui| icon_button(ui, palette, icon)).inner
}

/// `NearHeader` (38 high): label 13 at 50 % centred at 22, action 30 × 28 on the right (icon 16, 60 → 100 %),
/// rule at 36.
pub fn section_action(ui: &mut Ui, palette: &Palette, label: &str, icon: Icon) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let galley = line(ui, label, regular(font::LABEL), palette.dim(0.5), rect.width() - 40.0);
    put(ui, galley, Pos2::new(rect.left(), rect.top() + 22.0), false, palette.dim(0.5));
    let line = Rect::from_min_size(Pos2::new(rect.left(), rect.top() + 36.0), vec2(rect.width(), 1.0));
    ui.painter().rect_filled(line, 0, palette.dim(0.10));
    let zone = Rect::from_min_size(Pos2::new(rect.right() - 34.0, rect.top() + 8.0), vec2(30.0, 28.0));
    let response = ui.interact(zone, ui.id().with(label), Sense::click());
    let alpha = if response.hovered() { 1.0 } else { 0.6 };
    paint_icon(ui, icon, zone.center(), font::ICON, palette.dim(alpha));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// `Hint` (16 high): text 12 at 40 %.
pub fn hint(ui: &mut Ui, palette: &Palette, label: &str) {
    ui.label(text(label, font::BODY, palette.muted()));
}

/// A list row.
pub struct Row<'a> {
    /// Without icon: empty space (unticked choice).
    pub icon: Option<Icon>,
    pub label: &'a str,
    /// Sub-line 11 at 40 % (row of 48, like `NearCard`); without it, row of 36 (`Row`).
    pub subtitle: Option<&'a str>,
    /// On the right, 11 at 40 %.
    pub hint: &'a str,
    /// Counter in a badge, on the sub-line.
    pub badge: usize,
    pub selected: bool,
    pub strong: bool,
}

/// `Row` of ui/menu.plm: accent background 15 % if chosen or hovered, icon 15 at 22 (60 → 100 %, turns accent),
/// label 13 at 44 (70 → 100 %), hint 11 at 40 % on the right (w − 14).
pub fn row(ui: &mut Ui, palette: &Palette, row: &Row) -> Response {
    row_with(ui, palette, row, None)
}

/// [`row`] whose sub-line shows its emojis in colour.
pub fn row_with(ui: &mut Ui, palette: &Palette, row: &Row, emojis: Option<&mut Emojis>) -> Response {
    paint_row(ui, palette, row, emojis, None)
}

/// [`row_with`] whose sub-line shows `mark` (byte range of the sub-line, a search match) in bold.
pub fn hit_row(ui: &mut Ui, palette: &Palette, row: &Row, mark: Option<Range<usize>>, emojis: &mut Emojis) -> Response {
    paint_row(ui, palette, row, Some(emojis), mark)
}

fn paint_row(ui: &mut Ui, palette: &Palette, row: &Row, emojis: Option<&mut Emojis>, mark: Option<Range<usize>>) -> Response {
    let height = if row.subtitle.is_some() { size::CARD_H } else { size::ROW_H };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), row.selected, row.label));
    if ui.is_rect_visible(rect) {
        let on = if row.selected || response.hovered() { 1.0 } else { 0.0 };
        if on > 0.0 {
            ui.painter().rect_filled(rect, CORNER, palette.accent.gamma_multiply(0.15));
        }
        let (x, width) = (rect.left(), rect.width());
        let ink = palette.foreground.lerp_to_gamma(palette.accent, on);
        let icon_c = ink.gamma_multiply(0.6 + 0.4 * on);
        if let Some(icon) = row.icon {
            paint_icon(ui, icon, Pos2::new(x + ICON_X, rect.center().y), font::TITLE, icon_c);
        }
        let (y1, y2) = if row.subtitle.is_some() { (rect.top() + 16.0, rect.top() + 33.0) } else { (rect.center().y, 0.0) };
        let hint_w = put(ui, line(ui, row.hint, regular(font::SMALL), palette.muted(), 120.0), Pos2::new(x + width - size::EDGE, y1), true, palette.muted());
        let lc = palette.foreground.gamma_multiply(0.7 + 0.3 * on);
        let lf = if row.strong { bold_font(font::LABEL) } else { regular(font::LABEL) };
        put(ui, line(ui, row.label, lf, lc, width - TEXT_X - size::EDGE - hint_w - 12.0), Pos2::new(x + TEXT_X, y1), false, lc);
        if let Some(subtitle) = row.subtitle {
            let badge_w = if row.badge > 0 { badge_at(ui, palette, &row.badge.to_string(), Pos2::new(x + width - size::EDGE, y2)) + 8.0 } else { 0.0 };
            let sc = palette.dim(if row.strong { 0.6 } else { 0.4 });
            let (position, maximum_width) = (Pos2::new(x + TEXT_X, y2), width - TEXT_X - size::EDGE - badge_w);
            let mark = mark.filter(|range| subtitle.get(range.clone()).is_some());
            let bold = bold_font(font::SMALL);
            // Without emojis (or without `Emojis`), plain text layout.
            if emojis.is_some_and(|painter| painter.paint_marked(ui, subtitle, position, (&regular(font::SMALL), sc), maximum_width, mark.clone().map(|range| (range, &bold, palette.foreground)).as_ref())) {
            } else if let Some((before, marked, after)) = mark.and_then(|range| Some((subtitle.get(..range.start)?, subtitle.get(range.clone())?, subtitle.get(range.end..)?))) {
                let mut job = LayoutJob::default();
                job.append(before, 0.0, TextFormat::simple(regular(font::SMALL), sc));
                job.append(marked, 0.0, TextFormat::simple(bold_font(font::SMALL), palette.foreground));
                job.append(after, 0.0, TextFormat::simple(regular(font::SMALL), sc));
                job.wrap = TextWrapping::truncate_at_width(maximum_width.max(0.0));
                put(ui, ui.painter().layout_job(job), position, false, sc);
            } else {
                put(ui, line(ui, subtitle, regular(font::SMALL), sc, maximum_width), position, false, sc);
            }
        }
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Badge (`KnownCard` badge): 18 high, radius 4, accent 15 %, text 10 bold; anchored right on `position`.
fn badge_at(ui: &Ui, palette: &Palette, label: &str, position: Pos2) -> f32 {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), bold_font(font::TINY), palette.accent);
    let width = galley.size().x + 12.0;
    let rect = Rect::from_min_size(Pos2::new(position.x - width, position.y - 9.0), vec2(width, 18.0));
    ui.painter().rect_filled(rect, CORNER, palette.accent.gamma_multiply(0.15));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, palette.accent);
    width
}

/// Input field like the wifi password: text 12 at 10 from the edge (height: `interact_size.y`).
pub fn field<'t>(text: &'t mut String, hint: &str) -> TextEdit<'t> {
    TextEdit::singleline(text).hint_text(hint).font(regular(font::BODY)).margin(Margin::symmetric(10, 10))
}

/// Content right-aligned in `rect`, vertically centred.
pub fn right_of<R>(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), add).inner
}

/// Call card (`NearCard` of the chosen device): 48 high, accent 7 %, icon 16 centred at 18 in `tint`,
/// title 13 `foreground` at 34, sub-line 11 in `subtitle_color`. Returns the card so buttons can be placed on it.
pub fn call_card(ui: &mut Ui, palette: &Palette, icon: Icon, tint: Color32, title: &str, subtitle: &str, subtitle_color: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), size::CARD_H), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CORNER, palette.accent.gamma_multiply(0.07));
    let at = |x: f32, y: f32| rect.left_top() + vec2(x, y);
    paint_icon(ui, icon, at(18.0, size::CARD_H / 2.0), font::ICON, tint);
    painter.text(at(34.0, 16.0), Align2::LEFT_CENTER, title, regular(font::LABEL), palette.foreground);
    painter.text(at(34.0, 33.0), Align2::LEFT_CENTER, subtitle, regular(font::SMALL), subtitle_color);
    rect
}

/// Information or error banner (like `wifi_error`): 32 high, icon and text 12 in `color` truncated,
/// cross on the right. `true`: closed.
pub fn banner(ui: &mut Ui, palette: &Palette, icon: Icon, message: &str, color: Color32) -> bool {
    let mut close = false;
    Sides::new().shrink_left().height(size::BANNER_H).show(
        ui,
        |ui| {
            ui.add_space(size::EDGE);
            self::icon(ui, icon, font::ICON, color);
            ui.add(Label::new(text(message, font::BODY, color)).truncate())
        },
        |ui| close = icon_button(ui, palette, Icon::Close).on_hover_text(crate::translate!("Dismiss")).clicked(),
    );
    close
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Notification buttons: `foreground` 10 % (+15 %), text `foreground`. Only the popup uses them.
    Neutral,
    /// Connected `KnownCard`: accent 10 % (+15 %), accent text.
    Accent,
    /// FORGET / CANCEL: danger 30 % (+20 %), text `foreground`.
    Danger,
}

/// Card button: 120 × `interact_size.y` (26; 34 next to a field), radius 4, label 11.
pub fn button(ui: &mut Ui, palette: &Palette, label: &str, tone: Tone) -> Response {
    let (tint, ink, base, hover) = match tone {
        Tone::Neutral => (palette.foreground, palette.foreground, 0.10, 0.15),
        Tone::Accent => (palette.accent, palette.accent, 0.10, 0.15),
        Tone::Danger => (palette.danger, palette.foreground, 0.30, 0.20),
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), regular(font::SMALL), ink);
    let dim = vec2((galley.size().x + 24.0).max(size::BUTTON_W), ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(dim, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        let alpha = base + if response.hovered() { hover } else { 0.0 };
        ui.painter().rect_filled(rect, CORNER, tint.gamma_multiply(alpha));
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Square `PowerBar` button: 40 × 32, `foreground` 6 % (+12 % on hover), icon 16 at 55 → 100 %.
pub fn icon_button(ui: &mut Ui, palette: &Palette, icon: Icon) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(40.0, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = if response.hovered() { 1.0 } else { 0.0 };
        ui.painter().rect_filled(rect, CORNER, palette.dim(0.06 + 0.12 * hover));
        paint_icon(ui, icon, rect.center(), font::ICON, palette.dim(0.55 + 0.45 * hover));
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// `HeadSwitch` of ui/menuview.plm, painted on the right of a row (w − 14): 50 × 30, background `mix(mix(bg, fg, 0.2),
/// accent, pw)`, 9 `fg` knob (40 → 100 %) sliding from 15 to 35; `pw` animated. The row carries the click.
/// Animation tied to the row's id, not its position: stable while scrolling.
pub fn switch(ui: &mut Ui, palette: &Palette, row: &Response, on: bool) {
    let pw = ui.ctx().animate_bool(row.id.with("switch"), on);
    let row = row.rect;
    let rect = Rect::from_min_size(Pos2::new(row.right() - size::EDGE - 50.0, row.center().y - 15.0), vec2(50.0, 30.0));
    let off = palette.background.lerp_to_gamma(palette.foreground, 0.2);
    ui.painter().rect_filled(rect, CORNER, off.lerp_to_gamma(palette.accent, pw));
    let center = Pos2::new(rect.left() + 15.0 + 20.0 * pw, rect.center().y);
    ui.painter().circle_filled(center, 9.0, palette.foreground.gamma_multiply(0.4 + 0.6 * pw));
}

/// Segmented choice on its own row (34 high), aligned to the left edge of the row icons: 26 pills
/// (radius `CORNER`), `on` solid accent, the others `foreground` 10 % (accent 25 % on hover), text 11. Returns
/// the clicked option.
pub fn segments(ui: &mut Ui, palette: &Palette, labels: &[&str], on: usize) -> Option<usize> {
    let (line, area) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let (mut x, y) = (line.left() + ICON_X - font::TITLE / 2.0, line.center().y);
    let mut hit = None;
    for (i, label) in labels.iter().enumerate() {
        let selected = i == on;
        let ink = if selected { palette.background } else { palette.foreground.gamma_multiply(0.8) };
        let galley = ui.painter().layout_no_wrap((*label).to_owned(), regular(font::SMALL), ink);
        let rect = Rect::from_min_max(Pos2::new(x, y - 13.0), Pos2::new(x + galley.size().x + 20.0, y + 13.0));
        x = rect.right() + 4.0;
        let response = ui.interact(rect, area.id.with(i), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let fill = match (selected, response.hovered()) {
            (true, _) => palette.accent,
            (false, true) => palette.accent.gamma_multiply(0.25),
            (false, false) => palette.background.lerp_to_gamma(palette.foreground, 0.1),
        };
        ui.painter().rect_filled(rect, CORNER, fill);
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
        if response.clicked() {
            hit = Some(i);
        }
    }
    hit
}

/// Tabs sharing the full width equally (30 high, 4 apart), same colours as [`segments`]. Returns the
/// clicked tab.
pub fn tabs(ui: &mut Ui, palette: &Palette, labels: &[&str], on: usize) -> Option<usize> {
    let (line, area) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let count = labels.len().max(1) as f32;
    let width = (line.width() - 4.0 * (count - 1.0)) / count;
    let mut hit = None;
    for (i, label) in labels.iter().enumerate() {
        let selected = i == on;
        let ink = if selected { palette.background } else { palette.foreground.gamma_multiply(0.8) };
        let left = line.left() + i as f32 * (width + 4.0);
        let rect = Rect::from_min_size(Pos2::new(left, line.top()), vec2(width, line.height()));
        let response = ui.interact(rect, area.id.with(i), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let fill = match (selected, response.hovered()) {
            (true, _) => palette.accent,
            (false, true) => palette.accent.gamma_multiply(0.25),
            (false, false) => palette.background.lerp_to_gamma(palette.foreground, 0.1),
        };
        ui.painter().rect_filled(rect, CORNER, fill);
        let galley = ui.painter().layout_no_wrap((*label).to_owned(), regular(font::SMALL), ink);
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
        if response.clicked() {
            hit = Some(i);
        }
    }
    hit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Off,
    Pending,
    On,
}

/// Level under which the battery is shown in `danger`.
const BATTERY_LOW: u8 = 20;

/// Phone battery: tiered icon followed by the percentage, `danger` under [`BATTERY_LOW`].
pub fn battery(ui: &mut Ui, palette: &Palette, percent: u8) -> Response {
    let color = if percent < BATTERY_LOW { palette.danger } else { palette.muted() };
    let text = ui.painter().layout_no_wrap(format!("{percent}%"), regular(font::BODY), color);
    let (rect, response) = ui.allocate_exact_size(vec2(font::ICON + 4.0 + text.size().x, 30.0), Sense::hover());
    let y = rect.center().y;
    paint_icon(ui, Icon::battery(percent), Pos2::new(rect.left() + font::ICON / 2.0, y), font::ICON, color);
    ui.painter().galley(Pos2::new(rect.left() + font::ICON + 4.0, y - text.size().y / 2.0), text, color);
    response
}

/// `KnownCard` status dot (circle 4.5; halo 8 accent 22 % if linked; off `foreground` 25 %, in progress accent2),
/// icon 16 at 40 % to its left.
pub fn status_dot(ui: &mut Ui, palette: &Palette, icon: Icon, state: Link) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(font::ICON + 8.0 + 16.0, 30.0), Sense::hover());
    let y = rect.center().y;
    paint_icon(ui, icon, Pos2::new(rect.left() + font::ICON / 2.0, y), font::ICON, palette.muted());
    let center = Pos2::new(rect.right() - 8.0, y);
    let dot = match state {
        Link::Off => palette.dim(0.25),
        Link::Pending => palette.accent2,
        Link::On => palette.accent,
    };
    if state == Link::On {
        ui.painter().circle_filled(center, 8.0, palette.accent.gamma_multiply(0.22));
    }
    ui.painter().circle_filled(center, 4.5, dot);
    response
}
