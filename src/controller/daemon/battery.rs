//! Periodic read of the iPhone battery level.

use std::time::Duration;

use tokio::sync::mpsc;

use crate::model::address::BluetoothAddress;

use super::link_watch::phone;

/// Battery level reread without signal (`Battery1` appears without `PropertiesChanged`).
const BATTERY_EVERY: Duration = Duration::from_mins(1);

/// Follows the phone's battery level and sends each change (`None`: unknown).
pub(super) async fn battery_watch(address: BluetoothAddress, tx: mpsc::Sender<Option<u8>>) {
    let phone = phone(&address).await;
    let mut changes = match phone.battery_changes().await {
        Ok(connection) => Some(connection),
        Err(error) => {
            tracing::warn!("battery watch: {error}; polling only");
            None
        }
    };
    let mut last = None;
    loop {
        let level = phone.battery().await;
        if last != Some(level) {
            last = Some(level);
            tracing::debug!(level, "battery level");
            if tx.send(level).await.is_err() {
                return;
            }
        }
        match changes.as_mut() {
            Some(connection) => {
                // Stream ended (connection lost): polling only.
                if let Ok(None) = tokio::time::timeout(BATTERY_EVERY, futures_util::StreamExt::next(connection)).await {
                    changes = None;
                }
            }
            None => tokio::time::sleep(BATTERY_EVERY).await,
        }
    }
}
