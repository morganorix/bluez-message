//! Validated Bluetooth address (`AA:BB:CC:DD:EE:FF`, uppercase).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::core::error::Error;

/// Bluetooth adapter used.
pub(crate) const ADAPTER: &str = "/org/bluez/hci0";

/// Bluetooth address: six hexadecimal bytes separated by `:`, normalised to uppercase (BlueZ form).
/// Serialised as a string; an invalid address is rejected as soon as it is read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BluetoothAddress(String);

impl BluetoothAddress {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Device's D-Bus node (`dev_AA_BB_…`).
    #[must_use]
    pub fn node(&self) -> String {
        format!("dev_{}", self.0.replace(':', "_"))
    }

    /// Full D-Bus path of the device on the adapter.
    #[must_use]
    pub fn path(&self) -> String {
        format!("{}/{}", ADAPTER, self.node())
    }
}

impl FromStr for BluetoothAddress {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let ok = text.len() == 17
            && text.split(':').count() == 6
            && text.split(':').all(|octet| octet.len() == 2 && octet.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if ok { Ok(Self(text.to_ascii_uppercase())) } else { Err(Error::InvalidAddress(text.to_owned())) }
    }
}

impl TryFrom<String> for BluetoothAddress {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        text.parse()
    }
}

impl From<BluetoothAddress> for String {
    fn from(address: BluetoothAddress) -> Self {
        address.0
    }
}

impl AsRef<str> for BluetoothAddress {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BluetoothAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        assert!("AA:BB:CC:DD:00:70".parse::<BluetoothAddress>().is_ok());
        assert!("AA:BB:CC:DD:00".parse::<BluetoothAddress>().is_err());
        assert!("zz:A9:B7:AC:00:70".parse::<BluetoothAddress>().is_err());
        assert!("AA:BB:CC:DD:0070".parse::<BluetoothAddress>().is_err());
    }

    #[test]
    fn normalized() {
        let address: BluetoothAddress = "aa:bb:cc:dd:00:7f".parse().unwrap();
        assert_eq!(address.as_str(), "AA:BB:CC:DD:00:7F");
        assert_eq!(address.node(), "dev_AA_BB_CC_DD_00_7F");
        assert_eq!(address.path(), "/org/bluez/hci0/dev_AA_BB_CC_DD_00_7F");
    }

    #[test]
    fn serde_round_trip() {
        let address: BluetoothAddress = serde_json::from_str(r#""aa:bb:cc:dd:00:70""#).unwrap();
        assert_eq!(serde_json::to_string(&address).unwrap(), r#""AA:BB:CC:DD:00:70""#);
        assert!(serde_json::from_str::<BluetoothAddress>(r#""nope""#).is_err());
    }
}
