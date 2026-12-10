//! Periodic read of the iPhone phonebook (PBAP), with a size probe between full reads.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, mpsc};

use crate::model::address::BluetoothAddress;
use crate::service::pbap;

/// First contacts read, after the profiles start.
const CONTACTS_DELAY: Duration = Duration::from_secs(10);

/// Full read: catches the edits of an existing contact, which the size probe does not see.
const CONTACTS_EVERY: Duration = Duration::from_hours(1);

/// Size probe of the phonebook between two full reads (additions and removals).
const CONTACTS_PROBE: Duration = Duration::from_mins(5);

/// Spaced out: each attempt may ask for authorisation again on the iPhone.
const CONTACTS_RETRY: Duration = Duration::from_mins(30);

/// iPhone contacts through PBAP: at startup and on each reconnection of the iPhone (`reconnected`),
/// when the phonebook size changes (probe every 5 min), otherwise every hour (30 min after a failure).
/// PBAP has no change notification and the iPhone leaves its version counters at zero: only the
/// size betrays a change, and the whole phonebook is read again.
/// An empty contact list (refusal, transfer without a file) does not replace the one already recorded.
/// `None` sent on every failure, for the PBAP indicator.
pub(super) async fn sync_contacts(address: BluetoothAddress, tx: mpsc::Sender<Option<Vec<(String, String)>>>, reconnected: Arc<Notify>) {
    tokio::time::sleep(CONTACTS_DELAY).await;
    loop {
        // No probe after a failure: each session may ask for authorisation again on the iPhone.
        let (list, wait, known) = match pbap::pull(&address).await {
            Ok(book) if book.contacts.is_empty() => {
                tracing::warn!("empty PBAP phonebook: stored contacts kept");
                (None, CONTACTS_RETRY, None)
            }
            Ok(book) => (Some(book.contacts), CONTACTS_EVERY, book.size),
            Err(error) => {
                tracing::warn!("PBAP phonebook (allow \"Sync Contacts\" on the iPhone?): {error}");
                (None, CONTACTS_RETRY, None)
            }
        };
        if tx.send(list).await.is_err() {
            return;
        }
        let due = tokio::time::Instant::now() + wait;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(due) => break,
                () = reconnected.notified() => {
                    tracing::info!("iPhone reconnected: contacts read again");
                    tokio::time::sleep(CONTACTS_DELAY).await;
                    break;
                }
                () = tokio::time::sleep(CONTACTS_PROBE), if known.is_some() => match pbap::size(&address).await {
                    Ok(count) if Some(count) != known => {
                        tracing::info!("phonebook size changed: contacts read again");
                        break;
                    }
                    Ok(_) => {}
                    // iPhone away: the next probe or the reconnection takes over.
                    Err(error) => tracing::debug!("PBAP size probe: {error}"),
                },
            }
        }
    }
}
