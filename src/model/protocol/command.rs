//! Commands sent by the clients to the daemon.

use serde::{Deserialize, Serialize};

use crate::model::address::BluetoothAddress;
use crate::model::settings::Settings;

use super::{ConversationFlags, Cursor, Item};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Send { to: String, text: String },
    Answer,
    Hangup,
    /// Rejects the ringing call or the second call.
    Reject,
    /// Puts the current call on hold and takes the second one.
    HoldAnswer,
    /// Switches between the current call and the one on hold.
    Swap,
    /// Dials a number from the iPhone.
    Dial { number: String },
    /// Mutes or unmutes the PC microphone: handled by the daemon, not by the engine.
    Mute,
    /// Conversation read up to `until` (MAP timestamp): recorded by the daemon, not by the engine.
    MarkRead { key: String, until: String },
    /// Removes an item (`item`) or the whole conversation from the local history: handled by the daemon.
    Delete { key: String, item: Option<Item> },
    /// App settings: handled by the daemon.
    Settings { settings: Settings },
    /// Restarts the iPhone's Bluetooth link (Disconnect + Connect): handled by the daemon.
    Reconnect,
    /// Switches iPhone (paired device): the daemon stores the address and restarts.
    SetDevice { #[serde(rename = "addr")] address: BluetoothAddress },
    /// Permanently erases the SMS deleted from the app: handled by the daemon.
    PurgeHidden,
    /// Clears the local history: handled by the daemon.
    ClearHistory,
    /// Brings the window forward (started if closed), on the conversation with `number` if any: handled by the daemon.
    Open {
        #[serde(default)]
        number: Option<String>,
    },
    /// Sent by the main window once connected: it receives [`Out::Open`](crate::model::protocol::Out::Open) from then on. Handled by the daemon.
    Window,
    /// Powers the Bluetooth adapter on or off: handled by the daemon (setup).
    Powered { on: bool },
    /// Starts or stops the search for nearby devices: handled by the daemon (setup).
    Discover { on: bool },
    /// Pairs a device (then trusts and connects it): handled by the daemon (setup).
    Pair { #[serde(rename = "addr")] address: BluetoothAddress },
    /// Answer to the pending passkey confirmation ([`Out::Confirm`](crate::model::protocol::Out::Confirm)): handled by the daemon (setup).
    Confirm { ok: bool },
    /// Connects a paired device: handled by the daemon (setup).
    Connect { #[serde(rename = "addr")] address: BluetoothAddress },
    /// Removes a paired device from BlueZ (not the one in use): handled by the daemon.
    Forget { #[serde(rename = "addr")] address: BluetoothAddress },
    /// Searches the SMS of the history (accents and case ignored), newest first, page after `before`:
    /// handled by the daemon, answered to the requester only ([`Out::Hits`](crate::model::protocol::Out::Hits)).
    Search {
        query: String,
        #[serde(default)]
        before: Option<Cursor>,
    },
    /// SMS of conversation `key` older than `before`, at most `limit` ([`MAXIMUM_OLDER`](crate::model::protocol::MAXIMUM_OLDER)): handled by the daemon,
    /// answered to the requester only ([`Out::Older`](crate::model::protocol::Out::Older)).
    Older { key: String, before: Cursor, limit: u32 },
    /// Mute (no notification) or archive conversation `key`: handled by the daemon, published as [`Out::Conversation`](crate::model::protocol::Out::Conversation).
    #[serde(rename = "conv_flags")]
    ConversationFlags { key: String, #[serde(flatten)] flags: ConversationFlags },
    /// Writes the history (conversation `key`, or all of it) to a JSON file of the download folder:
    /// handled by the daemon, answered to the requester only ([`Out::Exported`](crate::model::protocol::Out::Exported)).
    Export {
        #[serde(default)]
        key: Option<String>,
    },
    Quit,
}

impl Command {
    /// Command for the adapter and pairing (`setup::Setup`), available without a configured device.
    #[must_use]
    pub fn is_setup(&self) -> bool {
        matches!(self, Self::Powered { .. } | Self::Discover { .. } | Self::Pair { .. } | Self::Confirm { .. } | Self::Connect { .. })
    }
}
