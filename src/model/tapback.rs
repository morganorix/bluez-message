//! Reactions (tapbacks): iOS does not transmit them over MAP. They travel as text ("Liked “…”",
//! "A aimé « … »"); they are recognised to be shown as a badge on the targeted message, like Messages.

use super::state::{Delivery, Message};
use crate::translate;

/// iOS emoji and verbs (French, English). Sending uses English: Google Messages only converts
/// the English iOS format (`Loved “…”`) to an emoji; an iPhone on the other end receives this text as is.
pub const KINDS: [(&str, &[&str]); 6] = [
    ("❤", &["A adoré", "Loved"]),
    ("👍", &["A aimé", "Liked"]),
    ("👎", &["N'a pas aimé", "Disliked"]),
    ("😂", &["A ri de", "Laughed at"]),
    ("‼", &["A souligné", "Emphasized"]),
    ("❓", &["A posé une question sur", "Questioned"]),
];

/// Label of the reaction in the interface language.
#[must_use]
pub fn label(emoji: &str) -> &'static str {
    match emoji {
        "❤" => translate!("Loved"),
        "👍" => translate!("Liked"),
        "👎" => translate!("Disliked"),
        "😂" => translate!("Laughed at"),
        "‼" => translate!("Emphasized"),
        _ => translate!("Questioned"),
    }
}

/// Quoted excerpt at most (in characters), ended with `…` beyond that.
const QUOTE_MAXIMUM: usize = 200;

/// Sending text of reaction `emoji` to `text`.
#[must_use]
pub fn format(emoji: &str, text: &str) -> Option<String> {
    let verb = *KINDS.iter().find(|(candidate, _)| *candidate == emoji)?.1.get(1)?;
    let mut quote: String = text.chars().take(QUOTE_MAXIMUM).collect();
    if quote.len() < text.len() {
        quote.push('…');
    }
    Some(format!("{verb} “{quote}”"))
}

/// Reaction read from a text: emoji, quoted excerpt, truncated excerpt (final `…`).
#[must_use]
pub fn parse(text: &str) -> Option<(&'static str, &str, bool)> {
    let text = text.trim();
    let (emoji, rest) = KINDS.iter().find_map(|(candidate, verbs)| {
        verbs.iter().find_map(|verb| text.strip_prefix(verb).and_then(|reaction| reaction.strip_prefix([' ', '\u{a0}'])).map(|reaction| (*candidate, reaction)))
    })?;
    let quote = [('«', '»'), ('“', '”'), ('"', '"')]
        .iter()
        .find_map(|(open, close)| rest.strip_prefix(*open).and_then(|reaction| reaction.strip_suffix(*close)))?
        .trim_matches([' ', '\u{a0}', '\u{202f}']);
    let (quote, cut) = match quote.strip_suffix('…') {
        Some(quoted) => (quoted.trim_end(), true),
        None => (quote, false),
    };
    (!quote.is_empty()).then_some((emoji, quote, cut))
}

/// Badge of a message: emoji, reaction sent by me, still being sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub emoji: &'static str,
    pub mine: bool,
    pub pending: bool,
}

/// Attachment of a thread's reactions: `badges[i]` on message `i`, `folded[i]` if message `i`
/// is a reaction displayed as a badge (hence not as a bubble).
#[derive(Debug, Default)]
pub struct Fold {
    pub badges: Vec<Vec<Badge>>,
    pub folded: Vec<bool>,
}

/// Each reaction attaches to the last earlier quoted message (equal text, or prefix if the excerpt
/// is truncated); a failed reaction or one without target stays a bubble. Like Messages, a new
/// reaction from the same author replaces the previous one.
#[must_use]
pub fn fold(messages: &[Message]) -> Fold {
    let mut folding = Fold { badges: vec![vec![]; messages.len()], folded: vec![false; messages.len()] };
    for (i, message) in messages.iter().enumerate() {
        if message.call.is_some() || message.delivery == Delivery::Failed {
            continue;
        }
        let Some((emoji, quote, cut)) = parse(&message.text) else { continue };
        let found = messages.iter().take(i).rposition(|candidate| {
            candidate.call.is_none() && parse(&candidate.text).is_none() && if cut { candidate.text.starts_with(quote) } else { candidate.text.trim() == quote }
        });
        let Some(target) = found else { continue };
        // Always found: `folded` and `badges` have one entry per message, `i` and `target` index `messages`.
        let (Some(folded), Some(badges)) = (folding.folded.get_mut(i), folding.badges.get_mut(target)) else { continue };
        *folded = true;
        badges.retain(|badge| badge.mine != message.outgoing);
        badges.push(Badge { emoji, mine: message.outgoing, pending: message.delivery == Delivery::Pending });
    }
    folding
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str, outgoing: bool) -> Message {
        Message { text: text.into(), timestamp: "20261015T100000".into(), outgoing, ..Message::default() }
    }

    #[test]
    fn parse_fr_en_and_truncation() {
        assert_eq!(parse("A adoré « Coucou toucou »"), Some(("❤", "Coucou toucou", false)));
        assert_eq!(parse("A aimé «\u{a0}Coucou\u{a0}»"), Some(("👍", "Coucou", false)));
        assert_eq!(parse("Laughed at “haha”"), Some(("😂", "haha", false)));
        assert_eq!(parse("A souligné « Long texte… »"), Some(("‼", "Long texte", true)));
        assert_eq!(parse("A aimé ce film"), None);
        assert_eq!(parse("A aimé « »"), None);
    }

    #[test]
    fn format_round_trips() {
        let long = "x".repeat(250);
        let formatted = format("❓", &long).unwrap();
        let (emoji, quoted, cut) = parse(&formatted).unwrap();
        assert_eq!((emoji, quoted.len(), cut), ("❓", 200, true));
        assert_eq!(format("❤", "Coucou").as_deref(), Some("Loved “Coucou”"));
        assert_eq!(format("🙂", "a"), None);
    }

    #[test]
    fn fold_attaches_replaces_and_keeps_orphans() {
        let messages = vec![
            message("Coucou toucou", false),
            message("A aimé « Coucou toucou »", true),
            message("A adoré « Coucou toucou »", true),
            message("Loved “Coucou toucou”", false),
            message("A aimé « inconnu »", false),
        ];
        let folding = fold(&messages);
        assert_eq!(folding.folded, [false, true, true, true, false]);
        assert_eq!(
            folding.badges[0],
            [Badge { emoji: "❤", mine: true, pending: false }, Badge { emoji: "❤", mine: false, pending: false }]
        );
    }

    #[test]
    fn failed_reaction_stays_a_bubble() {
        let mut reaction = message("A aimé « a »", true);
        reaction.delivery = Delivery::Failed;
        let folding = fold(&[message("a", false), reaction]);
        assert_eq!(folding.folded, [false, false]);
        assert!(folding.badges[0].is_empty());
    }
}
