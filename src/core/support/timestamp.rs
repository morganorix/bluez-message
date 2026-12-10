//! MAP timestamps (`YYYYMMDDThhmmss`, local time): production, validation and conversion.

/// Local time in MAP format, to place a sent message in the thread.
#[must_use]
pub fn now() -> String {
    ago(0)
}

/// Local time `seconds` seconds ago, in MAP format.
#[must_use]
pub fn ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    let at = libc::time_t::try_from(now.saturating_sub(seconds)).unwrap_or(libc::time_t::MAX);
    // SAFETY: `tm` is a local zero-initialised buffer; localtime_r is reentrant and only writes into `tm`.
    let (tm, ok) = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let ok = !libc::localtime_r(&raw const at, &raw mut tm).is_null();
        (tm, ok)
    };
    // Out-of-range time (never in practice): the epoch, still a valid stamp.
    if !ok {
        return "19700101T000000".to_owned();
    }
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// MAP timestamp `YYYYMMDDThhmmss`, optionally followed by a time zone (`Z`, `+hhmm`).
#[must_use]
pub fn is_valid(timestamp: &str) -> bool {
    let bytes = timestamp.as_bytes();
    bytes.len() >= 15
        && bytes.len() <= 20
        && bytes.get(8) == Some(&b'T')
        && bytes.iter().enumerate().all(|(i, byte)| i == 8 || byte.is_ascii_digit() || (i >= 15 && matches!(byte, b'Z' | b'+' | b'-')))
}

/// MAP timestamp `YYYYMMDDTHHMMSS` (optional suffix ignored) → seconds since 1970 (civil calendar, no time zone).
#[must_use]
pub fn seconds(timestamp: &str) -> Option<i64> {
    let bytes = timestamp.as_bytes();
    if bytes.len() < 15 || bytes.get(8) != Some(&b'T') {
        return None;
    }
    let number = |range: std::ops::Range<usize>| timestamp.get(range).filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit())).and_then(|digits| digits.parse::<i64>().ok());
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let (hh, mm, ss) = (number(9..11)?, number(11..13)?, number(13..15)?);
    // Seconds up to 60 (leap second).
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Days since 1970 (H. Hinnant's "days from civil" algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "tests: a wrong position fails the test")]
mod tests {
    use super::*;

    #[test]
    fn stamp_format() {
        let timestamp = now();
        assert_eq!(timestamp.len(), 15);
        assert_eq!(&timestamp[8..9], "T");
    }

    #[test]
    fn stamp_seconds() {
        assert_eq!(seconds("19700101T000000"), Some(0));
        assert_eq!(seconds("20261015T152754"), Some(1_792_078_074));
        assert_eq!(seconds("20240301T000000").zip(seconds("20240229T235959")).map(|(later, earlier)| later - earlier), Some(1));
        assert_eq!(seconds("2026101515:2754"), None);
        assert_eq!(seconds("é"), None);
        for bad in ["20261315T000000", "20261000T000000", "20261032T000000", "20261015T240000", "20261015T236000", "20261015T235961"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }
}
