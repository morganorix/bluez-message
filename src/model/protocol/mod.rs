//! Protocol between the daemon and its clients (window, notifications, command-line tool): the commands
//! they send ([`Command`], one JSON line each), the events the daemon publishes ([`Out`]), the types they carry,
//! and the validation of every received command ([`parse_command`]).

use serde::{Deserialize, Serialize};

mod command;
mod event;
mod validate;

pub use command::Command;
pub use event::{Device, MAXIMUM_FOUND, MAXIMUM_NAME, MAXIMUM_PASSKEY, Nearby, Out, Profile};
pub use validate::{MAXIMUM_OLDER, MAXIMUM_QUERY, MAXIMUM_TEXT, dial_number, parse_command, validate_send};

/// Position in the history, newest first: the following page starts strictly before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// MAP timestamp.
    #[serde(rename = "ts")]
    pub timestamp: String,
    /// Row identifier, breaks ties between items with the same timestamp.
    pub id: i64,
}

impl Cursor {
    /// Just after everything dated `timestamp`: a page from it includes the items with that timestamp.
    #[must_use]
    pub fn after(timestamp: &str) -> Self {
        Self { timestamp: timestamp.to_owned(), id: i64::MAX }
    }

    fn is_valid(&self) -> bool {
        crate::core::support::timestamp::is_valid(&self.timestamp) && self.id >= 0
    }
}

/// Per-conversation flags; both off: nothing is recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationFlags {
    /// No notification for its SMS (calls still ring).
    #[serde(default)]
    pub muted: bool,
    /// Listed apart, until the next incoming SMS.
    #[serde(default)]
    pub archived: bool,
}

/// SMS of the history found by [`Command::Search`] or loaded by [`Command::Older`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub id: i64,
    /// Conversation key (see [`crate::model::numbering::key`]).
    pub key: String,
    pub number: String,
    /// MAP timestamp.
    pub timestamp: String,
    pub text: String,
    pub outgoing: bool,
}

impl Hit {
    /// Where the page after this item starts.
    #[must_use]
    pub fn cursor(&self) -> Cursor {
        Cursor { timestamp: self.timestamp.clone(), id: self.id }
    }
}

/// Results per [`Out::Hits`] page.
pub const HITS_PAGE: usize = 100;

/// Item of a conversation (SMS or call line), designated for a deletion.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    /// MAP timestamp of the item.
    pub timestamp: String,
    /// SMS text (empty for a call).
    pub text: String,
    pub outgoing: bool,
    #[serde(default)]
    pub call: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    In,
    Out,
    Missed,
}

impl CallKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
            Self::Missed => "missed",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "in" => Some(Self::In),
            "out" => Some(Self::Out),
            "missed" => Some(Self::Missed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::address::BluetoothAddress;
    use crate::model::call::HandsFreeEvent;
    use crate::model::protocol::command::Command;
    use crate::model::protocol::event::{Device, Nearby, Out, Profile};
    use crate::model::protocol::validate::parse_command;
    use crate::model::settings::Settings;
    use crate::model::sms::{Folder, Sms};

    use super::*;

    #[test]
    fn conversation_flags_round_trip() {
        let command = parse_command(r#"{"cmd":"conv_flags","key":"600000001","muted":true}"#).ok();
        assert_eq!(command, Some(Command::ConversationFlags { key: "600000001".into(), flags: ConversationFlags { muted: true, archived: false } }));
        assert!(parse_command(r#"{"cmd":"conv_flags","key":"","archived":true}"#).is_err());
        assert!(parse_command(&format!(r#"{{"cmd":"conv_flags","key":"{}"}}"#, "1".repeat(65))).is_err());
        let event = Out::Conversation { key: "600000001".into(), flags: ConversationFlags { muted: false, archived: true } };
        let back: Out = serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
        assert!(matches!(back, Out::Conversation { flags: ConversationFlags { archived: true, muted: false }, .. }));
    }

    /// One value of every command and published event, with its exact JSON: the wire format between
    /// the daemon and its clients must not change when these types move.
    fn wire_samples() -> (Vec<Command>, Vec<Out>) {
        use crate::model::call::Indicator;
        let address: BluetoothAddress = "AA:BB:CC:DD:EE:FF".parse().unwrap();
        let settings = Settings { quick_replies: vec!["r".into()], ..Settings::default() };
        let cursor = Cursor { timestamp: "20261015T100000".into(), id: 7 };
        let item = Item { timestamp: "20261015T100000".into(), text: "t".into(), outgoing: true, call: false };
        let flags = ConversationFlags { muted: true, archived: false };
        let hit = Hit { id: 7, key: "612345678".into(), number: "+33612345678".into(), timestamp: "20261015T100000".into(), text: "t".into(), outgoing: false };
        let sms = Sms { handle: "h".into(), sender: "s".into(), address: "+331".into(), timestamp: "20261015T100000".into(), read: true, text: "t".into(), kind: "sms-gsm".into(), recipient: "r".into(), recipient_address: "+332".into(), size: 9 };
        let commands = vec![
            Command::Send { to: "+331".into(), text: "t".into() },
            Command::Answer,
            Command::Hangup,
            Command::Reject,
            Command::HoldAnswer,
            Command::Swap,
            Command::Dial { number: "+331".into() },
            Command::Mute,
            Command::MarkRead { key: "k".into(), until: "20261015T100000".into() },
            Command::Delete { key: "k".into(), item: Some(item.clone()) },
            Command::Delete { key: "k".into(), item: None },
            Command::Settings { settings: settings.clone() },
            Command::Reconnect,
            Command::SetDevice { address: address.clone() },
            Command::PurgeHidden,
            Command::ClearHistory,
            Command::Open { number: Some("+331".into()) },
            Command::Window,
            Command::Powered { on: true },
            Command::Discover { on: false },
            Command::Pair { address: address.clone() },
            Command::Confirm { ok: true },
            Command::Connect { address: address.clone() },
            Command::Forget { address: address.clone() },
            Command::Search { query: "q".into(), before: Some(cursor.clone()) },
            Command::Older { key: "k".into(), before: cursor.clone(), limit: 5 },
            Command::ConversationFlags { key: "k".into(), flags },
            Command::Export { key: Some("k".into()) },
            Command::Quit,
        ];
        let outs = vec![
            Out::Sms { sms, folder: Folder::Inbox, new: true },
            Out::Sent { to: "+331".into(), text: "t".into(), ok: false, error: Some("e".into()), timestamp: "20261015T100000".into() },
            Out::Sent { to: "+331".into(), text: "t".into(), ok: true, error: None, timestamp: "20261015T100000".into() },
            Out::Call(HandsFreeEvent::Connected),
            Out::Call(HandsFreeEvent::Disconnected),
            Out::Call(HandsFreeEvent::ServiceLevelConnectionReady),
            Out::Call(HandsFreeEvent::Ring),
            Out::Call(HandsFreeEvent::Clip { number: "+331".into() }),
            Out::Call(HandsFreeEvent::Indicator { name: Indicator::CallSetup, value: 1 }),
            Out::Call(HandsFreeEvent::Indicator { name: Indicator::Other("x".into()), value: 2 }),
            Out::Call(HandsFreeEvent::IncomingCall),
            Out::Call(HandsFreeEvent::Lines { hold: true, held: Some("+331".into()), waiting: None }),
            Out::Call(HandsFreeEvent::Error),
            Out::CallLog { number: "+331".into(), timestamp: "20261015T100000".into(), kind: CallKind::Missed, seconds: 3, read: true },
            Out::Contacts { names: vec![("+331".into(), "Bob".into())] },
            Out::Muted { on: true },
            Out::Read { key: "k".into(), until: "20261015T100000".into() },
            Out::Deleted { key: "k".into(), item: Some(item) },
            Out::Status { link: Profile::Pbap, up: false },
            Out::Battery { percent: Some(80) },
            Out::Open { number: None },
            Out::Settings { settings, langs: vec!["fr".into()], devices: vec![Device { address: address.clone(), name: "n".into(), connected: true }], device: Some(address.clone()), home: Some("fr".into()), auto: None },
            Out::Cleared,
            Out::Info { message: "i".into() },
            Out::Error { message: "e".into() },
            Out::Adapter { present: true, powered: false, discovering: true },
            Out::Found { devices: vec![Nearby { address: address.clone(), name: "n".into(), paired: false, connected: false, phone: true }] },
            Out::Confirm { address: address.clone(), passkey: 123_456 },
            Out::Paired { address, ok: true, error: None },
            Out::Hits { query: "q".into(), items: vec![hit.clone()], next: Some(cursor) },
            Out::Older { key: "k".into(), items: vec![hit], next: None },
            Out::Conversation { key: "k".into(), flags },
            Out::Exported { path: "/tmp/x.json".into() },
            Out::ExportFailed { message: "x".into() },
        ];
        (commands, outs)
    }

    #[test]
    fn wire_format() {
        let (commands, outs) = wire_samples();
        let got: Vec<String> = commands.iter().map(|command| serde_json::to_string(command).unwrap()).chain(outs.iter().map(|event| serde_json::to_string(event).unwrap())).collect();
        assert_eq!(got, WIRE);
        // Decoding gives the value back (`size` is never sent: it comes back at 0).
        for (command, line) in commands.iter().zip(WIRE) {
            assert_eq!(&serde_json::from_str::<Command>(line).unwrap(), command, "{line}");
        }
        for (event, line) in outs.iter().zip(WIRE.iter().skip(commands.len())) {
            let mut event = event.clone();
            if let Out::Sms { sms, .. } = &mut event {
                sms.size = 0;
            }
            assert_eq!(serde_json::from_str::<Out>(line).unwrap(), event, "{line}");
        }
    }

    /// Exact lines of [`wire_samples`], taken from the code before the protocol types moved out of `engine`.
    const WIRE: &[&str] = &[
        r#"{"cmd":"send","to":"+331","text":"t"}"#,
        r#"{"cmd":"answer"}"#,
        r#"{"cmd":"hangup"}"#,
        r#"{"cmd":"reject"}"#,
        r#"{"cmd":"hold_answer"}"#,
        r#"{"cmd":"swap"}"#,
        r#"{"cmd":"dial","number":"+331"}"#,
        r#"{"cmd":"mute"}"#,
        r#"{"cmd":"mark_read","key":"k","until":"20261015T100000"}"#,
        r#"{"cmd":"delete","key":"k","item":{"timestamp":"20261015T100000","text":"t","outgoing":true,"call":false}}"#,
        r#"{"cmd":"delete","key":"k","item":null}"#,
        r#"{"cmd":"settings","settings":{"lang":null,"notify_sms":true,"notify_calls":true,"hide_preview":false,"retention_days":null,"text_size":"normal","auto_connect":true,"country":null,"quick_replies":["r"],"link_previews":false,"rev":0}}"#,
        r#"{"cmd":"reconnect"}"#,
        r#"{"cmd":"set_device","addr":"AA:BB:CC:DD:EE:FF"}"#,
        r#"{"cmd":"purge_hidden"}"#,
        r#"{"cmd":"clear_history"}"#,
        r#"{"cmd":"open","number":"+331"}"#,
        r#"{"cmd":"window"}"#,
        r#"{"cmd":"powered","on":true}"#,
        r#"{"cmd":"discover","on":false}"#,
        r#"{"cmd":"pair","addr":"AA:BB:CC:DD:EE:FF"}"#,
        r#"{"cmd":"confirm","ok":true}"#,
        r#"{"cmd":"connect","addr":"AA:BB:CC:DD:EE:FF"}"#,
        r#"{"cmd":"forget","addr":"AA:BB:CC:DD:EE:FF"}"#,
        r#"{"cmd":"search","query":"q","before":{"ts":"20261015T100000","id":7}}"#,
        r#"{"cmd":"older","key":"k","before":{"ts":"20261015T100000","id":7},"limit":5}"#,
        r#"{"cmd":"conv_flags","key":"k","muted":true,"archived":false}"#,
        r#"{"cmd":"export","key":"k"}"#,
        r#"{"cmd":"quit"}"#,
        r#"{"event":"sms","handle":"h","sender":"s","address":"+331","timestamp":"20261015T100000","read":true,"text":"t","kind":"sms-gsm","recipient":"r","recipient_address":"+332","folder":"inbox","new":true}"#,
        r#"{"event":"sent","to":"+331","text":"t","ok":false,"error":"e","timestamp":"20261015T100000"}"#,
        r#"{"event":"sent","to":"+331","text":"t","ok":true,"timestamp":"20261015T100000"}"#,
        r#"{"event":"call","type":"connected"}"#,
        r#"{"event":"call","type":"disconnected"}"#,
        r#"{"event":"call","type":"slc_ready"}"#,
        r#"{"event":"call","type":"ring"}"#,
        r#"{"event":"call","type":"clip","number":"+331"}"#,
        r#"{"event":"call","type":"indicator","name":"callsetup","value":1}"#,
        r#"{"event":"call","type":"indicator","name":"x","value":2}"#,
        r#"{"event":"call","type":"incoming_call"}"#,
        r#"{"event":"call","type":"lines","hold":true,"held":"+331","waiting":null}"#,
        r#"{"event":"call","type":"error"}"#,
        r#"{"event":"call_log","number":"+331","timestamp":"20261015T100000","kind":"missed","secs":3,"read":true}"#,
        r#"{"event":"contacts","names":[["+331","Bob"]]}"#,
        r#"{"event":"muted","on":true}"#,
        r#"{"event":"read","key":"k","until":"20261015T100000"}"#,
        r#"{"event":"deleted","key":"k","item":{"timestamp":"20261015T100000","text":"t","outgoing":true,"call":false}}"#,
        r#"{"event":"status","link":"pbap","up":false}"#,
        r#"{"event":"battery","percent":80}"#,
        r#"{"event":"open","number":null}"#,
        r#"{"event":"settings","settings":{"lang":null,"notify_sms":true,"notify_calls":true,"hide_preview":false,"retention_days":null,"text_size":"normal","auto_connect":true,"country":null,"quick_replies":["r"],"link_previews":false,"rev":0},"langs":["fr"],"devices":[{"addr":"AA:BB:CC:DD:EE:FF","name":"n","connected":true}],"device":"AA:BB:CC:DD:EE:FF","home":"fr","auto":null}"#,
        r#"{"event":"cleared"}"#,
        r#"{"event":"info","msg":"i"}"#,
        r#"{"event":"error","msg":"e"}"#,
        r#"{"event":"adapter","present":true,"powered":false,"discovering":true}"#,
        r#"{"event":"found","devices":[{"addr":"AA:BB:CC:DD:EE:FF","name":"n","paired":false,"connected":false,"phone":true}]}"#,
        r#"{"event":"confirm","addr":"AA:BB:CC:DD:EE:FF","passkey":123456}"#,
        r#"{"event":"paired","addr":"AA:BB:CC:DD:EE:FF","ok":true}"#,
        r#"{"event":"hits","query":"q","items":[{"id":7,"key":"612345678","number":"+33612345678","timestamp":"20261015T100000","text":"t","outgoing":false}],"next":{"ts":"20261015T100000","id":7}}"#,
        r#"{"event":"older","key":"k","items":[{"id":7,"key":"612345678","number":"+33612345678","timestamp":"20261015T100000","text":"t","outgoing":false}],"next":null}"#,
        r#"{"event":"conv","key":"k","muted":true,"archived":false}"#,
        r#"{"event":"exported","path":"/tmp/x.json"}"#,
        r#"{"event":"export_failed","msg":"x"}"#,
    ];
}
