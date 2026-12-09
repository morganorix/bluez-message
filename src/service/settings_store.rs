//! Reading and writing of the app settings ([`Settings`]) in `~/.config/bluez-message/settings.json`.

use std::path::PathBuf;

use crate::model::settings::Settings;

fn path() -> Option<PathBuf> {
    crate::core::paths::config_dir().map(|d| d.join("bluez-message/settings.json"))
}

/// Saved settings; absent or invalid: defaults (warning in the log).
#[must_use]
pub fn load() -> Settings {
    let Some(p) = path() else { return Settings::default() };
    let raw = match std::fs::read_to_string(&p) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
        Err(e) => {
            tracing::warn!(path = %p.display(), "settings unreadable: {e}");
            return Settings::default();
        }
    };
    match serde_json::from_str::<Settings>(&raw).map_err(|e| e.to_string()).and_then(|s| s.validate().map(|()| s).map_err(|e| e.to_string())) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(path = %p.display(), "settings ignored: {e}");
            Settings::default()
        }
    }
}

/// Atomic write (temporary file 0600 then rename).
///
/// # Errors
/// `HOME` missing or write impossible.
pub fn save(settings: &Settings) -> std::io::Result<()> {
    let p = path().ok_or_else(|| std::io::Error::other("HOME not set"))?;
    let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    crate::core::config::write_private(&p, json.as_bytes())
}
