//! iPhone address saved in `~/.config/bluez-message/device`: read at startup, written when another
//! iPhone is chosen.

use crate::core::config::write_private;
use crate::core::error::Error;
use crate::core::paths::config_directory;
use crate::model::address::BluetoothAddress;

/// Address given as argument, otherwise read from `~/.config/bluez-message/device`; validated.
/// `None`: no device configured yet (missing file).
///
/// # Errors
/// `HOME` missing, unreadable file or invalid address.
pub fn resolve_address(argument: Option<BluetoothAddress>) -> crate::core::error::Result<Option<BluetoothAddress>> {
    if argument.is_some() {
        return Ok(argument);
    }
    let path = config_directory().ok_or(Error::NoHome)?.join("bluez-message/device");
    match std::fs::read_to_string(&path) {
        Ok(raw) => raw.trim().parse().map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Saves the iPhone address to `~/.config/bluez-message/device` (atomic write, 0600).
///
/// # Errors
/// `HOME` missing or write impossible.
pub fn write_device(address: &BluetoothAddress) -> std::io::Result<()> {
    let directory = config_directory().ok_or_else(|| std::io::Error::other("HOME not set"))?.join("bluez-message");
    write_private(&directory.join("device"), format!("{address}\n").as_bytes())
}
