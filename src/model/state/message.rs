//! Messages and conversations as the interface shows them.

use std::time::Instant;

use crate::model::numbering::{self, Id};
use crate::model::protocol::{CallKind, Item};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// MAP timestamp `YYYYMMDDTHHMMSS` (sortable as is).
    pub timestamp: String,
    pub outgoing: bool,
    /// Sent from the app (MAP transfer succeeded). iOS exposes an empty `sent`: otherwise replaced
    /// by the entry from the `sent` folder if it shows up.
    pub local: bool,
    /// Call line (direction, duration in seconds) rather than an SMS; empty `text`.
    pub call: Option<(CallKind, u64)>,
    /// Arrived unread (received SMS, missed call): counted while it is after the last read mark.
    pub fresh: bool,
    pub delivery: Delivery,
    /// Send request (`Pending` bubble): beyond [`PENDING_MAXIMUM`], it turns into a failure.
    pub asked: Option<Instant>,
}

/// A bubble left pending beyond that (command refused, link lost) turns into a failure.
pub const PENDING_MAXIMUM: std::time::Duration = std::time::Duration::from_secs(120);

/// Tracking of a send made from the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Delivery {
    #[default]
    Done,
    /// MAP transfer in progress.
    Pending,
    /// Transfer refused or failed: to be resent.
    Failed,
}

impl Message {
    /// Designation of the item for a deletion.
    #[must_use]
    pub fn item(&self) -> Item {
        Item { timestamp: self.timestamp.clone(), text: self.text.clone(), outgoing: self.outgoing, call: self.call.is_some() }
    }

    pub(super) fn is(&self, i: &Item) -> bool {
        self.timestamp == i.timestamp && self.text == i.text && self.outgoing == i.outgoing && self.call.is_some() == i.call
    }
}

#[derive(Debug, Clone)]
pub struct Conversation {
    /// Grouping key (see [`numbering::key`]).
    pub key: String,
    pub number: String,
    pub name: String,
    pub messages: Vec<Message>,
    pub unread: usize,
}

impl Conversation {
    #[must_use]
    pub fn last_stamp(&self) -> &str {
        self.messages.last().map_or("", |message| message.timestamp.as_str())
    }

    /// Last call, if any.
    #[must_use]
    pub fn last_call(&self) -> Option<&Message> {
        self.messages.iter().rev().find(|message| message.call.is_some())
    }

    /// Belongs in the SMS list: at least one SMS, or a number able to receive one (not a sure
    /// landline of the `home` country, see [`numbering::is_landline`]).
    #[must_use]
    pub fn textable(&self, home: Option<Id>) -> bool {
        self.messages.iter().any(|message| message.call.is_none()) || !numbering::is_landline(&self.number, home)
    }
}
