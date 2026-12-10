//! Bar colours (matugen template `colors.plm`), fonts and measurements of ui/*.plm.

pub mod icons;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32, CornerRadius, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals, vec2};

/// Family of titles and badges (`weight: 700` of the bar).
pub const BOLD: &str = "bold";
/// Common rounding of cards, buttons and fields (`menuCorner` of control-bar.plm).
pub const CORNER: u8 = 4;

/// Font sizes of ui/*.plm.
pub mod font {
    /// Message made of emojis only, displayed without a bubble.
    pub const EMOJI: f32 = 44.0;
    /// Header, card and button icons.
    pub const ICON: f32 = 16.0;
    /// Titles (bold); row icons.
    pub const TITLE: f32 = 15.0;
    /// Row and card labels.
    pub const LABEL: f32 = 13.0;
    /// Body text, fields, banners.
    pub const BODY: f32 = 12.0;
    /// Sub-lines, hints, buttons.
    pub const SMALL: f32 = 11.0;
    /// Badges and timestamps.
    pub const TINY: f32 = 10.0;
}

/// Common measurements of ui/*.plm.
pub mod size {
    /// `MenuHeader` / `ViewHeader`.
    pub const HEADER_H: f32 = 44.0;
    /// `NearCard`: row with sub-line, call card.
    pub const CARD_H: f32 = 48.0;
    /// `Row` without sub-line.
    pub const ROW_H: f32 = 36.0;
    /// Information and error banners.
    pub const BANNER_H: f32 = 32.0;
    /// Input field (wifi password) and neighbouring button.
    pub const FIELD_H: f32 = 34.0;
    /// Card button.
    pub const BUTTON_W: f32 = 120.0;
    pub const BUTTON_H: f32 = 26.0;
    /// Content inset at the edge of a card or panel.
    pub const EDGE: f32 = 14.0;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub accent: Color32,
    pub on_accent: Color32,
    pub accent2: Color32,
    pub foreground: Color32,
    pub background: Color32,
    pub danger: Color32,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            accent: Color32::from_rgb(0xb0, 0xd1, 0x8b),
            on_accent: Color32::from_rgb(0x1e, 0x37, 0x02),
            accent2: Color32::from_rgb(0xbf, 0xcb, 0xad),
            foreground: Color32::from_rgb(0xe2, 0xe3, 0xd8),
            background: Color32::from_rgb(0x12, 0x14, 0x0e),
            danger: Color32::from_rgb(0xff, 0xb4, 0xab),
        }
    }
}

fn hex(text: &str) -> Option<Color32> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some(Color32::from_rgb(red, green, blue))
}

impl Palette {
    /// `let name = #rrggbb` lines; unknown names or invalid values keep the default.
    #[must_use]
    pub fn parse(source: &str) -> Self {
        let mut palette = Self::default();
        for line in source.lines() {
            let Some(rest) = line.trim().strip_prefix("let ") else { continue };
            let Some((name, value)) = rest.split_once('=') else { continue };
            let Some(color) = hex(value.trim()) else { continue };
            match name.trim() {
                "accent" => palette.accent = color,
                "on_accent" => palette.on_accent = color,
                "accent2" => palette.accent2 = color,
                "fg" => palette.foreground = color,
                "bg" => palette.background = color,
                "danger" => palette.danger = color,
                _ => {}
            }
        }
        palette
    }

    #[must_use]
    pub fn load(path: &Path) -> Self {
        use std::io::Read;
        /// A palette is a few hundred bytes: anything larger is not one.
        const MAXIMUM: u64 = 64 * 1024;
        let mut text = String::new();
        match std::fs::File::open(path).and_then(|file| file.take(MAXIMUM + 1).read_to_string(&mut text)) {
            Ok(count) if count as u64 <= MAXIMUM => Self::parse(&text),
            _ => Self::default(),
        }
    }

    /// `foreground` laid over `background` at `amount` (opaque).
    #[must_use]
    pub fn surface(&self, amount: f32) -> Color32 {
        self.background.lerp_to_gamma(self.foreground, amount)
    }

    /// `foreground` at opacity `alpha`: secondary texts, card backgrounds.
    #[must_use]
    pub fn dim(&self, alpha: f32) -> Color32 {
        self.foreground.gamma_multiply(alpha)
    }

    /// Secondary text: `foreground` at 40 % (sub-lines, hints).
    #[must_use]
    pub fn muted(&self) -> Color32 {
        self.dim(0.4)
    }

    /// Border of the bar's menus: `mix(background, accent, 0.2)`.
    #[must_use]
    pub fn line(&self) -> Color32 {
        self.background.lerp_to_gamma(self.accent, 0.2)
    }

    #[must_use]
    pub fn visuals(&self) -> Visuals {
        let mut visuals = Visuals::dark();
        visuals.override_text_color = Some(self.foreground);
        visuals.panel_fill = self.background;
        visuals.window_fill = self.background;
        // Input fields: `foreground` at 10 % like the wifi password.
        visuals.extreme_bg_color = self.surface(0.10);
        visuals.faint_bg_color = self.surface(0.03);
        visuals.weak_text_color = Some(self.dim(0.4));
        visuals.hyperlink_color = self.accent;
        visuals.error_fg_color = self.danger;
        visuals.warn_fg_color = self.accent2;
        visuals.selection.bg_fill = self.accent.gamma_multiply(0.35);
        visuals.selection.stroke = Stroke::new(1.0, self.accent);
        visuals.window_corner_radius = CornerRadius::same(CORNER);
        visuals.menu_corner_radius = CornerRadius::same(CORNER);
        visuals.window_stroke = Stroke::new(1.0, self.line());
        let widgets = &mut visuals.widgets;
        // Section rules: `foreground` at 10 %.
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.surface(0.10));
        for (style, amount) in [(&mut widgets.noninteractive, 0.0), (&mut widgets.inactive, 0.10), (&mut widgets.hovered, 0.18), (&mut widgets.active, 0.25), (&mut widgets.open, 0.12)] {
            if amount > 0.0 {
                style.bg_fill = self.surface(amount);
                style.weak_bg_fill = self.surface(amount);
            }
            style.corner_radius = CornerRadius::same(CORNER);
        }
        widgets.inactive.bg_stroke = Stroke::NONE;
        widgets.hovered.bg_stroke = Stroke::new(1.0, self.line());
        widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        visuals
    }
}

/// egui's embedded fonts only: no system font is read. Icons and emojis are SVG images.
/// The `BOLD` family aliases the proportional one until a bold font is embedded.
#[must_use]
pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let bold = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.insert(FontFamily::Name(BOLD.into()), bold);
    fonts
}

/// Bar sizes: 15 title, 13 label, 12 text, 11 button and sub-line.
fn style(style: &mut egui::Style) {
    style.text_styles = [
        (TextStyle::Heading, FontId::new(font::TITLE, FontFamily::Name(BOLD.into()))),
        (TextStyle::Body, FontId::proportional(font::BODY)),
        (TextStyle::Monospace, FontId::monospace(font::BODY)),
        (TextStyle::Button, FontId::proportional(font::SMALL)),
        (TextStyle::Small, FontId::proportional(font::TINY)),
    ]
    .into();
    style.spacing.item_spacing = vec2(8.0, 4.0);
    style.spacing.button_padding = vec2(12.0, 5.0);
    style.spacing.interact_size.y = size::BUTTON_H;
    style.spacing.scroll.bar_width = 6.0;
    // Immediate tooltips, even with the pointer moving.
    style.interaction.tooltip_delay = 0.0;
    style.interaction.show_tooltips_only_when_still = false;
    style.spacing.scroll.floating = true;
}

/// Live colour palette, matugen-friendly: `~/.config/bluez-message/colors.plm`.
#[must_use]
pub fn colors_path() -> Option<PathBuf> {
    crate::core::paths::config_directory().map(|directory| directory.join("bluez-message/colors.plm"))
}

/// Watches `colors.plm`: when matugen regenerates it (new wallpaper, new scheme), the colours
/// are reread and applied without restarting the window.
pub struct Watch {
    path: Option<PathBuf>,
    stamp: Option<SystemTime>,
    next: Instant,
}

/// Wakes the window that often even when idle: a new scheme can wait a few seconds.
const WATCH_EVERY: Duration = Duration::from_secs(5);

impl Default for Watch {
    fn default() -> Self {
        Self::new()
    }
}

impl Watch {
    pub fn new() -> Self {
        let path = colors_path();
        let stamp = path.as_deref().and_then(modified);
        Self { path, stamp, next: Instant::now() + WATCH_EVERY }
    }

    /// Palette reloaded and applied to `ctx` if the file changed; to be called every frame.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Palette> {
        ctx.request_repaint_after(WATCH_EVERY);
        if Instant::now() < self.next {
            return None;
        }
        self.next = Instant::now() + WATCH_EVERY;
        let path = self.path.as_deref()?;
        let stamp = modified(path);
        if stamp.is_none() || stamp == self.stamp {
            return None;
        }
        self.stamp = stamp;
        let palette = Palette::load(path);
        ctx.set_visuals_of(egui::Theme::Dark, palette.visuals());
        ctx.request_repaint();
        Some(palette)
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|metadata| metadata.modified()).ok()
}

pub fn apply(ctx: &egui::Context, palette: &Palette) {
    // SVG loader of `icons` and `emoji`.
    egui_extras::install_image_loaders(ctx);
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, palette.visuals());
    ctx.all_styles_mut(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plm() {
        let palette = Palette::parse("library Colors {\n    let accent    = #102030\n    let bg = #zzzzzz\n    let other = #ffffff\n    let fg = #+12345\n}");
        assert_eq!(palette.accent, Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(palette.background, Palette::default().background);
        assert_eq!(palette.foreground, Palette::default().foreground);
    }

    #[test]
    fn missing_file_gives_default() {
        assert_eq!(Palette::load(Path::new("/nonexistent/colors.plm")), Palette::default());
    }
}
