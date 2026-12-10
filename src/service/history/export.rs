//! JSON export of the history of one conversation or of the whole device.

use std::path::{Path, PathBuf};

use rusqlite::{Transaction, params};

use crate::core::support::timestamp;

use super::Reader;

impl Reader {
    /// Writes the history of the active device as one JSON object (format 1): its contacts, SMS
    /// (deleted ones left out) and calls, oldest first, restricted to conversation `key` if given,
    /// headed by the `device` name if known. Read in one transaction (consistent snapshot), streamed
    /// row by row; no device address.
    ///
    /// # Errors
    /// SQLite or write error.
    pub fn export(&self, key: Option<&str>, device: Option<&str>, writer: &mut impl std::io::Write) -> crate::core::error::Result<()> {
        let tx = self.database.unchecked_transaction()?;
        let parameters = params![self.device, key];
        let mut head = serde_json::json!({ "format": 1, "exported": timestamp::now(), "conversation": key });
        if let (Some(name), Some(fields)) = (device, head.as_object_mut()) {
            fields.insert("device".into(), name.into());
        }
        let head = serde_json::to_string(&head).map_err(std::io::Error::from)?;
        // `{...}` without its closing brace, the three arrays follow.
        let open = head.strip_suffix('}').ok_or_else(|| std::io::Error::other("export header is not a JSON object"))?;
        write!(writer, "{open},\"contacts\":")?;
        json_rows(writer, &tx, "SELECT number, name FROM contacts WHERE device = ?1 AND (?2 IS NULL OR key = ?2) ORDER BY name, number", parameters, |row| {
            Ok(serde_json::json!({ "number": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)? }))
        })?;
        writer.write_all(b",\"messages\":")?;
        json_rows(
            writer,
            &tx,
            "SELECT ts, number, outgoing, text FROM messages WHERE device = ?1 AND (?2 IS NULL OR key = ?2) AND hidden = 0 ORDER BY ts, id",
            parameters,
            |row| {
                let direction = if row.get::<_, bool>(2)? { "out" } else { "in" };
                Ok(serde_json::json!({ "timestamp": row.get::<_, String>(0)?, "number": row.get::<_, String>(1)?, "direction": direction, "text": row.get::<_, String>(3)? }))
            },
        )?;
        writer.write_all(b",\"calls\":")?;
        json_rows(writer, &tx, "SELECT ts, number, kind, secs FROM calls WHERE device = ?1 AND (?2 IS NULL OR key = ?2) ORDER BY ts, id", parameters, |row| {
            Ok(serde_json::json!({ "timestamp": row.get::<_, String>(0)?, "number": row.get::<_, String>(1)?, "kind": row.get::<_, String>(2)?, "secs": row.get::<_, i64>(3)? }))
        })?;
        writer.write_all(b"}\n")?;
        tx.commit()?;
        Ok(())
    }

    /// [`Reader::export`] to a new file of `directory`, `bluez-message-<date>.json` (mode 0600),
    /// written beside it then renamed: never a partial file, never an existing one overwritten.
    ///
    /// # Errors
    /// SQLite or file error, or the file already exists.
    pub fn export_to(&self, directory: &Path, key: Option<&str>, device: Option<&str>) -> crate::core::error::Result<PathBuf> {
        self.export_at(directory, key, device, &timestamp::now())
    }

    /// [`Reader::export_to`] stamped `timestamp`: a name already taken gets `-2` to `-9`, then the export is refused.
    fn export_at(&self, directory: &Path, key: Option<&str>, device: Option<&str>, timestamp: &str) -> crate::core::error::Result<PathBuf> {
        // No key in the name: a number would leak through the Downloads listing.
        let name = format!("bluez-message-{}", timestamp.replace('T', "-"));
        // `tempfile` creates it 0600; its errors name the path, kept out of the logs.
        let temporary = tempfile::Builder::new().prefix(".bluez-message-").suffix(".part").tempfile_in(directory).map_err(|error| std::io::Error::from(error.kind()))?;
        let mut writer = std::io::BufWriter::new(temporary);
        self.export(key, device, &mut writer)?;
        let mut temporary = writer.into_inner().map_err(std::io::IntoInnerError::into_error)?;
        temporary.as_file().sync_all()?;
        for number in 1..=9 {
            let path = directory.join(if number == 1 { format!("{name}.json") } else { format!("{name}-{number}.json") });
            match temporary.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temporary = error.file,
                Err(error) => return Err(std::io::Error::from(error.error.kind()).into()),
            }
        }
        Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into())
    }
}

/// JSON array of the rows of `sql`, one `item` each, written as they are read.
fn json_rows(
    writer: &mut impl std::io::Write,
    tx: &Transaction<'_>,
    sql: &str,
    parameters: impl rusqlite::Params,
    item: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<serde_json::Value>,
) -> crate::core::error::Result<()> {
    let mut statement = tx.prepare(sql)?;
    let mut rows = statement.query(parameters)?;
    writer.write_all(b"[")?;
    let mut first = true;
    while let Some(row) = rows.next()? {
        if !std::mem::take(&mut first) {
            writer.write_all(b",")?;
        }
        serde_json::to_writer(&mut *writer, &item(row)?).map_err(std::io::Error::from)?;
    }
    writer.write_all(b"]")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    
    
    use std::os::unix::fs::PermissionsExt;
    
    
    
    
    
    
    
    
    use crate::model::protocol::CallKind;
    use crate::service::history::History;
    use crate::service::history::test_support::{DEVICE, OTHER, device, sms, temporary};

    #[test]
    fn exports_json_of_active_device() {
        let directory = temporary("export");
        let database = directory.join("history.db");
        {
            let mut other_history = History::open(&database, &OTHER.parse().unwrap()).unwrap();
            other_history.set_since("20261001T000000");
            other_history.add_sms(&sms("+33600000003", "20261015T090000", "other device"), false).unwrap();
        }
        let mut history = History::open(&database, &device()).unwrap();
        history.set_since("20261001T000000");
        history.add_sms(&sms("+33600000001", "20261015T100000", "a \"quoted\"\nline"), false).unwrap();
        history.add_sms(&sms("+33600000001", "20261015T100500", "hidden"), false).unwrap();
        history.add_local_sent("+33600000001", "20261015T101000", "b").unwrap();
        history.add_sms(&sms("+33600000002", "20261015T110000", "c"), false).unwrap();
        history.add_call("+33600000001", "20261015T120000", CallKind::Missed, 0).unwrap();
        history.replace_contacts(&[("+33600000001".into(), "Bob".into()), ("+33600000002".into(), "Alice".into())]).unwrap();
        let item = crate::model::protocol::Item { timestamp: "20261015T100500".into(), text: "hidden".into(), outgoing: false, call: false };
        history.delete("600000001", Some(&item)).unwrap();

        let mut all = vec![];
        history.reader().unwrap().export(None, Some("Phone"), &mut all).unwrap();
        let all = String::from_utf8(all).unwrap();
        assert!(all.ends_with("}\n"));
        assert!(!all.contains(DEVICE) && !all.contains(OTHER), "no device address");
        let value: serde_json::Value = serde_json::from_str(&all).unwrap();
        assert_eq!(value["format"], 1);
        assert!(value["conversation"].is_null());
        assert_eq!(value["device"], "Phone");
        let names: Vec<_> = value["contacts"].as_array().unwrap().iter().map(|contact| contact["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Alice", "Bob"]);
        let texts: Vec<_> = value["messages"].as_array().unwrap().iter().map(|message| (message["direction"].as_str().unwrap(), message["text"].as_str().unwrap())).collect();
        assert_eq!(texts, [("in", "a \"quoted\"\nline"), ("out", "b"), ("in", "c")], "oldest first, hidden and other device left out");
        assert_eq!(value["calls"][0], serde_json::json!({ "timestamp": "20261015T120000", "number": "+33600000001", "kind": "missed", "secs": 0 }));

        let path = history.reader().unwrap().export_to(&directory, Some("600000002"), None).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("bluez-message-2") && !name.contains("600000002"), "{name}");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["conversation"], "600000002");
        assert_eq!(value["contacts"].as_array().unwrap().len(), 1);
        assert_eq!(value["messages"].as_array().unwrap().len(), 1);
        assert!(value["calls"].as_array().unwrap().is_empty());
        // Existing file not overwritten; no temporary file left behind.
        let size = std::fs::metadata(&path).unwrap().len();
        let next = history.reader().unwrap().export_to(&directory, Some("600000002"), None).unwrap();
        assert_ne!(next, path);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        // Same second: `-2` to `-9`, then refused.
        let reader = history.reader().unwrap();
        let names: Vec<_> = (0..9).map(|_| reader.export_at(&directory, None, None, "20261018T120000").unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names[..3], ["bluez-message-20261018-120000.json", "bluez-message-20261018-120000-2.json", "bluez-message-20261018-120000-3.json"]);
        assert_eq!(names[8], "bluez-message-20261018-120000-9.json");
        assert!(reader.export_at(&directory, None, None, "20261018T120000").is_err());
        assert!(std::fs::read_dir(&directory).unwrap().all(|error| !error.unwrap().file_name().to_string_lossy().ends_with(".part")));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
