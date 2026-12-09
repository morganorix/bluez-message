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
    pub fn export(&self, key: Option<&str>, device: Option<&str>, w: &mut impl std::io::Write) -> crate::core::error::Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let p = params![self.device, key];
        let mut head = serde_json::json!({ "format": 1, "exported": timestamp::now(), "conversation": key });
        if let (Some(d), Some(fields)) = (device, head.as_object_mut()) {
            fields.insert("device".into(), d.into());
        }
        let head = serde_json::to_string(&head).map_err(std::io::Error::from)?;
        // `{...}` without its closing brace, the three arrays follow.
        let open = head.strip_suffix('}').ok_or_else(|| std::io::Error::other("export header is not a JSON object"))?;
        write!(w, "{open},\"contacts\":")?;
        json_rows(w, &tx, "SELECT number, name FROM contacts WHERE device = ?1 AND (?2 IS NULL OR key = ?2) ORDER BY name, number", p, |r| {
            Ok(serde_json::json!({ "number": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)? }))
        })?;
        w.write_all(b",\"messages\":")?;
        json_rows(
            w,
            &tx,
            "SELECT ts, number, outgoing, text FROM messages WHERE device = ?1 AND (?2 IS NULL OR key = ?2) AND hidden = 0 ORDER BY ts, id",
            p,
            |r| {
                let direction = if r.get::<_, bool>(2)? { "out" } else { "in" };
                Ok(serde_json::json!({ "timestamp": r.get::<_, String>(0)?, "number": r.get::<_, String>(1)?, "direction": direction, "text": r.get::<_, String>(3)? }))
            },
        )?;
        w.write_all(b",\"calls\":")?;
        json_rows(w, &tx, "SELECT ts, number, kind, secs FROM calls WHERE device = ?1 AND (?2 IS NULL OR key = ?2) ORDER BY ts, id", p, |r| {
            Ok(serde_json::json!({ "timestamp": r.get::<_, String>(0)?, "number": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "secs": r.get::<_, i64>(3)? }))
        })?;
        w.write_all(b"}\n")?;
        tx.commit()?;
        Ok(())
    }

    /// [`Reader::export`] to a new file of `dir`, `bluez-message-<date>.json` (mode 0600),
    /// written beside it then renamed: never a partial file, never an existing one overwritten.
    ///
    /// # Errors
    /// SQLite or file error, or the file already exists.
    pub fn export_to(&self, dir: &Path, key: Option<&str>, device: Option<&str>) -> crate::core::error::Result<PathBuf> {
        self.export_at(dir, key, device, &timestamp::now())
    }

    /// [`Reader::export_to`] stamped `ts`: a name already taken gets `-2` to `-9`, then the export is refused.
    fn export_at(&self, dir: &Path, key: Option<&str>, device: Option<&str>, ts: &str) -> crate::core::error::Result<PathBuf> {
        // No key in the name: a number would leak through the Downloads listing.
        let name = format!("bluez-message-{}", ts.replace('T', "-"));
        // `tempfile` creates it 0600; its errors name the path, kept out of the logs.
        let tmp = tempfile::Builder::new().prefix(".bluez-message-").suffix(".part").tempfile_in(dir).map_err(|e| std::io::Error::from(e.kind()))?;
        let mut w = std::io::BufWriter::new(tmp);
        self.export(key, device, &mut w)?;
        let mut tmp = w.into_inner().map_err(std::io::IntoInnerError::into_error)?;
        tmp.as_file().sync_all()?;
        for n in 1..=9 {
            let path = dir.join(if n == 1 { format!("{name}.json") } else { format!("{name}-{n}.json") });
            match tmp.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
                Err(e) => return Err(std::io::Error::from(e.error.kind()).into()),
            }
        }
        Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into())
    }
}

/// JSON array of the rows of `sql`, one `item` each, written as they are read.
fn json_rows(
    w: &mut impl std::io::Write,
    tx: &Transaction<'_>,
    sql: &str,
    p: impl rusqlite::Params,
    item: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<serde_json::Value>,
) -> crate::core::error::Result<()> {
    let mut st = tx.prepare(sql)?;
    let mut rows = st.query(p)?;
    w.write_all(b"[")?;
    let mut first = true;
    while let Some(r) = rows.next()? {
        if !std::mem::take(&mut first) {
            w.write_all(b",")?;
        }
        serde_json::to_writer(&mut *w, &item(r)?).map_err(std::io::Error::from)?;
    }
    w.write_all(b"]")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    
    
    use std::os::unix::fs::PermissionsExt;
    
    
    
    
    
    
    
    
    use crate::model::protocol::CallKind;
    use crate::service::history::History;
    use crate::service::history::test_support::{DEV, OTHER, dev, sms, tmp};

    #[test]
    fn exports_json_of_active_device() {
        let dir = tmp("export");
        let db = dir.join("history.db");
        {
            let mut o = History::open(&db, &OTHER.parse().unwrap()).unwrap();
            o.set_since("20261001T000000");
            o.add_sms(&sms("+33600000003", "20261015T090000", "other device"), false).unwrap();
        }
        let mut h = History::open(&db, &dev()).unwrap();
        h.set_since("20261001T000000");
        h.add_sms(&sms("+33600000001", "20261015T100000", "a \"quoted\"\nline"), false).unwrap();
        h.add_sms(&sms("+33600000001", "20261015T100500", "hidden"), false).unwrap();
        h.add_local_sent("+33600000001", "20261015T101000", "b").unwrap();
        h.add_sms(&sms("+33600000002", "20261015T110000", "c"), false).unwrap();
        h.add_call("+33600000001", "20261015T120000", CallKind::Missed, 0).unwrap();
        h.replace_contacts(&[("+33600000001".into(), "Bob".into()), ("+33600000002".into(), "Alice".into())]).unwrap();
        let item = crate::model::protocol::Item { timestamp: "20261015T100500".into(), text: "hidden".into(), outgoing: false, call: false };
        h.delete("600000001", Some(&item)).unwrap();

        let mut all = vec![];
        h.reader().unwrap().export(None, Some("Phone"), &mut all).unwrap();
        let all = String::from_utf8(all).unwrap();
        assert!(all.ends_with("}\n"));
        assert!(!all.contains(DEV) && !all.contains(OTHER), "no device address");
        let v: serde_json::Value = serde_json::from_str(&all).unwrap();
        assert_eq!(v["format"], 1);
        assert!(v["conversation"].is_null());
        assert_eq!(v["device"], "Phone");
        let names: Vec<_> = v["contacts"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Alice", "Bob"]);
        let texts: Vec<_> = v["messages"].as_array().unwrap().iter().map(|m| (m["direction"].as_str().unwrap(), m["text"].as_str().unwrap())).collect();
        assert_eq!(texts, [("in", "a \"quoted\"\nline"), ("out", "b"), ("in", "c")], "oldest first, hidden and other device left out");
        assert_eq!(v["calls"][0], serde_json::json!({ "timestamp": "20261015T120000", "number": "+33600000001", "kind": "missed", "secs": 0 }));

        let path = h.reader().unwrap().export_to(&dir, Some("600000002"), None).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("bluez-message-2") && !name.contains("600000002"), "{name}");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["conversation"], "600000002");
        assert_eq!(v["contacts"].as_array().unwrap().len(), 1);
        assert_eq!(v["messages"].as_array().unwrap().len(), 1);
        assert!(v["calls"].as_array().unwrap().is_empty());
        // Existing file not overwritten; no temporary file left behind.
        let size = std::fs::metadata(&path).unwrap().len();
        let next = h.reader().unwrap().export_to(&dir, Some("600000002"), None).unwrap();
        assert_ne!(next, path);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        // Same second: `-2` to `-9`, then refused.
        let r = h.reader().unwrap();
        let names: Vec<_> = (0..9).map(|_| r.export_at(&dir, None, None, "20261018T120000").unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names[..3], ["bluez-message-20261018-120000.json", "bluez-message-20261018-120000-2.json", "bluez-message-20261018-120000-3.json"]);
        assert_eq!(names[8], "bluez-message-20261018-120000-9.json");
        assert!(r.export_at(&dir, None, None, "20261018T120000").is_err());
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
