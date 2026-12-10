//! Events published by the daemon, and the devices they describe.

use serde::{Deserialize, Serialize};

use crate::model::address::BtAddr;
use crate::model::call::HfEvent;
use crate::model::settings::Settings;
use crate::model::sms::{Folder, Sms};

use super::{CallKind, ConvFlags, Cursor, Hit, Item};

/// Paired Bluetooth device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub addr: BtAddr,
    pub name: String,
    pub connected: bool,
}

/// Most devices listed by [`Out::Found`].
pub const MAX_FOUND: usize = 32;

/// Characters kept from a device name (set by whoever is nearby).
pub const MAX_NAME: usize = 64;

/// Largest passkey displayed by BlueZ (6 digits).
pub const MAX_PASSKEY: u32 = 999_999;

/// Device seen by the search (paired or not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nearby {
    pub addr: BtAddr,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    /// Device class or icon says phone.
    pub phone: bool,
}

impl Nearby {
    /// The name comes from any device in range: cleaned ([`crate::model::phone::clean`]) and capped at [`MAX_NAME`] characters.
    #[must_use]
    pub fn new(addr: BtAddr, name: &str, paired: bool, connected: bool, phone: bool) -> Self {
        let name = crate::model::phone::clean(name, false).chars().take(MAX_NAME).collect();
        Self { addr, name, paired, connected, phone }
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
    Call(HfEvent),
    /// Call ended, recorded in the history by the daemon.
    CallLog {
        number: String,
        /// Start of the call, MAP format.
        timestamp: String,
        kind: CallKind,
        /// Duration of the conversation (0 if not answered).
        secs: u64,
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
    /// the windows subscribed with [`Cmd::Window`](crate::model::protocol::Cmd::Window) only).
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
        device: Option<BtAddr>,
        #[serde(default)]
        home: Option<String>,
        #[serde(default)]
        auto: Option<String>,
    },
    /// Local history cleared.
    Cleared,
    /// Report of a command (purge…), addressed to the requester only.
    Info { msg: String },
    Error { msg: String },
    /// Bluetooth adapter state (`present`: adapter found on the system bus).
    Adapter { present: bool, powered: bool, discovering: bool },
    /// Devices seen by the search, at most [`MAX_FOUND`] (see [`Out::found`]).
    Found { devices: Vec<Nearby> },
    /// Pairing in progress: the passkey shown by the phone must be confirmed ([`Cmd::Confirm`](crate::model::protocol::Cmd::Confirm)).
    Confirm { addr: BtAddr, passkey: u32 },
    /// End of a pairing.
    Paired {
        addr: BtAddr,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Page of [`Cmd::Search`](crate::model::protocol::Cmd::Search) results for `query` (as sent), to the requester only; `next`: the following page, if any.
    Hits { query: String, items: Vec<Hit>, next: Option<Cursor> },
    /// SMS of conversation `key` asked by [`Cmd::Older`](crate::model::protocol::Cmd::Older), newest first, to the requester only; `next`: the following page, if any.
    Older { key: String, items: Vec<Hit>, next: Option<Cursor> },
    /// Flags of conversation `key` (replayed in the snapshot; an incoming SMS takes it out of the archive).
    Conv { key: String, #[serde(flatten)] flags: ConvFlags },
    /// File written by [`Cmd::Export`](crate::model::protocol::Cmd::Export), to the requester only.
    Exported { path: String },
    /// [`Cmd::Export`](crate::model::protocol::Cmd::Export) refused or failed (translated reason), to the requester only: unlike a broadcast
    /// [`Out::Error`], it always answers that request.
    ExportFailed { msg: String },
    /// Inbox listing with the phone's read flags, for the daemon only: never serialised nor published.
    #[serde(skip)]
    Flags { items: Vec<Sms> },
}

impl Out {
    /// [`Out::Found`] capped at [`MAX_FOUND`] devices.
    #[must_use]
    pub fn found(mut devices: Vec<Nearby>) -> Self {
        devices.truncate(MAX_FOUND);
        Self::Found { devices }
    }

    /// [`Out::Confirm`], `None` if BlueZ gives a passkey beyond 6 digits.
    #[must_use]
    pub fn confirm(addr: BtAddr, passkey: u32) -> Option<Self> {
        (passkey <= MAX_PASSKEY).then_some(Self::Confirm { addr, passkey })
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
    use crate::model::address::BtAddr;
    use crate::model::call::HfEvent;
    use crate::model::protocol::command::Cmd;
    use crate::model::sms::{Folder, Sms};

    use super::*;

    #[test]
    fn output_shapes() {
        let call = serde_json::to_string(&Out::Call(HfEvent::Clip { number: "+331".into() })).unwrap();
        assert_eq!(call, r#"{"event":"call","type":"clip","number":"+331"}"#);
        let st = serde_json::to_string(&Out::Status { link: Profile::Map, up: true }).unwrap();
        assert_eq!(st, r#"{"event":"status","link":"map","up":true}"#);
        let bat = serde_json::to_string(&Out::Battery { percent: Some(80) }).unwrap();
        assert_eq!(bat, r#"{"event":"battery","percent":80}"#);
        assert_eq!(serde_json::from_str::<Out>(r#"{"event":"battery","percent":null}"#).unwrap(), Out::Battery { percent: None });
        let open = serde_json::to_string(&Out::Open { number: Some("+331".into()) }).unwrap();
        assert_eq!(open, r#"{"event":"open","number":"+331"}"#);
        assert_eq!(serde_json::from_str::<Cmd>(r#"{"cmd":"open","number":"+331"}"#).unwrap(), Cmd::Open { number: Some("+331".into()) });
        assert_eq!(serde_json::from_str::<Cmd>(r#"{"cmd":"open"}"#).unwrap(), Cmd::Open { number: None });
        assert_eq!(serde_json::from_str::<Out>(r#"{"event":"open"}"#).unwrap(), Out::Open { number: None });
        assert_eq!(serde_json::to_string(&Cmd::Window).unwrap(), r#"{"cmd":"window"}"#);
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
        let call_event = Out::Call(HfEvent::Indicator { name: "call".into(), value: 1 });
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&call_event).unwrap()).unwrap(), call_event);
        let sent_event = Out::Sent { to: "+331".into(), text: "x".into(), ok: true, error: None, timestamp: "20261015T100000".into() };
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&sent_event).unwrap()).unwrap(), sent_event);
    }

    #[test]
    fn setup_events() {
        let addr: BtAddr = "00:11:22:33:44:55".parse().unwrap();
        let name = format!("\u{202E}iPhone\n{}", "x".repeat(100));
        let nearby = Nearby::new(addr.clone(), &name, false, false, true);
        assert_eq!(nearby.name.chars().count(), MAX_NAME);
        assert!(nearby.name.starts_with("iPhonex"), "{}", nearby.name);
        let Out::Found { devices } = Out::found(vec![nearby; MAX_FOUND + 3]) else { unreachable!() };
        assert_eq!(devices.len(), MAX_FOUND);
        assert_eq!(Out::confirm(addr.clone(), MAX_PASSKEY + 1), None);
        let confirm_event = Out::confirm(addr.clone(), 42).unwrap();
        let line = serde_json::to_string(&confirm_event).unwrap();
        assert_eq!(line, r#"{"event":"confirm","addr":"00:11:22:33:44:55","passkey":42}"#);
        assert_eq!(serde_json::from_str::<Out>(&line).unwrap(), confirm_event);
        let paired_event = Out::Paired { addr, ok: false, error: Some("e".into()) };
        assert_eq!(serde_json::from_str::<Out>(&serde_json::to_string(&paired_event).unwrap()).unwrap(), paired_event);
        let adapter_event = Out::Adapter { present: true, powered: false, discovering: false };
        assert_eq!(serde_json::to_string(&adapter_event).unwrap(), r#"{"event":"adapter","present":true,"powered":false,"discovering":false}"#);
        // Internal event: cannot reach a client.
        assert!(serde_json::to_string(&Out::Flags { items: vec![] }).is_err());
        assert!(serde_json::from_str::<Out>(r#"{"event":"flags","items":[]}"#).is_err());
    }
}
