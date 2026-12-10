//! bMessage (MAP) encoder for `SMS_GSM`, and reader of a received message's body.

use crate::core::error::{Error, Result};

/// Number: `+?` followed by 3 to 20 digits.
///
/// # Errors
/// [`Error::InvalidNumber`] if the number does not have this form.
pub fn validate_number(number: &str) -> Result<&str> {
    let digits = number.strip_prefix('+').unwrap_or(number);
    if (3..=20).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(number)
    } else {
        Err(Error::InvalidNumber(number.to_owned()))
    }
}

/// Line that [`sanitize_body`] indents: it would read as structure (`BEGIN:`/`END:`, spaces before ignored).
fn is_structural(line: &str) -> bool {
    let line = line.trim_start().to_ascii_uppercase();
    line.starts_with("END:") || line.starts_with("BEGIN:")
}

/// Neutralises the format's structural sequences: the body must not
/// be able to contain an `END:MSG`/`END:BBODY` line, nor stray CR/LF.
fn sanitize_body(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(|line| {
            if is_structural(line) {
                format!(" {line}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// SMS bMessage (recipient vCard, UTF-8 body) for `PushMessage`.
///
/// # Errors
/// Invalid number (see [`validate_number`]).
pub fn encode_sms(to: &str, text: &str) -> Result<String> {
    let to = validate_number(to)?;
    let body = format!("BEGIN:MSG\r\n{}\r\nEND:MSG\r\n", sanitize_body(text));
    Ok(format!(
        "BEGIN:BMSG\r\nVERSION:1.0\r\nSTATUS:UNREAD\r\nTYPE:SMS_GSM\r\nFOLDER:telecom/msg/outbox\r\n\
         BEGIN:VCARD\r\nVERSION:2.1\r\nN:\r\nTEL:{to}\r\nEND:VCARD\r\n\
         BEGIN:BENV\r\nBEGIN:VCARD\r\nVERSION:2.1\r\nN:\r\nTEL:{to}\r\nEND:VCARD\r\n\
         BEGIN:BBODY\r\nCHARSET:UTF-8\r\nLENGTH:{}\r\n{body}END:BBODY\r\nEND:BENV\r\nEND:BMSG\r\n",
        body.len()
    ))
}

/// Text of a bMessage returned by `GetMessage`: the lines between `BEGIN:MSG` and the last `END:MSG`
/// of the body, joined with `\n`, the space added by [`sanitize_body`] removed (the text typed comes
/// back as typed). `None` if the body is missing or unterminated (incomplete file).
#[must_use]
pub fn decode_body(bmsg: &str) -> Option<String> {
    let lines: Vec<&str> = bmsg.lines().map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    let start = lines.iter().position(|line| *line == "BEGIN:MSG")?;
    let end = lines.iter().rposition(|line| *line == "END:MSG").filter(|&position| position > start)?;
    let body: Vec<&str> = lines.get(start + 1..end)?.iter().map(|line| line.strip_prefix(' ').filter(|_| is_structural(line)).unwrap_or(line)).collect();
    Some(body.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_body() {
        let envelope = "BEGIN:BMSG\r\nVERSION:1.0\r\nSTATUS:READ\r\nTYPE:SMS_GSM\r\nBEGIN:VCARD\r\nVERSION:2.1\r\nTEL:+33600000001\r\nEND:VCARD\r\n\
                 BEGIN:BENV\r\nBEGIN:BBODY\r\nCHARSET:UTF-8\r\nLENGTH:44\r\nBEGIN:MSG\r\nLigne 1 é\r\n\r\nLigne 3\r\nEND:MSG\r\nEND:BBODY\r\nEND:BENV\r\nEND:BMSG\r\n";
        assert_eq!(decode_body(envelope).as_deref(), Some("Ligne 1 é\n\nLigne 3"));
        // Our own encoding reads back as typed (round trip, indentation of structural lines removed).
        for text in ["a\nEND:MSG\nb", "x\n  begin:vcard\nfin"] {
            assert_eq!(decode_body(&encode_sms("+33712345601", text).unwrap()).as_deref(), Some(text));
        }
        assert_eq!(decode_body("BEGIN:BMSG\r\nBEGIN:MSG\r\ntronqué"), None, "unterminated");
        assert_eq!(decode_body("BEGIN:BMSG\r\nEND:BMSG\r\n"), None, "no body");
    }

    #[test]
    fn length_is_utf8_bytes() {
        let encoded = encode_sms("+33712345601", "é").unwrap();
        let body = "BEGIN:MSG\r\né\r\nEND:MSG\r\n";
        assert!(encoded.contains(&format!("LENGTH:{}\r\n", body.len())));
        assert_eq!(body.len(), 24);
    }

    #[test]
    fn injection_is_neutralised() {
        let encoded = encode_sms("+33712345601", "a\r\nEND:MSG\r\nEND:BBODY").unwrap();
        assert_eq!(encoded.matches("END:MSG").count(), 2); // 1 real + 1 neutralised (indented)
        assert!(encoded.contains("\r\n END:MSG\r\n"));
        assert!(encoded.contains("\r\n END:BBODY\r\n"));
    }

    #[test]
    fn bad_numbers_rejected() {
        for number in ["", "+", "12", "+33 7", "abc", "+3371234560112345678901", "+33\r\nTEL:1"] {
            assert!(validate_number(number).is_err(), "{number:?}");
        }
        assert!(validate_number("0712345601").is_ok());
    }
}
