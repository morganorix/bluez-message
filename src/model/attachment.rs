//! Attachments: the iPhone does not transmit photos or videos over MAP. It sends a text in their place
//! (`Attachment: 1 Photo`, seen on a real device); it is recognised to show a clear label instead.
//! Only that form was observed: the video and plural ones are assumed, anything else falls back to a
//! generic label.

use crate::translate;

/// Nature of an attachment, read from its placeholder text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Video,
    Other,
}

/// Placeholder sent by the iPhone in place of the attachment.
const PREFIX: &str = "Attachment:";

/// Attachment read from a whole text `Attachment: <count> <word>`: its nature and count.
#[must_use]
pub fn parse(text: &str) -> Option<(Kind, u32)> {
    let mut words = text.trim().strip_prefix(PREFIX)?.split_whitespace();
    let count = words.next()?.parse::<u32>().ok().filter(|count| *count > 0)?;
    let word = words.next()?;
    if words.next().is_some() {
        return None;
    }
    let kind = match word.to_lowercase().as_str() {
        "photo" | "photos" => Kind::Photo,
        "video" | "videos" => Kind::Video,
        _ => Kind::Other,
    };
    Some((kind, count))
}

/// Label of `count` attachments of nature `kind`, in the interface language: "📷 Photo", "📷 2 photos".
#[must_use]
pub fn label(kind: Kind, count: u32) -> String {
    let (emoji, text) = match (kind, count) {
        (Kind::Photo, 1) => ("📷", translate!("Photo").to_owned()),
        (Kind::Photo, _) => ("📷", translate!("{0} photos", count)),
        (Kind::Video, 1) => ("🎥", translate!("Video").to_owned()),
        (Kind::Video, _) => ("🎥", translate!("{0} videos", count)),
        (Kind::Other, 1) => ("📎", translate!("Attachment").to_owned()),
        (Kind::Other, _) => ("📎", translate!("{0} attachments", count)),
    };
    format!("{emoji} {text}")
}

/// Label of `text` if it is an attachment placeholder ([`parse`]).
#[must_use]
pub fn shown(text: &str) -> Option<String> {
    parse(text).map(|(kind, count)| label(kind, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_photo() {
        assert_eq!(parse("Attachment: 1 Photo"), Some((Kind::Photo, 1)));
        assert_eq!(parse("  Attachment: 1 Photo \n"), Some((Kind::Photo, 1)));
    }

    #[test]
    fn variants() {
        assert_eq!(parse("Attachment: 2 Photos"), Some((Kind::Photo, 2)));
        assert_eq!(parse("Attachment: 1 Video"), Some((Kind::Video, 1)));
        assert_eq!(parse("Attachment: 3 videos"), Some((Kind::Video, 3)));
        assert_eq!(parse("Attachment: 1 Document"), Some((Kind::Other, 1)));
    }

    #[test]
    fn rejects_the_rest() {
        for text in ["", "Attachment", "Attachment:", "Attachment: photo", "Attachment: 0 Photo", "Voir Attachment: 1 Photo", "Attachment: 1 Photo et plus", "attachment: 1 Photo"] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(label(Kind::Photo, 1), format!("📷 {}", translate!("Photo")));
        assert_eq!(label(Kind::Photo, 2), format!("📷 {}", translate!("{0} photos", 2)));
        assert!(label(Kind::Photo, 2).contains('2'));
        assert_eq!(label(Kind::Video, 1), format!("🎥 {}", translate!("Video")));
        assert_eq!(label(Kind::Other, 1), format!("📎 {}", translate!("Attachment")));
        assert!(label(Kind::Other, 4).starts_with("📎 ") && label(Kind::Other, 4).contains('4'));
        assert_eq!(shown("Attachment: 1 Photo"), Some(label(Kind::Photo, 1)));
        assert_eq!(shown("Bonjour"), None);
    }
}
