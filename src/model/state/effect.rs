//! What a state change asks the daemon or the window to do (notify, open, ring…).

use crate::model::protocol::CallKind;

use super::call::Call;

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// `reply`: number the notification's "Reply" action opens ([`Command::Open`](crate::model::protocol::Command::Open)), `None`
    /// when the sender cannot be answered (alphanumeric, short code) or for a summary.
    Sms { from: String, text: String, reply: Option<String> },
    /// Call in progress (ringing, talking, double call): view to display, emitted on every change.
    Call(Call),
    /// Incoming [`Effect::Call`] as the daemon passes it to the bubble, with the number "Quick reply" declines
    /// and opens the conversation of: one that can receive a text (valid, not a landline).
    Ring(Call, Option<String>),
    /// End of call: what the history records.
    CallEnd(Ended),
    /// SMS not sent (MAP down, refused): `to` as displayed, `reply` the number to open to retry.
    Unsent { to: String, error: String, reply: Option<String> },
    /// Closes the SMS notifications still displayed (device change).
    CloseAll,
    /// History export answered to this client: the file path, or why it failed.
    Exported(Result<String, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub number: String,
    pub timestamp: String,
    pub kind: CallKind,
    pub seconds: u64,
}
