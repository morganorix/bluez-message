//! Settings, Bluetooth adapter and pairing as reported by the daemon.

use crate::model::address::BtAddr;
use crate::model::numbering::Id;
use crate::model::protocol::{Cmd, Device, Nearby};
use crate::model::settings::Settings;

/// Settings as the daemon publishes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    pub settings: Settings,
    pub langs: Vec<String>,
    pub devices: Vec<Device>,
    /// `None`: none configured yet (setup mode).
    pub device: Option<BtAddr>,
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
    pub confirm: Option<(BtAddr, u32)>,
    /// Result of the last pairing: `Err` holds the daemon's reason.
    pub paired: Option<(BtAddr, Result<(), String>)>,
}

impl Pairing {
    /// Command sent: a new pairing forgets the previous result, an answer withdraws the question
    /// (neither can then be shown stale nor sent twice).
    pub fn sent(&mut self, cmd: &Cmd) {
        match cmd {
            Cmd::Pair { .. } => self.paired = None,
            Cmd::Confirm { .. } => self.confirm = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::address::BtAddr;
    use crate::model::protocol::{Cmd, Out};
    use crate::model::state::State;

    use super::*;

    #[test]
    fn pairing_follows_the_daemon() {
        let addr: BtAddr = "00:11:22:33:44:55".parse().unwrap();
        let mut st = State::default();
        drop(st.apply(Out::Adapter { present: true, powered: false, discovering: false }));
        assert_eq!(st.pairing.adapter, Some(Adapter { present: true, powered: false, discovering: false }));
        drop(st.apply(Out::Confirm { addr: addr.clone(), passkey: 42 }));
        assert_eq!(st.pairing.confirm, Some((addr.clone(), 42)));
        // The end of the pairing withdraws the confirmation.
        drop(st.apply(Out::Paired { addr: addr.clone(), ok: false, error: Some("rejected".into()) }));
        assert_eq!(st.pairing.confirm, None);
        assert_eq!(st.pairing.paired, Some((addr.clone(), Err("rejected".into()))));
        // Retrying forgets the failure; answering withdraws the question.
        st.pairing.sent(&Cmd::Pair { addr: addr.clone() });
        assert_eq!(st.pairing.paired, None);
        drop(st.apply(Out::Confirm { addr, passkey: 42 }));
        st.pairing.sent(&Cmd::Confirm { ok: true });
        assert_eq!(st.pairing.confirm, None);
    }
}
