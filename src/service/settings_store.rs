//! Reading and writing of the app settings ([`Settings`]) in `~/.config/bluez-message/settings.json`.

use std::path::PathBuf;

use crate::model::settings::Settings;

fn path() -> Option<PathBuf> {
    crate::core::paths::config_directory().map(|directory| directory.join("bluez-message/settings.json"))
}

/// Saved settings; absent or invalid: defaults (warning in the log).
#[must_use]
pub fn load() -> Settings {
    let Some(file) = path() else { return Settings::default() };
    let raw = match std::fs::read_to_string(&file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        Err(error) => {
            tracing::warn!(path = %file.display(), "settings unreadable: {error}");
            return Settings::default();
        }
    };
    match serde_json::from_str::<Settings>(&raw).map_err(|error| error.to_string()).and_then(|settings| settings.validate().map(|()| settings).map_err(|error| error.to_string())) {
        Ok(settings) => settings,
        Err(error) => {
            tracing::warn!(path = %file.display(), "settings ignored: {error}");
            Settings::default()
        }
    }
}

/// Atomic write (temporary file 0600 then rename).
///
/// # Errors
/// `HOME` missing or write impossible.
pub fn save(settings: &Settings) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME not set"))?;
    let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    crate::core::config::write_private(&path, json.as_bytes())
}
