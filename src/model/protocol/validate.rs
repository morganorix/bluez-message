//! Validation of every received command, and the limits it enforces.

use crate::core::error::{Error, Field, Result};
use crate::model::bmessage;

use super::command::Command;
use super::{Cursor, Item};

/// Maximum length of an accepted SMS text (characters).
pub const MAXIMUM_TEXT: usize = 2000;

/// Characters of a [`Command::Search`] query.
pub const MAXIMUM_QUERY: usize = 100;

/// Most SMS per [`Command::Older`].
pub const MAXIMUM_OLDER: u32 = 200;

/// Validates a send before any action; the error message is meant for the interface.
///
/// # Errors
/// Invalid recipient, empty or too long text.
pub fn validate_send(to: &str, text: &str) -> Result<()> {
    bmessage::validate_number(to)?;
    if text.trim().is_empty() || text.chars().count() > MAXIMUM_TEXT {
        return Err(Error::Invalid(Field::Text(MAXIMUM_TEXT)));
    }
    Ok(())
}

/// Number to dial: presentation separators removed (` `, `-`, `.`, `(`, `)`), then optional leading `+`
/// and 2 to 30 digits. `*` and `#` rejected: a spoofed sender (`**21*…#`) would turn a
/// "Call back" into an MMI code (call forwarding).
///
/// # Errors
/// [`Error::InvalidNumber`] if the number does not have that form.
pub fn dial_number(number: &str) -> Result<String> {
    let number = crate::model::phone::strip_separators(number);
    let body = number.strip_prefix('+').unwrap_or(&number);
    if (2..=30).contains(&body.len()) && body.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(number)
    } else {
        Err(Error::InvalidNumber(number))
    }
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 64 && !key.chars().any(char::is_control)
}

fn validate_read(key: &str, until: &str) -> Result<()> {
    if !is_key(key) || !crate::core::support::timestamp::is_valid(until) {
        return Err(Error::Invalid(Field::ReadMarker));
    }
    Ok(())
}

fn validate_search(query: &str, before: Option<&Cursor>) -> Result<()> {
    let count = crate::model::phone::clean(query, false).trim().chars().count();
    if !(1..=MAXIMUM_QUERY).contains(&count) || before.is_some_and(|cursor| !cursor.is_valid()) {
        return Err(Error::Invalid(Field::Search));
    }
    Ok(())
}

fn validate_older(key: &str, before: &Cursor, limit: u32) -> Result<()> {
    if !is_key(key) || !before.is_valid() || !(1..=MAXIMUM_OLDER).contains(&limit) {
        return Err(Error::Invalid(Field::HistoryRequest));
    }
    Ok(())
}

fn validate_delete(key: &str, item: Option<&Item>) -> Result<()> {
    if !is_key(key) || item.is_some_and(|wanted| !crate::core::support::timestamp::is_valid(&wanted.timestamp) || (wanted.call && !wanted.text.is_empty())) {
        return Err(Error::Invalid(Field::Deletion));
    }
    Ok(())
}

/// Decodes and validates a JSON command.
///
/// # Errors
/// [`Error::BadCommand`] (unreadable JSON) or field rejected by validation.
pub fn parse_command(line: &str) -> Result<Command> {
    let command: Command = serde_json::from_str(line).map_err(Error::BadCommand)?;
    match &command {
        Command::Send { to, text } => validate_send(to, text)?,
        Command::Dial { number } => drop(dial_number(number)?),
        Command::MarkRead { key, until } => validate_read(key, until)?,
        Command::Delete { key, item } => validate_delete(key, item.as_ref())?,
        Command::Settings { settings } => settings.validate()?,
        Command::Search { query, before } => validate_search(query, before.as_ref())?,
        Command::Older { key, before, limit } => validate_older(key, before, *limit)?,
        Command::ConversationFlags { key, .. } | Command::Export { key: Some(key) } if !is_key(key) => return Err(Error::Invalid(Field::Conversation)),
        _ => {}
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use crate::model::address::BluetoothAddress;
    use crate::model::protocol::command::Command;
    use crate::model::protocol::event::Out;
    use crate::model::protocol::{Cursor, Item};

    use super::*;

    #[test]
    fn parse_valid_commands() {
        assert_eq!(parse_command(r#"{"cmd":"answer"}"#).ok(), Some(Command::Answer));
        assert_eq!(parse_command(r#"{"cmd":"hold_answer"}"#).ok(), Some(Command::HoldAnswer));
        assert_eq!(
            parse_command(r#"{"cmd":"send","to":"+33712345601","text":"salut"}"#).ok(),
            Some(Command::Send { to: "+33712345601".into(), text: "salut".into() })
        );
        assert_eq!(parse_command(r#"{"cmd":"dial","number":"+33 6 12-34.56 (78)"}"#).ok(), Some(Command::Dial { number: "+33 6 12-34.56 (78)".into() }));
        assert_eq!(dial_number("+33 6 12-34.56 (78)").ok().as_deref(), Some("+33612345678"));
        assert!(parse_command(r#"{"cmd":"mark_read","key":"612345678","until":"20261015T120000"}"#).is_ok());
    }

    #[test]
    fn rejects_bad_dial_and_read() {
        for number in ["", "+", "1", "06;ATH", "0612\r\nAT", "abc", "*#06#", "**21*12345#", "#31#0612"] {
            assert!(parse_command(&format!(r#"{{"cmd":"dial","number":"{number}"}}"#)).is_err(), "{number}");
        }
        assert!(parse_command(r#"{"cmd":"mark_read","key":"","until":"x"}"#).is_err());
        assert!(parse_command(r#"{"cmd":"mark_read","key":"k","until":"2026'; --"}"#).is_err());
        assert!(parse_command(r#"{"cmd":"mark_read","key":"k","until":"zzzzzzzzTzzzzzz"}"#).is_err());
        assert!(parse_command(r#"{"cmd":"mark_read","key":"k","until":"20261015T120000+0200"}"#).is_ok());
        assert!(parse_command(r#"{"cmd":"delete","key":"612345678","item":null}"#).is_ok());
        let one = r#"{"cmd":"delete","key":"612345678","item":{"timestamp":"20261015T120000","text":"a","outgoing":true}}"#;
        assert!(matches!(parse_command(one), Ok(Command::Delete { item: Some(Item { call: false, .. }), .. })));
        assert!(parse_command(r#"{"cmd":"delete","key":"","item":null}"#).is_err());
        assert!(parse_command(r#"{"cmd":"delete","key":"k","item":{"timestamp":"x","text":"a","outgoing":true}}"#).is_err());
        assert!(parse_command(r#"{"cmd":"delete","key":"k","item":{"timestamp":"20261015T120000","text":"a","outgoing":true,"call":true}}"#).is_err());
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert!(parse_command("plop").is_err());
        assert!(parse_command(r#"{"cmd":"rm"}"#).is_err());
        assert!(parse_command(r#"{"cmd":"send","to":"x;rm","text":"a"}"#).is_err());
        assert!(parse_command(r#"{"cmd":"send","to":"+33712345601","text":"  "}"#).is_err());
        let long = "a".repeat(MAXIMUM_TEXT + 1);
        assert!(parse_command(&format!(r#"{{"cmd":"send","to":"+33712345601","text":"{long}"}}"#)).is_err());
    }

    #[test]
    fn setup_commands() {
        let address: BluetoothAddress = "00:11:22:33:44:55".parse().unwrap();
        assert_eq!(parse_command(r#"{"cmd":"powered","on":true}"#).ok(), Some(Command::Powered { on: true }));
        assert_eq!(parse_command(r#"{"cmd":"discover","on":false}"#).ok(), Some(Command::Discover { on: false }));
        assert_eq!(parse_command(r#"{"cmd":"confirm","ok":true}"#).ok(), Some(Command::Confirm { ok: true }));
        assert_eq!(parse_command(r#"{"cmd":"pair","addr":"00:11:22:33:44:55"}"#).ok(), Some(Command::Pair { address: address.clone() }));
        assert_eq!(parse_command(r#"{"cmd":"forget","addr":"00:11:22:33:44:55"}"#).ok(), Some(Command::Forget { address: address.clone() }));
        assert_eq!(parse_command(r#"{"cmd":"connect","addr":"00:11:22:33:44:55"}"#).ok(), Some(Command::Connect { address }));
        for text in ["", "00:11:22:33:44", "00:11:22:33:44:GG", "../../x", "00:11:22:33:44:55:66"] {
            assert!(parse_command(&format!(r#"{{"cmd":"pair","addr":"{text}"}}"#)).is_err(), "{text}");
        }
        assert!(parse_command(r#"{"cmd":"powered"}"#).is_err());
    }

    #[test]
    fn export_validated() {
        assert_eq!(parse_command(r#"{"cmd":"export"}"#).ok(), Some(Command::Export { key: None }));
        assert_eq!(parse_command(r#"{"cmd":"export","key":"612345678"}"#).ok(), Some(Command::Export { key: Some("612345678".into()) }));
        let long = "1".repeat(65);
        for key in ["", "a\nb", long.as_str()] {
            assert!(parse_command(&format!(r#"{{"cmd":"export","key":"{key}"}}"#)).is_err(), "{key:?}");
        }
        // The folder is chosen by the daemon: an extra field is not a path.
        assert!(parse_command(r#"{"cmd":"export","path":"/etc/x"}"#).is_ok_and(|cursor| cursor == Command::Export { key: None }));
        let out = serde_json::to_string(&Out::Exported { path: "/tmp/x.json".into() }).unwrap();
        assert_eq!(serde_json::from_str::<Out>(&out).unwrap(), Out::Exported { path: "/tmp/x.json".into() });
        let out = serde_json::to_string(&Out::ExportFailed { message: "x".into() }).unwrap();
        assert_eq!(serde_json::from_str::<Out>(&out).unwrap(), Out::ExportFailed { message: "x".into() });
    }

    #[test]
    fn search_and_older_validated() {
        let search = parse_command(r#"{"cmd":"search","query":"Éte"}"#).ok();
        assert_eq!(search, Some(Command::Search { query: "Éte".into(), before: None }));
        let page = r#"{"cmd":"search","query":"ok","before":{"ts":"20261015T120000","id":7}}"#;
        assert!(matches!(parse_command(page), Ok(Command::Search { before: Some(Cursor { id: 7, .. }), .. })));
        let long = "é".repeat(MAXIMUM_QUERY + 1);
        for query in ["", "   ", "\u{200B}\u{202E}", long.as_str()] {
            assert!(parse_command(&format!(r#"{{"cmd":"search","query":"{query}"}}"#)).is_err(), "{query:?}");
        }
        assert!(parse_command(&format!(r#"{{"cmd":"search","query":"{}"}}"#, "é".repeat(MAXIMUM_QUERY))).is_ok());
        assert!(parse_command(r#"{"cmd":"search","query":"ok","before":{"ts":"x","id":1}}"#).is_err());
        assert!(parse_command(r#"{"cmd":"search","query":"ok","before":{"ts":"20261015T120000","id":-1}}"#).is_err());
        let older = |key: &str, timestamp: &str, limit: u32| format!(r#"{{"cmd":"older","key":"{key}","before":{{"ts":"{timestamp}","id":9223372036854775807}},"limit":{limit}}}"#);
        assert!(parse_command(&older("612345678", "20261015T120000", MAXIMUM_OLDER)).is_ok());
        assert!(parse_command(&older("612345678", "20261015T120000", MAXIMUM_OLDER + 1)).is_err());
        assert!(parse_command(&older("612345678", "20261015T120000", 0)).is_err());
        assert!(parse_command(&older("", "20261015T120000", 10)).is_err());
        assert!(parse_command(&older("k", "2026'; --", 10)).is_err());
        assert_eq!(Cursor::after("20261015T120000").id, i64::MAX);
    }
}
