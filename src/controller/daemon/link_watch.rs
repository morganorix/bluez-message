//! Watch of the Bluetooth link: rebuilds an incomplete link, reconnects a lost one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::{Notify, watch};

use crate::controller::engine::Nudge;
use crate::model::address::BluetoothAddress;
use crate::service::bluez;

const WATCH_EVERY: Duration = Duration::from_secs(20);

/// Retry when the BlueZ device is not found at startup.
const WATCH_INITIAL_RETRY: Duration = Duration::from_secs(300);

/// Faulty checks before a restart.
const WATCH_STRIKES: u32 = 2;
const WATCH_PAUSE: Duration = Duration::from_secs(120);
const WATCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Pause between `Disconnect` and `Connect` of a rebuilt link.
const WATCH_RESET_GAP: Duration = Duration::from_secs(2);

/// Interval of `Connect` attempts when the iPhone is not linked (`auto_connect` setting).
const WATCH_CONNECT_EVERY: Duration = Duration::from_secs(60);

/// Restarts without return to normal before giving up (HFP deliberately absent, iPhone taken elsewhere…).
const WATCH_TRIES: u32 = 3;

/// Delay before the first restart of an incomplete link, outside the strikes and the pause: an iPhone that
/// reconnects by itself often leaves its profiles unresolved until a `Connect` (measured: 2 s after it).
const WATCH_GRACE: Duration = Duration::from_secs(8);

/// What the link watch knows about the daemon.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Links {
    pub(super) hfp: bool,
    pub(super) call: bool,
    pub(super) auto_connect: bool,
}

/// Link watch counters.
#[derive(Debug, Default)]
struct LinkWatch {
    /// Consecutive faulty checks.
    strikes: u32,
    /// Restarts since the last return to normal.
    tries: u32,
    /// Last restart limited to `Connect`: the next one rebuilds the link.
    connected_once: bool,
    last: Option<Instant>,
    /// Start of the current incomplete state.
    bad_since: Option<Instant>,
    /// Early restart ([`WATCH_GRACE`]) already made for this incomplete state.
    early: bool,
}

impl LinkWatch {
    fn healthy(&mut self) {
        (self.strikes, self.connected_once, self.tries) = (0, false, 0);
        (self.bad_since, self.early) = (None, false);
    }

    /// Incomplete link: true if the early restart is due now (once per incomplete state).
    fn early_due(&mut self) -> bool {
        let since = *self.bad_since.get_or_insert_with(Instant::now);
        if self.early || since.elapsed() < WATCH_GRACE {
            return false;
        }
        self.early = true;
        true
    }

    /// Wait before the next check: [`WATCH_EVERY`], shortened to the early restart deadline.
    fn next_check(&self) -> Duration {
        match self.bad_since {
            Some(since) if !self.early => WATCH_GRACE.saturating_sub(since.elapsed()).min(WATCH_EVERY),
            _ => WATCH_EVERY,
        }
    }

    /// Faulty check: true if a restart is needed now (threshold reached, attempts left, pause elapsed).
    fn strike(&mut self) -> bool {
        self.strikes += 1;
        if self.strikes < WATCH_STRIKES || self.tries >= WATCH_TRIES || self.last.is_some_and(|since| since.elapsed() < WATCH_PAUSE) {
            return false;
        }
        self.tries += 1;
        true
    }

    fn retried(&mut self, reset: bool) {
        (self.strikes, self.connected_once, self.last) = (0, !reset, Some(Instant::now()));
    }
}

/// Device proxy, retried every [`WATCH_INITIAL_RETRY`] while the system bus refuses it.
pub(super) async fn phone(address: &BluetoothAddress) -> bluez::Phone {
    loop {
        match bluez::Phone::new(address).await {
            Ok(phone) => return phone,
            Err(error) => {
                tracing::warn!("Bluetooth watch: {error}");
                tokio::time::sleep(WATCH_INITIAL_RETRY).await;
            }
        }
    }
}

/// Link watch, on each change signalled by BlueZ and every [`WATCH_EVERY`]:
/// - iPhone not linked and `auto_connect`: `Connect` every [`WATCH_CONNECT_EVERY`] (out of range: silent failure);
/// - iPhone back (linked, profiles resolved): the MAP session is woken without waiting for its backoff,
///   and the contacts are read again (`reconnected`);
/// - linked without its profiles (no HFP or MAP, common after a spontaneous reconnection): `Connect`, then
///   first after [`WATCH_GRACE`], then on strikes, rebuilt link (`Disconnect` + `Connect`) if the profiles
///   still do not come back. Nothing during a call.
pub(super) async fn link_watch(address: BluetoothAddress, mut links: watch::Receiver<Links>, nudge: Nudge, reconnected: Arc<Notify>) {
    let phone = phone(&address).await;
    let mut changes = match phone.link_changes().await {
        Ok(changes) => Some(changes),
        Err(error) => {
            tracing::warn!("Bluetooth watch: {error}; polling only");
            None
        }
    };
    let mut watch = LinkWatch::default();
    let mut up = None;
    let mut last_connect: Option<Instant> = None;
    let mut tick = false;
    // Measurement of the profiles' return: (connected, resolved, HFP) logged on change, timed from `Connected`.
    let mut seen = None;
    let mut since: Option<Instant> = None;
    loop {
        let current = *links.borrow_and_update();
        let link = match phone.link().await {
            Ok(link) => link,
            Err(error) => {
                tracing::debug!("Bluetooth watch: {error}");
                tick = wait_link(&mut changes, &mut links, WATCH_EVERY).await;
                continue;
            }
        };
        if seen != Some((link, current.hfp)) {
            seen = Some((link, current.hfp));
            since = if link.connected { since.or_else(|| Some(Instant::now())) } else { None };
            let milliseconds = since.map(|start| start.elapsed().as_millis());
            tracing::debug!(connected = link.connected, resolved = link.resolved, hfp = current.hfp, milliseconds, "iPhone link state");
        }
        let now_up = link.connected && link.resolved;
        if now_up && up == Some(false) {
            tracing::info!("iPhone connected: MAP session woken up");
            nudge.nudge();
            reconnected.notify_one();
        }
        up = Some(now_up);
        if !link.connected {
            watch.healthy();
            if current.auto_connect && !current.call && last_connect.is_none_or(|connected_at| connected_at.elapsed() >= WATCH_CONNECT_EVERY) {
                last_connect = Some(Instant::now());
                match tokio::time::timeout(WATCH_TIMEOUT, phone.connect()).await {
                    Ok(Ok(())) => tracing::info!("iPhone connected automatically"),
                    Ok(Err(error)) => tracing::debug!("automatic connection: {error}"),
                    Err(_) => tracing::debug!("automatic connection: timed out"),
                }
                // Result (profiles resolved or not) reread right away.
                tick = false;
                continue;
            }
        } else if current.call || (link.resolved && current.hfp) {
            watch.healthy();
        } else if watch.early_due() {
            retry_link(&phone, &mut watch, link, current).await;
        } else if tick {
            // Only periodic checks count: a signal often precedes the profiles by a little.
            let retry = watch.strike();
            let milliseconds = since.map(|start| start.elapsed().as_millis());
            tracing::debug!(strikes = watch.strikes, tries = watch.tries, retry, milliseconds, "iPhone link incomplete at check");
            if retry {
                retry_link(&phone, &mut watch, link, current).await;
            }
        }
        tick = wait_link(&mut changes, &mut links, watch.next_check()).await;
    }
}

/// Waits for a link, setting or call change, at most `every`; true: delay elapsed.
async fn wait_link(
    changes: &mut Option<impl futures_util::Stream<Item = ()> + Unpin>,
    links: &mut watch::Receiver<Links>,
    every: Duration,
) -> bool {
    let signal = async {
        match changes.as_mut() {
            Some(stream) => stream.next().await.is_some(),
            None => std::future::pending().await,
        }
    };
    let ended = tokio::select! {
        () = tokio::time::sleep(every) => return true,
        alive = signal => !alive,
        Ok(()) = links.changed() => false,
    };
    if ended {
        // Stream ended (device gone): periodic wait only, without rereading it.
        tracing::debug!("Bluetooth watch: BlueZ signal stream ended");
        *changes = None;
    }
    false
}

/// Restarts the incomplete link: `Connect`, or rebuilt link if a `Connect` was not enough.
async fn retry_link(phone: &bluez::Phone, watch: &mut LinkWatch, link: bluez::Link, links: Links) {
    if watch.tries == WATCH_TRIES {
        tracing::warn!("iPhone link still incomplete: last retry until the iPhone reconnects");
    }
    // Profiles still absent after a `Connect`: the link is rebuilt. With profiles resolved
    // (HFP alone missing), only `Connect`: cutting would break the ongoing A2DP audio.
    let reset = watch.connected_once && !link.resolved;
    tracing::info!(resolved = link.resolved, hfp = links.hfp, reset, "iPhone link incomplete: retrying");
    let outcome = tokio::time::timeout(WATCH_TIMEOUT, async {
        if reset {
            phone.disconnect().await?;
            tokio::time::sleep(WATCH_RESET_GAP).await;
        }
        phone.connect().await
    })
    .await;
    match outcome {
        Ok(Ok(())) => tracing::info!("iPhone link restarted"),
        Ok(Err(error)) => tracing::warn!("iPhone link restart: {error}"),
        Err(_) => tracing::warn!("iPhone link restart: timed out"),
    }
    watch.retried(reset);
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn early_restart_once_after_grace() {
        let mut watch = LinkWatch::default();
        assert!(!watch.early_due());
        assert!(watch.next_check() <= WATCH_GRACE);
        watch.bad_since = Instant::now().checked_sub(WATCH_GRACE);
        assert!(watch.early_due());
        assert!(!watch.early_due());
        assert_eq!(watch.next_check(), WATCH_EVERY);
        watch.healthy();
        assert!(!watch.early_due());
    }
}
