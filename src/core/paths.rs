//! XDG base directories (configuration, data), without any other dependency: `i18n` reads its
//! settings through them without depending on `config`.

use std::path::PathBuf;

/// XDG `var` directory if absolute, otherwise `~/{fallback}`; a relative or empty `HOME` is
/// refused (the data would land in the working directory).
fn xdg_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from).filter(|home| home.is_absolute()).map(|home| home.join(fallback)))
}

/// `$XDG_CONFIG_HOME` or `~/.config`.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_STATE_HOME` or `~/.local/state`.
#[must_use]
pub fn state_dir() -> Option<PathBuf> {
    xdg_dir("XDG_STATE_HOME", ".local/state")
}

/// `$XDG_DATA_HOME` or `~/.local/share`.
#[must_use]
pub fn data_dir() -> Option<PathBuf> {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}
