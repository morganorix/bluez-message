//! Logging shared by the binaries: `info` level by default (no number, name, text or
//! address), `BLUEZ_MESSAGE_LOG=debug` for diagnostics. Bluetooth addresses are masked when
//! written, including in D-Bus errors (`/org/bluez/hci0/dev_AA_BB_…`).

use std::io::{self, Write};
use tracing::level_filters::LevelFilter;

/// Level environment variable (`off`, `error`, `warn`, `info`, `debug`, `trace`).
pub const ENV: &str = "BLUEZ_MESSAGE_LOG";

/// Requested level; `Err` if the value is unreadable (falls back to `info`).
fn level(raw: Option<&str>) -> Result<LevelFilter, ()> {
    raw.map_or(Ok(LevelFilter::INFO), |value| value.trim().parse().map_err(|_| ()))
}

/// Last 4 characters only (`****5601`): numbers and invalid input in logs and errors; nothing of a
/// value of 8 characters or less (short number, code), which the tail would give away.
#[must_use]
pub fn mask(value: &str) -> String {
    if value.chars().count() <= 8 {
        return "****".into();
    }
    let tail: String = value.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("****{tail}")
}

/// Replaces each `AA:BB:CC:DD:EE:FF` or `AA_BB_CC_DD_EE_FF` address with `XX…`, same separator.
fn redact(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(sep) = mac_at(bytes, i) {
            out.push_str(&["XX"; 6].join(&char::from(sep).to_string()));
            i += 17;
        } else {
            let ch = text.get(i..).and_then(|rest| rest.chars().next()).unwrap_or_default();
            out.push(ch);
            i += ch.len_utf8().max(1);
        }
    }
    out
}

/// Separator of the address starting at `i`, if `b[i..i+17]` is one (bounded by non-hex characters).
fn mac_at(bytes: &[u8], i: usize) -> Option<u8> {
    let window = bytes.get(i..i + 17)?;
    let sep = *window.get(2)?;
    let hex_before = i.checked_sub(1).and_then(|position| bytes.get(position)).is_some_and(u8::is_ascii_hexdigit);
    if !(sep == b':' || sep == b'_') || hex_before || bytes.get(i + 17).is_some_and(u8::is_ascii_hexdigit) {
        return None;
    }
    window.chunks(3)
        .all(|group| group.first().is_some_and(u8::is_ascii_hexdigit) && group.get(1).is_some_and(u8::is_ascii_hexdigit) && group.get(2).is_none_or(|&x| x == sep))
        .then_some(sep)
}

/// stderr, addresses masked. A writer is created per event and buffers it whole, written on
/// drop: an address split across two `write` calls is still masked.
#[derive(Default)]
struct Redacted(Vec<u8>);

impl Write for Redacted {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Redacted {
    fn drop(&mut self) {
        // Nowhere to report a stderr failure.
        let _ = io::stderr().write_all(redact(&String::from_utf8_lossy(&self.0)).as_bytes());
    }
}

/// Installs the `tracing` subscriber on stderr (systemd journal for the daemon).
pub fn initialize() {
    let raw = std::env::var(ENV).ok();
    let lvl = level(raw.as_deref());
    let _ = tracing_subscriber::fmt().with_writer(Redacted::default).with_max_level(lvl.unwrap_or(LevelFilter::INFO)).try_init();
    if lvl.is_err() {
        tracing::warn!("{ENV}: unreadable value, using info");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_masks_addresses_between_multibyte_characters() {
        assert_eq!(redact("é AA:BB:CC:DD:EE:FF 😀"), "é XX:XX:XX:XX:XX:XX 😀");
        assert_eq!(redact("😀AA_BB_CC_DD_EE_FFé"), "😀XX_XX_XX_XX_XX_XXé");
        // Bounded by a hex digit: not an address.
        assert_eq!(redact("0AA:BB:CC:DD:EE:FF"), "0AA:BB:CC:DD:EE:FF");
    }

    #[test]
    fn info_by_default() {
        assert_eq!(level(None), Ok(LevelFilter::INFO));
        assert_eq!(level(Some("verbose")), Err(()));
        assert_eq!(level(Some(" debug ")), Ok(LevelFilter::DEBUG));
        assert_eq!(level(Some("warn")), Ok(LevelFilter::WARN));
    }

    #[test]
    fn addresses_are_masked() {
        assert_eq!(redact("Unknown object '/org/bluez/hci0/dev_AA_BB_CC_DD_EE_0F'"), "Unknown object '/org/bluez/hci0/dev_XX_XX_XX_XX_XX_XX'");
        assert_eq!(redact("device aa:bb:cc:dd:ee:ff gone, é"), "device XX:XX:XX:XX:XX:XX gone, é");
        assert_eq!(redact("0AA:BB:CC:DD:EE:FF"), "0AA:BB:CC:DD:EE:FF");
        assert_eq!(redact("10:11:53.727115Z"), "10:11:53.727115Z");
    }
}
