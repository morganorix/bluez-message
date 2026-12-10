//! Message input, like the wifi password: field 34 high, `foreground` 10 %, text 12 to 10 from the edge;
//! emoji picker; button 120 × 34. Only edits the draft: sending goes back to the window.

use crate::translate;
use crate::view::theme::icons::Icon;
use crate::view::theme::{Palette, size};
use crate::view::widget;
use crate::view::widget::emoji::Emojis;
use eframe::egui::{self, Key};

const EMOJIS: [&str; 40] = [
    "😀", "😂", "😊", "😍", "😘", "😉", "😎", "🤔", "😅", "😢", "😭", "😡", "😴", "🙄", "😮", "🥳", "🤗", "🙏", "👍", "👎",
    "👌", "👏", "💪", "🤝", "👋", "❤\u{FE0F}", "💔", "🔥", "✨", "🎉", "🎂", "☀\u{FE0F}", "🌙", "⭐", "✅", "❌", "⚠\u{FE0F}", "📞", "📍", "🚗",
];

/// Input request to the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerAction {
    /// Send the draft (Enter or button).
    Send,
    /// Escape: back to the search and the list.
    Leave,
}

#[derive(Default)]
pub struct Composer {
    pub draft: String,
    /// Cursor to place in the input at the next frame.
    pub focus: bool,
}

impl Composer {
    pub fn show(&mut self, ui: &mut egui::Ui, palette: &Palette, emojis: &mut Emojis) -> Option<ComposerAction> {
        ui.spacing_mut().interact_size.y = size::FIELD_H;
        ui.horizontal(|ui| {
            let mut action = None;
            let w_field = ui.available_width() - size::BUTTON_W - 40.0 - 2.0 * ui.spacing().item_spacing.x;
            let response = emojis.field(ui, &mut self.draft, translate!("Message, then Enter  (Esc: list)"), w_field.max(100.0));
            if std::mem::take(&mut self.focus) {
                response.request_focus();
            }
            if response.has_focus() && ui.input(|input| input.key_pressed(Key::Escape)) {
                action = Some(ComposerAction::Leave);
            }
            let pick = widget::icon_button(ui, palette, Icon::Emoji).on_hover_text(translate!("Emoji"));
            egui::Popup::from_toggle_button_response(&pick).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                egui::Grid::new("emojis").spacing(egui::vec2(2.0, 2.0)).show(ui, |ui| {
                    for (i, emoji) in EMOJIS.iter().enumerate() {
                        if ui.add(emojis.button(ui.ctx(), emoji, 22.0, palette.foreground).frame(false).min_size(egui::vec2(30.0, 30.0))).clicked() {
                            self.draft.push_str(emoji);
                            self.focus = true;
                        }
                        if i % 10 == 9 {
                            ui.end_row();
                        }
                    }
                });
            });
            let enter = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if widget::button(ui, palette, translate!("SEND"), widget::Tone::Accent).clicked() || enter {
                action = Some(ComposerAction::Send);
                response.request_focus();
            }
            action
        })
        .inner
    }
}
