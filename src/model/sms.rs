//! SMS as read from the phone over MAP, and the MAP folders it comes from.

use serde::{Deserialize, Serialize};

use crate::core::error::{Error, Result};

/// Longest preview (bytes) of an SMS in a MAP listing of the iPhone (`Subject`): a text that long may be cut.
pub const SUBJECT_CAP: usize = 128;
/// Shortest cut preview (bytes): the iPhone cuts at [`SUBJECT_CAP`] on a character boundary (up to
/// 3 bytes less), and [`crate::model::phone::clean`] may drop a few invisible characters. Shorter, a text is whole.
pub const CUT_MINIMUM: usize = SUBJECT_CAP - 8;

/// A send from the app that already came back through the `sent` folder (phone clock) within this gap is not recorded again.
pub const SENT_ECHO_SECONDS: i64 = 30;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sms {
    pub handle: String,
    pub sender: String,
    pub address: String,
    pub timestamp: String,
    pub read: bool,
    pub text: String,
    pub kind: String,
    /// Recipient (sent messages).
    pub recipient: String,
    pub recipient_address: String,
    /// Real size of the message (bytes), announced by the listing: above the preview's, `text` is cut.
    /// Internal to the daemon, not sent to the clients.
    #[serde(skip)]
    pub size: u64,
}

impl Sms {
    /// `true` if `text` is a preview cut by the phone (see [`SUBJECT_CAP`]).
    #[must_use]
    pub fn is_cut(&self) -> bool {
        (CUT_MINIMUM..=SUBJECT_CAP).contains(&self.text.len()) && self.size > self.text.len() as u64
    }
}

/// Allowed MAP folders (allow-list: never a free path to `SetFolder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Folder {
    Inbox,
    Sent,
    Outbox,
    Deleted,
}

impl Folder {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Outbox => "outbox",
            Self::Deleted => "deleted",
        }
    }

    /// Path passed to `SetFolder`.
    #[must_use]
    pub fn path(self) -> String {
        format!("/telecom/msg/{}", self.as_str())
    }

    /// Folder of the messages sent from the phone.
    #[must_use]
    pub fn is_sent(self) -> bool {
        self == Self::Sent
    }
}

impl std::str::FromStr for Folder {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        match name {
            "inbox" => Ok(Self::Inbox),
            "sent" => Ok(Self::Sent),
            "outbox" => Ok(Self::Outbox),
            "deleted" => Ok(Self::Deleted),
            _ => Err(Error::InvalidFolder(name.to_owned())),
        }
    }
}

/// Number and name (MAP) of an SMS correspondent.
#[must_use]
pub fn sms_peer(sms: &Sms, sent: bool) -> (&str, &str) {
    if sent { (pick(&sms.recipient_address, &sms.recipient), &sms.recipient) } else { (pick(&sms.address, &sms.sender), &sms.sender) }
}

fn pick<'a>(first: &'a str, second: &'a str) -> &'a str {
    if first.is_empty() { second } else { first }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn folder_whitelist() {
        assert_eq!("inbox".parse::<Folder>().unwrap().path(), "/telecom/msg/inbox");
        assert!("../x".parse::<Folder>().is_err());
        for folder in [Folder::Inbox, Folder::Sent, Folder::Outbox, Folder::Deleted] {
            assert_eq!(folder.as_str().parse::<Folder>().unwrap(), folder);
            assert_eq!(serde_json::to_string(&folder).unwrap(), format!("\"{}\"", folder.as_str()));
        }
    }
}
