//! Hands-free events (HFP) published to the clients, and the phone indicators they carry.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HandsFreeEvent {
    Connected,
    Disconnected,
    #[serde(rename = "slc_ready")]
    ServiceLevelConnectionReady,
    Ring,
    Clip { number: String },
    Indicator { name: Indicator, value: u8 },
    IncomingCall,
    /// Secondary calls (Telephony only): `hold` if the main call is itself on hold;
    /// `held` another call put on hold, `waiting` a second ringing call (empty number if hidden).
    Lines { hold: bool, held: Option<String>, waiting: Option<String> },
    Error,
}

/// `+CIND`/`+CIEV` indicator; serialised under its HFP name (`call`, `callsetup`…), unknown name kept as is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Indicator {
    Service,
    Call,
    CallSetup,
    CallHeld,
    Signal,
    Roam,
    BattChg,
    Other(String),
}

impl Indicator {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Service => "service",
            Self::Call => "call",
            Self::CallSetup => "callsetup",
            Self::CallHeld => "callheld",
            Self::Signal => "signal",
            Self::Roam => "roam",
            Self::BattChg => "battchg",
            Self::Other(name) => name,
        }
    }
}

impl From<&str> for Indicator {
    fn from(name: &str) -> Self {
        match name {
            "service" => Self::Service,
            "call" => Self::Call,
            "callsetup" => Self::CallSetup,
            "callheld" => Self::CallHeld,
            "signal" => Self::Signal,
            "roam" => Self::Roam,
            "battchg" => Self::BattChg,
            _ => Self::Other(name.to_owned()),
        }
    }
}

impl From<String> for Indicator {
    fn from(name: String) -> Self {
        Self::from(name.as_str())
    }
}

impl From<Indicator> for String {
    fn from(i: Indicator) -> Self {
        match i {
            Indicator::Other(name) => name,
            i => i.as_str().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicator_names_round_trip() {
        for name in ["service", "call", "callsetup", "callheld", "signal", "roam", "battchg", "call_setup"] {
            let indicator = Indicator::from(name);
            assert_eq!(indicator.as_str(), name);
            assert_eq!(serde_json::to_string(&indicator).unwrap(), format!("\"{name}\""));
        }
        assert_eq!(Indicator::from("callheld"), Indicator::CallHeld);
        let event: HandsFreeEvent = serde_json::from_str(r#"{"type":"indicator","name":"call","value":1}"#).unwrap();
        assert_eq!(event, HandsFreeEvent::Indicator { name: Indicator::Call, value: 1 });
    }
}
