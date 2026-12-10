//! App settings (saved in `~/.config/bluez-message/settings.json` by the service layer), written by the daemon only; the GUI receives them
//! through the `Settings` event of the protocol and changes them through its `Settings` command.

use serde::{Deserialize, Serialize};

use crate::core::error::{Error, Field, Result};
use crate::core::i18n::valid_language;
use crate::translate;

/// Offered retention periods (days); `None`: keep everything.
pub const RETENTIONS: [u32; 3] = [30, 90, 365];
/// Bounds of [`Settings::quick_replies`]: number of texts, characters per text (one SMS).
pub const QUICK_REPLIES_MAXIMUM: usize = 5;
pub const QUICK_REPLY_LENGTH: usize = 160;

/// Window interface size (egui zoom: text and spacing together).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    #[default]
    Normal,
    Large,
    ExtraLarge,
}

impl TextSize {
    /// In display order.
    pub const ALL: [Self; 3] = [Self::Normal, Self::Large, Self::ExtraLarge];

    /// Interface zoom factor.
    #[must_use]
    pub const fn zoom(self) -> f32 {
        match self {
            Self::Normal => 1.0,
            Self::Large => 1.15,
            Self::ExtraLarge => 1.3,
        }
    }

    /// Next size, looping.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::Large,
            Self::Large => Self::ExtraLarge,
            Self::ExtraLarge => Self::Normal,
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => translate!("Normal"),
            Self::Large => translate!("Large"),
            Self::ExtraLarge => translate!("Extra large"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Language code (`fr`, `pt_BR`…); `None`: the system's.
    #[serde(rename = "lang")]
    pub language: Option<String>,
    pub notify_sms: bool,
    pub notify_calls: bool,
    /// SMS notification without the text.
    pub hide_preview: bool,
    /// SMS and calls older than this are erased from the local history; `None`: keep everything.
    pub retention_days: Option<u32>,
    pub text_size: TextSize,
    /// iPhone not linked: the daemon regularly retries the Bluetooth connection.
    pub auto_connect: bool,
    /// Home country for the numbering plan (`fr`…, see [`crate::model::numbering`]); `None`: from the locale.
    pub country: Option<String>,
    /// Texts offered as chips in a conversation, e.g. opened by "Quick reply" when declining a call.
    pub quick_replies: Vec<String>,
    /// Preview card under a web link (title, image): the GUI contacts the linked site.
    pub link_previews: bool,
    /// Bumped by the daemon on each change: a change based on an older revision is refused ([`Settings::rebase`]).
    #[serde(rename = "rev")]
    pub revision: u64,
}

/// The default quick replies are in the active language (`translate!`): written to `settings.json` on the first save,
/// they do not follow a later language change.
impl Default for Settings {
    fn default() -> Self {
        Self { language: None, notify_sms: true, notify_calls: true, hide_preview: false, retention_days: None, text_size: TextSize::Normal, auto_connect: true, country: None, quick_replies: vec![translate!("Can't talk now, I'll call you back.").to_owned(), translate!("I'm in a meeting.").to_owned()], link_previews: false, revision: 0 }
    }
}

/// Quick reply as the settings keep it: trimmed, control characters removed, at most [`QUICK_REPLY_LENGTH`] characters.
#[must_use]
pub fn clean_reply(text: &str) -> String {
    let text: String = text.chars().filter(|character| !character.is_control()).collect();
    text.trim().chars().take(QUICK_REPLY_LENGTH).collect::<String>().trim_end().to_owned()
}

impl Settings {
    /// `self` as the next revision of `current`.
    ///
    /// # Errors
    /// `self` was edited from an older revision: changed elsewhere meanwhile, it would undo that change.
    pub fn rebase(mut self, current: &Self) -> Result<Self> {
        if self.revision != current.revision {
            return Err(Error::StaleSettings);
        }
        self.revision = current.revision.wrapping_add(1);
        Ok(self)
    }

    /// Check of the values received from a client.
    ///
    /// # Errors
    /// [`Error::Invalid`]: language, retention, country or quick replies.
    pub fn validate(&self) -> Result<()> {
        if self.language.as_deref().is_some_and(|language| !valid_language(language)) {
            return Err(Error::Invalid(Field::Language));
        }
        if self.retention_days.is_some_and(|days| !RETENTIONS.contains(&days)) {
            return Err(Error::Invalid(Field::Retention));
        }
        if self.country.as_deref().is_some_and(|code| crate::model::numbering::parse_code(code).is_none()) {
            return Err(Error::Invalid(Field::Country));
        }
        if self.quick_replies.len() > QUICK_REPLIES_MAXIMUM || self.quick_replies.iter().any(|reply| reply.is_empty() || clean_reply(reply) != *reply) {
            return Err(Error::Invalid(Field::QuickReplies));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_revision_is_refused() {
        let current = Settings { revision: 3, ..Settings::default() };
        let next = Settings { notify_sms: false, ..current.clone() }.rebase(&current).unwrap();
        assert_eq!((next.revision, next.notify_sms), (4, false));
        // Edited from revision 3 while 4 is current: refused.
        assert!(Settings { notify_calls: false, ..current.clone() }.rebase(&next).is_err());
    }

    #[test]
    fn defaults_and_partial_json() {
        let settings: Settings = serde_json::from_str(r#"{"notify_sms": false}"#).unwrap();
        assert_eq!(settings, Settings { notify_sms: false, ..Settings::default() });
        assert!(settings.validate().is_ok());
        let settings: Settings = serde_json::from_str(r#"{"text_size": "extra_large"}"#).unwrap();
        assert_eq!(settings.text_size, TextSize::ExtraLarge);
        assert!(serde_json::from_str::<Settings>(r#"{"text_size": "huge"}"#).is_err());
    }

    #[test]
    fn validation() {
        let bad_language = Settings { language: Some("../x".into()), ..Settings::default() };
        assert!(bad_language.validate().is_err());
        let bad_days = Settings { retention_days: Some(7), ..Settings::default() };
        assert!(bad_days.validate().is_err());
        let bad_country = Settings { country: Some("xx".into()), ..Settings::default() };
        assert!(bad_country.validate().is_err());
        let ok = Settings { language: Some("pt_BR".into()), retention_days: Some(90), country: Some("fr".into()), ..Settings::default() };
        assert!(ok.validate().is_ok());
        for bad in [vec![String::new()], vec![" x".into()], vec!["a\nb".into()], vec!["é".repeat(161)], vec!["x".into(); 6]] {
            assert!(Settings { quick_replies: bad, ..Settings::default() }.validate().is_err());
        }
        let ok = Settings { quick_replies: vec!["é".repeat(160); 5], ..Settings::default() };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn quick_replies() {
        assert_eq!(clean_reply("  On\u{7}my way\n "), "Onmy way");
        assert_eq!(clean_reply(&"é".repeat(200)).chars().count(), QUICK_REPLY_LENGTH);
        let cut = format!("{} x", "é".repeat(159));
        assert_eq!(clean_reply(&cut), clean_reply(&clean_reply(&cut)), "idempotent at the cut");
        // Older settings file: default texts.
        let settings: Settings = serde_json::from_str(r#"{"notify_sms": true}"#).unwrap();
        assert_eq!(settings.quick_replies.len(), 2);
        let settings: Settings = serde_json::from_str(r#"{"quick_replies": []}"#).unwrap();
        assert!(settings.quick_replies.is_empty() && settings.validate().is_ok());
    }
}
