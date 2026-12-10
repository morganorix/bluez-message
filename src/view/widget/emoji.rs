//! Colour emojis. egui only rasterises monochrome glyphs: each emoji (ZWJ sequence, skin tone,
//! flag, keycap) is drawn from its Twemoji SVG embedded in the binary, no system font is read.
//! An emoji Twemoji lacks is displayed as text.

use std::collections::HashMap;
use std::ops::Range;

use eframe::egui::load::{Bytes, SizeHint, SizedTexture, TexturePoll};
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{self, Color32, FontId, Pos2, TextFormat, TextureFilter, TextureOptions};
use twemoji_assets::svg::SvgTwemojiAsset;
use unicode_properties::{EmojiStatus, UnicodeEmoji};
use unicode_segmentation::UnicodeSegmentation;

use crate::view::theme::font;
use crate::view::widget;
use crate::view::widget::link::{self, Span};

/// Character displayed as an emoji by default (`Emoji_Presentation`), skin tones and regional indicators included.
fn presentation(character: char) -> bool {
    use EmojiStatus as Status;
    matches!(
        character.emoji_status(),
        Status::EmojiPresentation | Status::EmojiPresentationAndModifierBase | Status::EmojiPresentationAndEmojiComponent | Status::EmojiPresentationAndModifierAndEmojiComponent
    )
}

/// Grapheme cluster (UAX #29) shown as an emoji (UTS #51): an `Emoji` character by default in emoji
/// presentation, or made one by VS16, a keycap or a skin tone; VS15 asks for text (`☀︎`, `#`, `©` stay text).
fn is_emoji(grapheme: &str) -> bool {
    let mut cs = grapheme.chars();
    let Some(first) = cs.next() else { return false };
    first.is_emoji_char() && !grapheme.contains('\u{FE0E}') && (presentation(first) || cs.any(|character| character == '\u{FE0F}' || character == '\u{20E3}' || presentation(character)))
}

/// `text` contains at least one emoji.
fn any(text: &str) -> bool {
    !text.is_ascii() && text.graphemes(true).any(is_emoji)
}

/// Piece of a text: plain text or a run of stuck-together emojis.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Emoji(&'a str),
}

/// Splits `text` into text and emoji runs, by grapheme cluster.
#[must_use]
pub fn split(text: &str) -> Vec<Piece<'_>> {
    let piece = |emoji, piece| if emoji { Piece::Emoji(piece) } else { Piece::Text(piece) };
    let (mut out, mut start, mut emoji) = (vec![], 0, false);
    for (i, grapheme) in text.grapheme_indices(true) {
        let is_emoji_piece = is_emoji(grapheme);
        if is_emoji_piece != emoji && i > start {
            #[expect(clippy::string_slice, reason = "bounds come from `grapheme_indices`: always character boundaries")]
            out.push(piece(emoji, &text[start..i]));
            start = i;
        }
        emoji = is_emoji_piece;
    }
    if start < text.len() {
        #[expect(clippy::string_slice, reason = "bounds come from `grapheme_indices`: always character boundaries")]
        out.push(piece(emoji, &text[start..]));
    }
    out
}

/// Message made of 1 to 3 emojis (and spaces): displayed large, without a bubble, like Messages.
/// A sequence (skin tone, family, flag) counts as one.
#[must_use]
pub fn only(text: &str) -> bool {
    let mut expected = 0;
    for grapheme in text.graphemes(true) {
        if is_emoji(grapheme) {
            expected += 1;
        } else if !grapheme.chars().all(char::is_whitespace) {
            return false;
        }
    }
    (1..=3).contains(&expected)
}

/// Longer emoji run: displayed as text (bounds the work per run).
const MAXIMUM_RUN: usize = 32;
/// Resolved runs kept; beyond that, the runs not drawn in the current frame are dropped.
const MAXIMUM_RUNS: usize = 1024;
/// Rasterised emojis (64 KB each, kept by egui); beyond that, those not drawn in the current
/// frame are released. Received SMS are arbitrary: memory stays bounded.
const MAXIMUM_IMAGES: usize = 512;
/// Rasterisation height: one texture per emoji, scaled down with mipmaps.
const RASTER_H: u32 = 128;

/// Twemoji SVG of an emoji sequence; VS16 is absent from the keys of single characters (`❤`)
/// but present inside ZWJ sequences (`👨🏻‍❤️‍👨🏻`), so both spellings are tried.
fn asset(emoji: &str) -> Option<&'static SvgTwemojiAsset> {
    SvgTwemojiAsset::from_emoji(emoji).or_else(|| emoji.contains('\u{FE0F}').then(|| SvgTwemojiAsset::from_emoji(&emoji.replace('\u{FE0F}', ""))).flatten())
}

/// Twemoji images of a grapheme: the sequence itself, otherwise each part of a ZWJ sequence
/// that Twemoji does not draw (as a font would); `None` if a part is missing.
fn assets(grapheme: &str, out: &mut Vec<&'static SvgTwemojiAsset>) -> Option<()> {
    if let Some(single) = asset(grapheme) {
        out.push(single);
        return Some(());
    }
    if !grapheme.contains('\u{200D}') {
        return None;
    }
    for part in grapheme.split('\u{200D}').filter(|part| !part.is_empty()) {
        out.push(asset(part)?);
    }
    Some(())
}

/// Bytes URI of `asset`, from its code points (`bytes://twemoji/1f44b-1f3fd.svg`).
fn uri(asset: &SvgTwemojiAsset) -> String {
    let hex: Vec<String> = asset.emoji.chars().map(|character| format!("{:x}", u32::from(character))).collect();
    format!("bytes://twemoji/{}.svg", hex.join("-"))
}

/// URI and SVG of each emoji of a run.
type Svgs = Vec<(String, &'static [u8])>;

/// Twemoji images of emoji runs, rasterised by egui's SVG loader (`theme::apply` installs it).
#[derive(Default)]
pub struct Emojis {
    /// Images of each run (`None`: an emoji has no Twemoji image) and last frame drawn.
    runs: HashMap<String, (Option<Svgs>, u64)>,
    /// URIs rasterised by egui and last frame drawn (see `MAXIMUM_IMAGES`).
    loaded: HashMap<String, u64>,
}

/// Textures of `svgs`; `None` (text) while loading, or if this frame alone exceeds `MAXIMUM_IMAGES`.
fn textures(loaded: &mut HashMap<String, u64>, ctx: &egui::Context, svgs: &Svgs, frame: u64) -> Option<Vec<SizedTexture>> {
    let opts = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
    let mut out = Vec::with_capacity(svgs.len());
    for (uri, svg) in svgs {
        if !loaded.contains_key(uri) {
            if loaded.len() >= MAXIMUM_IMAGES {
                // Rasterised again if they come back on screen.
                loaded.retain(|loaded_uri, used| {
                    *used == frame || {
                        ctx.forget_image(loaded_uri);
                        false
                    }
                });
                if loaded.len() >= MAXIMUM_IMAGES {
                    return None;
                }
            }
            // `forget_image` also drops the bytes: given again (the first call wins).
            ctx.include_bytes(uri.clone(), Bytes::Static(svg));
        }
        match ctx.try_load_texture(uri, opts, SizeHint::Height(RASTER_H)) {
            Ok(TexturePoll::Ready { texture }) => {
                match loaded.get_mut(uri) {
                    Some(used) => *used = frame,
                    None => {
                        loaded.insert(uri.clone(), frame);
                    }
                }
                out.push(texture);
            }
            Ok(TexturePoll::Pending { .. }) => {
                ctx.request_repaint();
                return None;
            }
            Err(error) => {
                tracing::debug!("emoji {uri}: {error}");
                return None;
            }
        }
    }
    Some(out)
}

impl Emojis {
    /// Images of the `run` (one per emoji); `None` (text) if an emoji has no Twemoji image,
    /// for a run that is too long or while an image loads.
    pub fn images(&mut self, ctx: &egui::Context, run: &str) -> Option<Vec<SizedTexture>> {
        if run.chars().nth(MAXIMUM_RUN).is_some() {
            return None;
        }
        let frame = ctx.cumulative_frame_nr();
        if let Some((svgs, used)) = self.runs.get_mut(run) {
            *used = frame;
            return textures(&mut self.loaded, ctx, svgs.as_ref()?, frame);
        }
        let mut found = vec![];
        let svgs = run
            .graphemes(true)
            .try_for_each(|grapheme| assets(grapheme, &mut found))
            .map(|()| found.iter().map(|asset| (uri(asset), asset.data.0.as_bytes())).collect::<Svgs>());
        let out = svgs.as_ref().and_then(|parsed| textures(&mut self.loaded, ctx, parsed, frame));
        if self.runs.len() >= MAXIMUM_RUNS {
            self.runs.retain(|_, (_, used)| *used == frame);
        }
        if self.runs.len() < MAXIMUM_RUNS {
            self.runs.insert(run.to_owned(), (svgs, frame));
        }
        out
    }

    /// Width of the `run` at height `height`; `None` if it is displayed as text.
    pub fn width(&mut self, ctx: &egui::Context, run: &str, height: f32) -> Option<f32> {
        self.images(ctx, run).map(|images| images.iter().map(|texture| width(texture, height)).sum())
    }

    /// `text` at `size` and `ink`, colour emojis and clickable web links; wraps like a label.
    pub fn label(&mut self, ui: &mut egui::Ui, text: &str, size: f32, ink: Color32) -> egui::Response {
        if !any(text) && !link::any(text) {
            return ui.label(widget::text(text, size, ink));
        }
        ui.vertical(|ui| {
            // One line per paragraph: a multi-line label would break the flow.
            for line in text.lines() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    // Empty line: its height, as in a label.
                    for piece in if line.is_empty() { vec![Piece::Text(" ")] } else { split(line) } {
                        let images = match piece {
                            Piece::Emoji(emoji) => self.images(ui.ctx(), emoji),
                            Piece::Text(_) => None,
                        };
                        if let Some(images) = images {
                            for texture in &images {
                                ui.add(image(texture, size * EMOJI_SCALE, ink));
                            }
                        } else if let Piece::Text(run) = piece {
                            for span in link::spans(run) {
                                match span {
                                    // Hyperlink colour of the theme (accent).
                                    Span::Link(url) => ui.hyperlink_to(egui::RichText::new(url).size(size), url),
                                    Span::Text(text) => ui.label(widget::text(text, size, ink)),
                                };
                            }
                        } else {
                            let (Piece::Text(run) | Piece::Emoji(run)) = piece;
                            ui.label(widget::text(run, size, ink));
                        }
                    }
                });
            }
        })
        .response
    }

    /// A line placed left-aligned at `position` (vertically centred), colour emojis at full opacity
    /// (recognisable even in greyed text), cut at `maximum_width`; `false` without emoji, the caller
    /// then places it as text.
    pub fn paint_line(&mut self, ui: &egui::Ui, text: &str, position: Pos2, font: &FontId, color: Color32, maximum_width: f32) -> bool {
        self.paint_marked(ui, text, position, (font, color), maximum_width, None)
    }

    /// [`Self::paint_line`] with the bytes `mark` of `text` in another style (search hit in bold).
    pub fn paint_marked(&mut self, ui: &egui::Ui, text: &str, position: Pos2, (font, color): (&FontId, Color32), maximum_width: f32, mark: Option<&(Range<usize>, &FontId, Color32)>) -> bool {
        // A single line never shows more than this: the rest of a long message is not split.
        let text = text.get(..text.floor_char_boundary(PAINT_MAXIMUM)).unwrap_or(text);
        if !any(text) {
            return false;
        }
        let height = font.size * EMOJI_SCALE;
        let (mut x, end, mut off) = (position.x, position.x + maximum_width, 0);
        for piece in split(text) {
            let (Piece::Text(run) | Piece::Emoji(run)) = piece;
            let start = off;
            off += run.len();
            let images = match piece {
                Piece::Emoji(emoji) => self.images(ui.ctx(), emoji),
                Piece::Text(_) => None,
            };
            if let Some(images) = images {
                for texture in &images {
                    let width = width(texture, height);
                    if x + width > end {
                        ui.painter().text(egui::pos2(x, position.y), egui::Align2::LEFT_CENTER, "…", font.clone(), color);
                        return true;
                    }
                    image(texture, height, Color32::WHITE).paint_at(ui, egui::Rect::from_min_size(egui::pos2(x, position.y - height / 2.0), egui::vec2(width, height)));
                    x += width;
                }
            } else {
                let mut job = LayoutJob::default();
                // Piece cut around the mark (bounds relative to the piece, kept on char boundaries by `split`).
                let (mark_start, mark_end) = mark.map_or((run.len(), run.len()), |(range, ..)| {
                    let from = range.start.clamp(start, off) - start;
                    (from, range.end.clamp(start, off) - start)
                });
                let marked = mark.map_or_else(|| TextFormat::simple(font.clone(), color), |(_, format, mc)| TextFormat::simple((*format).clone(), *mc));
                for (part, fmt) in [(run.get(..mark_start), TextFormat::simple(font.clone(), color)), (run.get(mark_start..mark_end), marked), (run.get(mark_end..), TextFormat::simple(font.clone(), color))] {
                    // Never empty by mistake: `mark_start <= mark_end` lie in `run`, on boundaries kept by `split` and checked by the caller.
                    let part = part.unwrap_or_default();
                    if !part.is_empty() {
                        job.append(part, 0.0, fmt);
                    }
                }
                job.wrap = TextWrapping::truncate_at_width((end - x).max(0.0));
                let galley = ui.painter().layout_job(job);
                let (width, elided) = (galley.size().x, galley.elided);
                ui.painter().galley(egui::pos2(x, position.y - galley.size().y / 2.0), galley, color);
                x += width;
                if elided {
                    return true;
                }
            }
        }
        true
    }

    /// Input field (`widget::field`) of width `maximum_width`, with colour emojis: each run is laid out
    /// transparent, widened to its images, which are painted over it.
    pub fn field(&mut self, ui: &mut egui::Ui, text: &mut String, hint: &str, maximum_width: f32) -> egui::Response {
        let font = &widget::regular(font::BODY);
        let height = font.size * EMOJI_SCALE;
        // Colour of `TextEdit` when none is given.
        let ink = ui.visuals().override_text_color.unwrap_or_else(|| ui.visuals().widgets.inactive.text_color());
        let mut lay = |ui: &egui::Ui, buffer: &dyn egui::TextBuffer, wrap: f32| {
            let mut job = LayoutJob::default();
            for piece in split(buffer.as_str()) {
                let fmt = TextFormat::simple(font.clone(), ink);
                match piece {
                    Piece::Emoji(emoji) if let Some(width) = self.width(ui.ctx(), emoji, height) => {
                        let plain = ui.fonts_mut(|fonts| fonts.layout_no_wrap(emoji.to_owned(), font.clone(), ink)).size().x;
                        // The run takes exactly `width`: widened, or shrunk when egui lays out each part of
                        // a sequence (family, ZWJ) as its own glyph.
                        let (lead, size) = if plain > width { (0.0, font.size * width / plain) } else { (width - plain, font.size) };
                        let font_id = FontId::new(size, font.family.clone());
                        job.append(emoji, lead, TextFormat { font_id, color: Color32::TRANSPARENT, ..fmt });
                    }
                    Piece::Text(run) | Piece::Emoji(run) => job.append(run, 0.0, fmt),
                }
            }
            job.wrap.max_width = wrap;
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let out = widget::field(text, hint).desired_width(maximum_width).layouter(&mut lay).show(ui);
        let painter = ui.painter_at(out.text_clip_rect);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let mut end = 0;
        for piece in split(out.galley.text()) {
            let (Piece::Text(run) | Piece::Emoji(run)) = piece;
            end += run.chars().count();
            let Piece::Emoji(emoji) = piece else { continue };
            let Some(images) = self.images(ui.ctx(), emoji) else { continue };
            // The run, as wide as its images (laid out as above), ends at `rect`.
            let rect = out.galley.pos_from_cursor(egui::text::CCursor::new(end)).translate(out.galley_pos.to_vec2());
            let mut x = rect.max.x - images.iter().map(|texture| width(texture, height)).sum::<f32>();
            for texture in &images {
                let width = width(texture, height);
                painter.image(texture.id, egui::Rect::from_min_size(egui::pos2(x, rect.center().y - height / 2.0), egui::vec2(width, height)), uv, Color32::WHITE);
                x += width;
            }
        }
        out.response.response
    }

    /// Button of the emoji `emoji` at height `height`, in colour if Twemoji has it (otherwise as text).
    pub fn button(&mut self, ctx: &egui::Context, emoji: &str, height: f32, ink: Color32) -> egui::Button<'static> {
        match self.images(ctx, emoji).as_deref() {
            Some([single]) => egui::Button::image(image(single, height, ink)),
            _ => egui::Button::new(widget::text(emoji, height, ink)),
        }
    }

    /// Draws `run` centred on `center`, height `height`, each emoji rotated by `angle` around its
    /// centre; `false` if it is displayed as text (to be drawn by the caller).
    pub fn paint(&mut self, ui: &egui::Ui, run: &str, center: egui::Pos2, height: f32, angle: f32, ink: Color32) -> bool {
        let Some(images) = self.images(ui.ctx(), run) else { return false };
        let mut x = center.x - images.iter().map(|text| width(text, height)).sum::<f32>() / 2.0;
        for text in &images {
            let width = width(text, height);
            let rect = egui::Rect::from_center_size(egui::pos2(x + width / 2.0, center.y), egui::vec2(width, height));
            image(text, height, ink).rotate(angle, egui::Vec2::splat(0.5)).paint_at(ui, rect);
            x += width;
        }
        true
    }
}

/// Bytes of text looked at by `paint_line` (far more than a line can hold).
const PAINT_MAXIMUM: usize = 1024;

/// Height of an emoji in text, relative to the font size: the image has its margins.
const EMOJI_SCALE: f32 = 1.25;

fn width(text: &SizedTexture, height: f32) -> f32 {
    height * text.size.x / text.size.y
}

/// Image of an emoji at height `height` (width per its proportions), with the opacity of `ink`.
fn image(text: &SizedTexture, height: f32, ink: Color32) -> egui::Image<'static> {
    egui::Image::new((text.id, egui::vec2(width(text, height), height))).tint(Color32::from_white_alpha(ink.a()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_keeps_accented_text_around_emojis() {
        assert_eq!(split("é😀👍ü"), vec![Piece::Text("é"), Piece::Emoji("😀👍"), Piece::Text("ü")]);
        assert_eq!(split(""), vec![]);
    }

    #[test]
    fn links_are_hyperlinks() {
        use egui::{OutputCommand, accesskit::Role};
        use egui_kittest::kittest::Queryable;
        // egui exposes a selectable link as `Role::Label`: check the behaviour (click opens the URL).
        let mut emojis = Emojis::default();
        for text in ["see https://example.com/a now", "👋 https://example.com/a"] {
            let mut harness = egui_kittest::Harness::new_ui(|ui| {
                emojis.label(ui, text, 14.0, Color32::WHITE);
            });
            harness.get_by_label("https://example.com/a").click();
            harness.step();
            let opened = harness.output().platform_output.commands.iter().any(|character| matches!(character, OutputCommand::OpenUrl(open_url) if open_url.url == "https://example.com/a"));
            assert!(opened, "{text}");
        }
        let harness = egui_kittest::Harness::new_ui(|ui| {
            emojis.label(ui, "mail a@example.com", 14.0, Color32::WHITE);
        });
        assert!(harness.query_by_label("a@example.com").is_none());
        assert!(harness.query_by_role(Role::Link).is_none());
    }

    #[test]
    fn emoji_only_messages() {
        for text in ["😊", " 👍🏽 ", "❤️", "🎉🎉🎉", "👨‍👩‍👧", "✅", "🇫🇷🇫🇷🇫🇷", "‼️", "↩️", "1️⃣", "☝🏽"] {
            assert!(only(text), "{text}");
        }
        for text in ["", "  ", "ok 👍", "😀😀😀😀", "A aimé « 😊 »", "1", "→", "⌘", "©", "☀", "☀\u{FE0E}", "#"] {
            assert!(!only(text), "{text}");
        }
    }

    #[test]
    fn splits_text_and_emoji_runs() {
        assert_eq!(split("Salut 👋🏽 ça va ❤️!"), [Piece::Text("Salut "), Piece::Emoji("👋🏽"), Piece::Text(" ça va "), Piece::Emoji("❤️"), Piece::Text("!")]);
        assert_eq!(split("👨‍👩‍👧"), [Piece::Emoji("👨‍👩‍👧")]);
        // Modifier with no emoji before it: stays text.
        assert_eq!(split("\u{FE0F}a"), [Piece::Text("\u{FE0F}a")]);
        // Text by default without VS16 (☀, ©), emoji with it (☀️).
        assert_eq!(split("☀ © ☀️"), [Piece::Text("☀ © "), Piece::Emoji("☀️")]);
        assert!(split("").is_empty());
    }

    #[test]
    fn twemoji_covers_sequences() {
        // ZWJ, skin tone, flag, keycap, VS16 absent from the key, VS16 inside a ZWJ key, unknown ZWJ.
        for (grapheme, expected) in [("👨‍👩‍👧", 1), ("👋🏽", 1), ("🇫🇷", 1), ("1️⃣", 1), ("❤️", 1), ("👨🏻‍❤️‍👨🏻", 1), ("😀\u{200D}😀", 2)] {
            let mut out = vec![];
            assert!(assets(grapheme, &mut out).is_some(), "{grapheme}");
            assert_eq!(out.len(), expected, "{grapheme}");
        }
        assert!(assets("a", &mut vec![]).is_none());
        assert_eq!(uri(asset("👋🏽").unwrap()), "bytes://twemoji/1f44b-1f3fd.svg");
    }
}
