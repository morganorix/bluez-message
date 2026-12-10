//! obexd OBEX sessions (session bus), shared by MAP and PBAP: opening, closing, transfer tracking.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::{Connection, ObjectPath, OwnedObjectPath, Variant, proxy};

use crate::core::error::{Error, Result};
use crate::model::address::BluetoothAddress;
use crate::service::bluez::bounded;

/// Bound of each obexd call outside transfers (session opening and closing, folder, listing).
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[proxy(interface = "org.bluez.obex.Client1", default_service = "org.bluez.obex", default_path = "/org/bluez/obex")]
trait Client {
    fn create_session(&self, dest: &str, arguments: HashMap<&str, Variant<'_>>) -> zbus::Result<OwnedObjectPath>;
    fn remove_session(&self, session: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[proxy(interface = "org.bluez.obex.Transfer1", default_service = "org.bluez.obex")]
trait Transfer {
    #[zbus(property)]
    fn status(&self) -> zbus::Result<String>;
    fn cancel(&self) -> zbus::Result<()>;
}

/// OBEX session opened to the iPhone for a profile (`map`, `pbap`).
pub struct Session {
    pub(crate) connection: Connection,
    pub(crate) path: OwnedObjectPath,
}

impl Session {
    /// Opens an obexd session to `address` for profile `target`, within [`CALL_TIMEOUT`]. On timeout, the
    /// private connection is dropped: obexd removes the sessions of a client that leaves the bus.
    ///
    /// # Errors
    /// Session bus unreachable, session refused or timeout.
    pub async fn open(address: &BluetoothAddress, target: &str) -> Result<Self> {
        bounded(CALL_TIMEOUT, async {
            let connection = Connection::session().await?;
            let client = ClientProxy::new(&connection).await?;
            let path = client.create_session(address.as_str(), HashMap::from([("Target", Variant::from(target))])).await?;
            Ok::<_, Error>(Self { connection, path })
        })
        .await
    }

    /// Closes the session, within [`CALL_TIMEOUT`] (past it, dropping the connection removes it).
    ///
    /// # Errors
    /// D-Bus or obexd error, or timeout.
    pub async fn close(self) -> Result<()> {
        bounded(CALL_TIMEOUT, async {
            let client = ClientProxy::new(&self.connection).await?;
            client.remove_session(&self.path).await
        })
        .await
    }

    /// Waits for the end of an OBEX transfer (`maximum` at most): success only if `complete` is seen.
    /// Subscribed to changes before the first read, nothing is missed even if the object disappears afterwards.
    ///
    /// # Errors
    /// [`Error::TransferFailed`], [`Error::TransferTimeout`] or D-Bus error.
    pub async fn wait_transfer(&self, path: OwnedObjectPath, maximum: Duration) -> Result<()> {
        let transfer = TransferProxy::builder(&self.connection).path(path).build().await?;
        let mut changes = transfer.receive_status_changed().await;
        let done = async {
            let mut status = transfer.status().await.map_err(|_| Error::TransferFailed)?;
            loop {
                match status.as_str() {
                    "complete" => return Ok(()),
                    "error" => return Err(Error::TransferFailed),
                    _ => {}
                }
                let Some(change) = changes.next().await else { return Err(Error::TransferFailed) };
                status = change.get().await.map_err(|_| Error::TransferFailed)?;
            }
        };
        let outcome = tokio::time::timeout(maximum, done).await;
        if outcome.is_err() {
            // Abandoned: stopped on the obexd side too, so that the next request does not find it busy.
            let _ = tokio::time::timeout(Duration::from_secs(2), transfer.cancel()).await;
        }
        outcome.map_err(|_| Error::TransferTimeout)?
    }
}
