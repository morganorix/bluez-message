//! Settings, Bluetooth adapter and pairing as reported by the daemon.

use crate::model::address::BluetoothAddress;
use crate::model::numbering::Id;
use crate::model::protocol::{Command, Device, Nearby};
use crate::model::settings::Settings;

/// Settings as the daemon publishes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedSettings {
    pub settings: Settings,
    pub langs: Vec<String>,
    pub devices: Vec<Device>,
    /// `None`: none configured yet (setup mode).
    pub device: Option<BluetoothAddress>,
    /// Country numbers are read with.
    pub home: Option<Id>,
    /// Country chosen without a setting ("Automatic").
    pub auto: Option<Id>,
}

/// Bluetooth adapter as the daemon publishes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adapter {
    pub present: bool,
    pub powered: bool,
    pub discovering: bool,
}

/// Adapter and pairing, read by the setup wizard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pairing {
    /// `None`: not received yet.
    pub adapter: Option<Adapter>,
    /// Devices seen by the last search.
    pub found: Vec<Nearby>,
    /// Passkey awaiting confirmation.
    pub confirm: Option<(BluetoothAddress, u32)>,
    /// Result of the last pairing: `Err` holds the daemon's reason.
    pub paired: Option<(BluetoothAddress, Result<(), String>)>,
}

impl Pairing {
    /// Command sent: a new pairing forgets the previous result, an answer withdraws the question
    /// (neither can then be shown stale nor sent twice).
    pub fn sent(&mut self, command: &Command) {
        match command {
            Command::Pair { .. } => self.paired = None,
            Command::Confirm { .. } => self.confirm = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::address::BluetoothAddress;
    use crate::model::protocol::{Command, Out};
    use crate::model::state::State;

    use super::*;

    #[test]
    fn pairing_follows_the_daemon() {
        let address: BluetoothAddress = "00:11:22:33:44:55".parse().unwrap();
        let mut state = State::default();
        drop(state.apply(Out::Adapter { present: true, powered: false, discovering: false }));
        assert_eq!(state.pairing.adapter, Some(Adapter { present: true, powered: false, discovering: false }));
        drop(state.apply(Out::Confirm { address: address.clone(), passkey: 42 }));
        assert_eq!(state.pairing.confirm, Some((address.clone(), 42)));
        // The end of the pairing withdraws the confirmation.
        drop(state.apply(Out::Paired { address: address.clone(), ok: false, error: Some("rejected".into()) }));
        assert_eq!(state.pairing.confirm, None);
        assert_eq!(state.pairing.paired, Some((address.clone(), Err("rejected".into()))));
        // Retrying forgets the failure; answering withdraws the question.
        state.pairing.sent(&Command::Pair { address: address.clone() });
        assert_eq!(state.pairing.paired, None);
        drop(state.apply(Out::Confirm { address, passkey: 42 }));
        state.pairing.sent(&Command::Confirm { ok: true });
        assert_eq!(state.pairing.confirm, None);
    }
}
