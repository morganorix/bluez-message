//! MAP client through obexd (session bus): read, send, polling.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures_util::Stream;
use zbus::{OwnedObjectPath, OwnedVariant, Variant, proxy};

use crate::core::error::{Error, Result};
use crate::model::address::BluetoothAddress;
use crate::model::bmessage;
use crate::model::phone::clean;
use crate::model::sms::{Folder, Sms};
use crate::service::bluez::{bounded, property_bool, property_string};
use crate::service::obex::{CALL_TIMEOUT, Session};
use crate::translate;

/// Messages kept per listing, the most recent ones (default `MaxListCount` of the MAP specification).
const LIST_MAXIMUM: usize = 1024;
/// Largest message body read back (`GetMessage`): far above an SMS, bounds a misbehaving phone.
const MAXIMUM_BMESSAGE_BYTES: u64 = 1024 * 1024;
/// Bound of the request, then of the transfer, of one full message (measured: under 100 ms): a stuck
/// transfer does not hold the session (listing, sends) for long.
const GET_TIMEOUT: Duration = Duration::from_secs(10);

#[proxy(interface = "org.bluez.obex.MessageAccess1", default_service = "org.bluez.obex")]
trait MessageAccess {
    fn set_folder(&self, name: &str) -> zbus::Result<()>;
    fn list_messages(
        &self,
        folder: &str,
        filter: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<HashMap<OwnedObjectPath, HashMap<String, OwnedVariant>>>;
    fn push_message(
        &self,
        file: &str,
        folder: &str,
        arguments: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(OwnedObjectPath, HashMap<String, OwnedVariant>)>;
}

#[proxy(interface = "org.bluez.obex.Message1", default_service = "org.bluez.obex")]
trait Message {
    fn get(&self, targetfile: &str, attachment: bool) -> zbus::Result<(OwnedObjectPath, HashMap<String, OwnedVariant>)>;
    #[zbus(property)]
    fn set_read(&self, value: bool) -> zbus::Result<()>;
}

/// Sorted by timestamp, the [`LIST_MAXIMUM`] most recent kept (bound if the phone ignores the specification).
fn newest(mut messages: Vec<Sms>) -> Vec<Sms> {
    messages.sort_by(|first, second| first.timestamp.cmp(&second.timestamp));
    if messages.len() > LIST_MAXIMUM {
        tracing::warn!("MAP listing of {} messages: {LIST_MAXIMUM} most recent kept", messages.len());
        messages.drain(..messages.len() - LIST_MAXIMUM);
    }
    messages
}

/// Unsigned integer D-Bus property (`Size` is a `uint64` for obexd).
fn property_u64(properties: &HashMap<String, OwnedVariant>, key: &str) -> Option<u64> {
    properties.get(key).and_then(|value| u64::try_from(value).ok())
}

/// Cleaned text property ([`clean`]): sender and text are controlled by the SMS sender.
fn string_property(properties: &HashMap<String, OwnedVariant>, key: &str, multiline: bool) -> String {
    clean(property_string(properties, key).unwrap_or_default(), multiline)
}

fn sms_from(path: &OwnedObjectPath, properties: &HashMap<String, OwnedVariant>) -> Sms {
    Sms {
        handle: path.as_str().rsplit('/').next().unwrap_or_default().to_owned(),
        sender: string_property(properties, "Sender", false),
        address: string_property(properties, "SenderAddress", false),
        timestamp: string_property(properties, "Timestamp", false),
        read: property_bool(properties, "Read"),
        text: string_property(properties, "Subject", true),
        kind: string_property(properties, "Type", false),
        recipient: string_property(properties, "Recipient", false),
        recipient_address: string_property(properties, "RecipientAddress", false),
        size: property_u64(properties, "Size").unwrap_or_default(),
    }
}

/// Never-seen messages, ordered by timestamp (MAP format `YYYYMMDDTHHMMSS`). Handles absent from
/// the listing are forgotten: `seen` stays bounded by the folder size. An empty listing (transient
/// phone answer) keeps `seen`, otherwise the next full listing would replay the whole inbox.
pub fn new_messages(seen: &mut HashSet<String>, mut all: Vec<Sms>) -> Vec<Sms> {
    all.sort_by(|first, second| first.timestamp.cmp(&second.timestamp));
    if !all.is_empty() {
        let listed: HashSet<&str> = all.iter().map(|message| message.handle.as_str()).collect();
        seen.retain(|handle| listed.contains(handle.as_str()));
    }
    all.into_iter().filter(|message| seen.insert(message.handle.clone())).collect()
}

pub struct MapClient {
    session: Session,
}

impl MapClient {
    /// Opens a MAP session to `address`.
    ///
    /// # Errors
    /// obexd unreachable or session refused.
    pub async fn connect(address: &BluetoothAddress) -> Result<Self> {
        Ok(Self { session: Session::open(address, "map").await? })
    }

    async fn access(&self) -> Result<MessageAccessProxy<'_>> {
        Ok(MessageAccessProxy::builder(&self.session.connection)
            .path(self.session.path.as_ref())
            .build()
            .await?)
    }

    /// Messages of folder `folder`, oldest first, [`LIST_MAXIMUM`] most recent at most.
    ///
    /// # Errors
    /// D-Bus or obexd error, or timeout.
    pub async fn list(&self, folder: Folder) -> Result<Vec<Sms>> {
        let raw = bounded(CALL_TIMEOUT, async {
            let ma = self.access().await?;
            ma.set_folder(&folder.path()).await?;
            // MAP lists the most recent first: the phone truncates, `newest` still bounds a phone ignoring it.
            let maximum = u16::try_from(LIST_MAXIMUM).unwrap_or(u16::MAX);
            Ok::<_, Error>(ma.list_messages("", HashMap::from([("MaxCount", Variant::from(maximum))])).await?)
        })
        .await?;
        Ok(newest(raw.iter().map(|(path, properties)| sms_from(path, properties)).collect()))
    }

    /// Sends an SMS and waits for the end of the transfer.
    ///
    /// # Errors
    /// Invalid number, temporary file impossible, or transfer refused, failed or too long.
    /// After a timeout the phone may still have sent the message: never resend automatically.
    pub async fn send(&self, to: &str, text: &str) -> Result<()> {
        let bmsg = bmessage::encode_sms(to, text)?;
        // 0600, random name, in the runtime folder: the text never goes through a shared folder.
        let mut file = tempfile::NamedTempFile::new_in(runtime_directory()?)?;
        std::io::Write::write_all(&mut file, bmsg.as_bytes())?;
        let path = file.path().to_str().ok_or_else(|| Error::Io(std::io::Error::other(translate!("non UTF-8 path"))))?.to_owned();

        let (tpath, _) = bounded(CALL_TIMEOUT, async {
            let ma = self.access().await?;
            ma.set_folder(&Folder::Outbox.path()).await?;
            // Pitfall: "UTF-8"/"utf-8" => InvalidArguments; only "utf8" is accepted.
            let arguments = HashMap::from([("Charset", Variant::from("utf8"))]);
            Ok::<_, Error>(ma.push_message(&path, "", arguments).await?)
        })
        .await?;
        self.session.wait_transfer(tpath, Duration::from_secs(15)).await
    }

    /// Full text of `sms`, listed just before in its folder, if the listing gave only a preview
    /// ([`Sms::is_cut`]); `Ok(None)` if it is whole. Fetching it does not mark it read on the iPhone.
    ///
    /// # Errors
    /// D-Bus or obexd error, transfer failed or too long, or unreadable message.
    pub async fn full_text(&self, sms: &Sms) -> Result<Option<String>> {
        if !sms.is_cut() {
            return Ok(None);
        }
        // File named here, not by obexd: it is known (and removed by `file`'s drop) even if the request
        // times out or the task is aborted midway.
        let file = TempFile::new()?;
        let target = file.0.to_string_lossy().into_owned();
        let (transfer, _) = bounded(GET_TIMEOUT, async {
            let message = MessageProxy::builder(&self.session.connection).path(self.message_path(&sms.handle)?).build().await?;
            Ok::<_, Error>(message.get(&target, false).await?)
        })
        .await?;
        let done = self.session.wait_transfer(transfer, GET_TIMEOUT).await;
        // A short message may finish before its transfer is watched: a complete body is proof enough.
        let body = read_bounded(&file.0).ok().and_then(|bytes| bmessage::decode_body(&String::from_utf8_lossy(&bytes))).map(|body| clean(&body, true));
        match (body, done) {
            (Some(full), _) if full.len() > sms.text.len() => Ok(Some(full)),
            (_, Err(error)) => Err(error),
            _ => Err(Error::TransferFailed),
        }
    }

    /// Marks read on the iPhone the messages `handles` of the folder listed just before. The phone
    /// ignores the reverse (back to unread), so it is never sent.
    ///
    /// # Errors
    /// D-Bus or obexd error, or timeout.
    pub async fn mark_read(&self, handles: &[String]) -> Result<()> {
        bounded(CALL_TIMEOUT, async {
            for handle in handles {
                MessageProxy::builder(&self.session.connection).path(self.message_path(handle)?).build().await?.set_read(true).await?;
            }
            Ok::<_, Error>(())
        })
        .await
    }

    /// D-Bus object of a listed message: child of the session, named by its handle.
    fn message_path(&self, handle: &str) -> Result<OwnedObjectPath> {
        OwnedObjectPath::try_from(format!("{}/{handle}", self.session.path.as_str())).map_err(Error::Dbus)
    }

    /// Inbox polling; messages already present at startup are not emitted.
    pub fn watch(&self, interval: Duration) -> impl Stream<Item = Result<Sms>> + '_ {
        futures_util::stream::unfold(
            (None::<HashSet<String>>, Vec::<Sms>::new().into_iter()),
            move |(mut seen, mut pending)| async move {
                loop {
                    if let Some(message) = pending.next() {
                        return Some((Ok(message), (seen, pending)));
                    }
                    match self.list(Folder::Inbox).await {
                        Err(error) => return Some((Err(error), (seen, pending))),
                        Ok(all) => match seen.as_mut() {
                            None => seen = Some(all.into_iter().map(|message| message.handle).collect()),
                            Some(known) => pending = new_messages(known, all).into_iter(),
                        },
                    }
                    if pending.len() == 0 {
                        tokio::time::sleep(interval).await;
                    }
                }
            },
        )
    }

    /// Closes the MAP session.
    ///
    /// # Errors
    /// D-Bus or obexd error.
    pub async fn close(self) -> Result<()> {
        self.session.close().await
    }
}

/// The user's runtime folder (`XDG_RUNTIME_DIR`: private, in memory), where message files go.
///
/// # Errors
/// [`Error::NoRuntimeDirectory`]: missing or relative.
fn runtime_directory() -> Result<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|path| path.is_absolute()).ok_or(Error::NoRuntimeDirectory)
}

/// Temporary file of one message (text in clear), in the user's runtime folder (in memory, private);
/// removed when dropped. Never in a shared folder such as `/tmp`, where another account could plant a
/// link or a fake message under this predictable name.
struct TempFile(std::path::PathBuf);

impl TempFile {
    /// # Errors
    /// [`Error::NoRuntimeDirectory`]: `XDG_RUNTIME_DIR` missing or relative.
    fn new() -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = runtime_directory()?;
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Self(directory.join(format!("bluez-message-{}-{sequence}.bmsg", std::process::id()))))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("MAP temporary file not removed: {error}");
        }
    }
}

/// Reads [`MAXIMUM_BMESSAGE_BYTES`] at most.
fn read_bounded(file: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(file)?.take(MAXIMUM_BMESSAGE_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sms(handle: &str, timestamp: &str) -> Sms {
        Sms { handle: handle.into(), timestamp: timestamp.into(), ..Default::default() }
    }

    #[test]
    fn diff_emits_only_new_in_order() {
        let mut seen: HashSet<String> = ["1".to_owned()].into();
        let out = new_messages(&mut seen, vec![sms("3", "20261015T120000"), sms("1", "x"), sms("2", "20261015T110000")]);
        assert_eq!(out.iter().map(|message| message.handle.as_str()).collect::<Vec<_>>(), ["2", "3"]);
        assert!(new_messages(&mut seen, vec![sms("2", "a")]).is_empty());
        assert_eq!(seen, HashSet::from(["2".to_owned()]));
        // Transient empty listing: nothing forgotten, nothing replayed afterwards.
        assert!(new_messages(&mut seen, vec![]).is_empty());
        assert!(new_messages(&mut seen, vec![sms("2", "a")]).is_empty());
    }

    #[test]
    fn listing_keeps_the_most_recent() {
        let messages: Vec<Sms> = (0..LIST_MAXIMUM + 3).rev().map(|i| sms(&i.to_string(), &format!("{i:08}"))).collect();
        let kept = newest(messages);
        assert_eq!(kept.len(), LIST_MAXIMUM);
        assert_eq!(kept.first().map(|message| message.handle.as_str()), Some("3"));
        assert_eq!(kept.last().map(|message| message.handle.clone()), Some((LIST_MAXIMUM + 2).to_string()));
    }
}
