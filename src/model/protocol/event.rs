//! Events published by the daemon, and the devices they describe.

use serde::{Deserialize, Serialize};

use crate::model::address::BluetoothAddress;
use crate::model::call::HandsFreeEvent;
use crate::model::settings::Settings;
use crate::model::sms::{Folder, Sms};

use super::{CallKind, ConversationFlags, Cursor, Hit, Item};

/// Paired Bluetooth device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    #[serde(rename = "addr")]
    pub address: BluetoothAddress,
    pub name: String,
    pub connected: bool,
}

/// Most devices listed by [`Out::Found`].
pub const MAXIMUM_FOUND: usize = 32;

/// Characters kept from a device name (set by whoever is nearby).
pub const MAXIMUM_NAME: usize = 64;

/// Largest passkey displayed by BlueZ (6 digits).
pub const MAXIMUM_PASSKEY: u32 = 999_999;

/// Device seen by the search (paired or not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nearby {
    #[serde(rename = "addr")]
    pub address: BluetoothAddress,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    /// Device class or icon says phone.
    pub phone: bool,
}

impl Nearby {
    /// The name comes from any device in range: cleaned ([`crate::model::phone::clean`]) and capped at [`MAXIMUM_NAME`] characters.
    #[must_use]
    pub fn new(address: BluetoothAddress, name: &str, paired: bool, connected: bool, phone: bool) -> Self {
        let name = crate::model::phone::clean(name, false).chars().take(MAXIMUM_NAME).collect();
        Self { address, name, paired, connected, phone }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Out {
    /// `new`: false for the folder's initial state, true for an arrival.
    Sms { #[serde(flatten)] sms: Sms, folder: Folder, new: bool },
    Sent {
        to: String,
        text: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Local time of the send, MAP format (`YYYYMMDDTHHMMSS`).
        #[serde(default)]
        timestamp: String,
    },
    Call(HandsFreeEvent),
    /// Call ended, recorded in the history by the daemon.
    CallLog {
        number: String,
        /// Start of the call, MAP format.
        timestamp: String,
        kind: CallKind,
        /// Duration of the conversation (0 if not answered).
        #[serde(rename = "secs")]
        seconds: u64,
        /// Replayed from the history: a missed call no longer counts as unread.
        #[serde(default)]
        read: bool,
    },
    /// iPhone contacts (PBAP): (number, name).
    Contacts { names: Vec<(String, String)> },
    /// PC microphone muted or unmuted by the daemon during the call.
    Muted { on: bool },
    /// Conversation read up to `until` (MAP timestamp).
    Read { key: String, until: String },
    /// Item (or whole conversation if `item` is absent) removed from the history.
    Deleted { key: String, item: Option<Item> },
    Status { link: Profile, up: bool },
    /// Phone battery level (0..=100), `None` when BlueZ does not expose it.
    Battery { percent: Option<u8> },
    /// The open window must take the focus, and show the conversation with `number` if any (transient, sent to
    /// the windows subscribed with [`Command::Window`](crate::model::protocol::Command::Window) only).
    Open {
        #[serde(default)]
        number: Option<String>,
    },
    /// Settings in effect, available languages, paired devices and tracked address; `home`: country
    /// numbers are read with (ISO code, see [`crate::model::numbering`]), `auto`: the one without a setting.
    Settings {
        settings: Settings,
        langs: Vec<String>,
        devices: Vec<Device>,
        /// `None`: no device configured (setup mode).
        #[serde(default)]
        device: Option<BluetoothAddress>,
        #[serde(default)]
        home: Option<String>,
        #[serde(default)]
        auto: Option<String>,
    },
    /// Local history cleared.
    Cleared,
    /// Report of a command (purge…), addressed to the requester only.
    Info { #[serde(rename = "msg")] message: String },
    Error { #[serde(rename = "msg")] message: String },
    /// Bluetooth adapter state (`present`: adapter found on the system bus).
    Adapter { present: bool, powered: bool, discovering: bool },
    /// Devices seen by the search, at most [`MAXIMUM_FOUND`] (see [`Out::found`]).
    Found { devices: Vec<Nearby> },
    /// Pairing in progress: the passkey shown by the phone must be confirmed ([`Command::Confirm`](crate::model::protocol::Command::Confirm)).
    Confirm { #[serde(rename = "addr")] address: BluetoothAddress, passkey: u32 },
    /// End of a pairing.
    Paired {
        #[serde(rename = "addr")]
        address: BluetoothAddress,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Page of [`Command::Search`](crate::model::protocol::Command::Search) results for `query` (as sent), to the requester only; `next`: the following page, if any.
    Hits { query: String, items: Vec<Hit>, next: Option<Cursor> },
    /// SMS of conversation `key` asked by [`Command::Older`](crate::model::protocol::Command::Older), newest first, to the requester only; `next`: the following page, if any.
    Older { key: String, items: Vec<Hit>, next: Option<Cursor> },
    /// Flags of conversation `key` (replayed in the snapshot; an incoming SMS takes it out of the archive).
    #[serde(rename = "conv")]
    Conversation { key: String, #[serde(flatten)] flags: ConversationFlags },
    /// File written by [`Command::Export`](crate::model::protocol::Command::Export), to the requester only.
    Exported { path: String },
    /// [`Command::Export`](crate::model::protocol::Command::Export) refused or failed (translated reason), to the requester only: unlike a broadcast
    /// [`Out::Error`], it always answers that request.
    ExportFailed { #[serde(rename = "msg")] message: String },
    /// Inbox listing with the phone's read flags, for the daemon only: never serialised nor published.
    #[serde(skip)]
    Flags { items: Vec<Sms> },
}

impl Out {
    /// [`Out::Found`] capped at [`MAXIMUM_FOUND`] devices.
    #[must_use]
    pub fn found(mut devices: Vec<Nearby>) -> Self {
        devices.truncate(MAXIMUM_FOUND);
        Self::Found { devices }
    }

    /// [`Out::Confirm`], `None` if BlueZ gives a passkey beyond 6 digits.
    #[must_use]
    pub fn confirm(address: BluetoothAddress, passkey: u32) -> Option<Self> {
        (passkey <= MAXIMUM_PASSKEY).then_some(Self::Confirm { address, passkey })
    }
}

/// Tracked Bluetooth link: calls (HFP), messages (MAP) or contacts (PBAP, result of the last synchronisation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Hfp,
    Map,
    Pbap,
}

#[cfg(test)]
mod tests {
    use crate::model::address::BluetoothAddress;
    use crate::model::call::HandsFreeEvent;
    use crate::model::protocol::command::Command;
    use crate::model::sms::{Folder, Sms};

    use super::*;

    #[test]
    fn output_shapes() {
        let call = serde_json::to_string(&Out::Call(HandsFreeEvent::Clip { number: "+331".into() })).unwrap();
        assert_eq!(call, r#"{"event":"call","type":"clip","number":"+331"}"#);
        let status_line = serde_json::to_string(&Out::Status { link: Profile::Map, up: true }).unwrap();
        assert_eq!(status_line, r#"{"event":"status","link":"map","up":true}"#);
        let battery = serde_json::to_string(&Out::Battery { percent: Some(80) }).unwrap();
        assert_eq!(battery, r#"{"event":"battery","percent":80}"#);
        assert_eq!(serde_json::from_str::<Out>(r#"{"event":"battery","percent":null}"#).unwrap(), Out::Battery { percent: None });
        let open = serde_json::to_string(&Out::Open { number: Some("+331".into()) }).unwrap();
        assert_eq!(open, r#"{"event":"open","number":"+331"}"#);
        assert_eq!(serde_json::from_str::<Command>(r#"{"cmd":"open","number":"+331"}"#).unwrap(), Command::Open { number: Some("+331".into()) });
        assert_eq!(serde_json::from_str::<Command>(r#"{"cmd":"open"}"#).unwrap(), Command::Open { number: None });
        assert_eq!(serde_json::from_str::<Out>(r#"{"event":"open"}"#).unwrap(), Out::Open { number: None });
        assert_eq!(serde_json::to_string(&Command::Window).unwrap(), r#"{"cmd":"window"}"#);
        let sms = Sms { handle: "h".into(), text: "x".into(), ..Default::default() };
        let sms_event = Out::Sms { sms, folder: Folder::Inbox, new: true };
        let line = serde_json::to_string(&sms_event).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["event"], "sms");
        assert_eq!(value["handle"], "h");
        assert_eq!(value["folder"], "inbox");
        assert_eq!(value["new"], true);
        // Round trip: the GUI rereads the daemon's lines.
        assert_eq!(serde_json::from_str::<Out>(&line).unwrap(), sms_event);
        let call_event = Out::Call(HandsFreeEvent::Indicator { name: "call".into(), value: 1 });
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&call_event).unwrap()).unwrap(), call_event);
        let sent_event = Out::Sent { to: "+331".into(), text: "x".into(), ok: true, error: None, timestamp: "20261015T100000".into() };
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&sent_event).unwrap()).unwrap(), sent_event);
    }

    #[test]
    fn setup_events() {
        let address: BluetoothAddress = "00:11:22:33:44:55".parse().unwrap();
        let name = format!("\u{202E}iPhone\n{}", "x".repeat(100));
        let nearby = Nearby::new(address.clone(), &name, false, false, true);
        assert_eq!(nearby.name.chars().count(), MAXIMUM_NAME);
        assert!(nearby.name.starts_with("iPhonex"), "{}", nearby.name);
        let Out::Found { devices } = Out::found(vec![nearby; MAXIMUM_FOUND + 3]) else { unreachable!() };
        assert_eq!(devices.len(), MAXIMUM_FOUND);
        assert_eq!(Out::confirm(address.clone(), MAXIMUM_PASSKEY + 1), None);
        let confirm_event = Out::confirm(address.clone(), 42).unwrap();
        let line = serde_json::to_string(&confirm_event).unwrap();
        assert_eq!(line, r#"{"event":"confirm","addr":"00:11:22:33:44:55","passkey":42}"#);
        assert_eq!(serde_json::from_str::<Out>(&line).unwrap(), confirm_event);
        let paired_event = Out::Paired { address, ok: false, error: Some("e".into()) };
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&paired_event).unwrap()).unwrap(), paired_event);
        let adapter_event = Out::Adapter { present: true, powered: false, discovering: false };
        assert_eq!(serde_json::to_string(&adapter_event).unwrap(), r#"{"event":"adapter","present":true,"powered":false,"discovering":false}"#);
        // Internal event: cannot reach a client.
        assert!(serde_json::to_string(&Out::Flags { items: vec![] }).is_err());
        assert!(serde_json::from_str::<Out>(r#"{"event":"flags","items":[]}"#).is_err());
    }
}
