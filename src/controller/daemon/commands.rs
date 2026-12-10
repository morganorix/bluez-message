//! Client commands handled by the daemon: reads, sends, settings, device, history upkeep.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::core::error::{Error, Field, Refusal, Result, Store};
use crate::model::address::BtAddr;
use crate::model::protocol::{Cmd, ConvFlags, Item, Out};
use crate::model::settings::Settings;
use crate::model::state::Effect;
use crate::service::history_reads::Job;
use crate::service::microphone::toggle_mute;
use crate::service::window_launcher::open_window;
use crate::{core::i18n, model::numbering, service::bluez, service::device, service::settings_store, t};

use super::{DIAL_GUARD, Daemon, Exit, HISTORY, RECONNECT_TIMEOUT, need};

impl Daemon {
    /// Command from a client (or a notification); `Some`: the daemon must stop or restart.
    pub(super) async fn on_request(&mut self, cmd: Cmd, reply: Option<mpsc::Sender<Out>>) -> Option<Exit> {
        let res = match cmd {
            Cmd::Mute => self.mute().await,
            Cmd::MarkRead { key, until } => self.read_on_pc(key, until),
            cmd @ Cmd::Dial { .. } => self.dial(cmd),
            Cmd::Delete { key, item } => self.delete(key, item),
            Cmd::ConvFlags { key, flags } => self.set_conv(key, flags),
            Cmd::Settings { settings } => self.set_settings(settings).await,
            Cmd::Reconnect => self.reconnect(reply.clone()),
            Cmd::SetDevice { addr } => match self.set_device(&addr).await {
                Ok(true) => {
                    // No trace of the former device left on the desktop.
                    let _ = self.fx_tx.send(Effect::CloseAll);
                    return Some(Exit::Restart);
                }
                Ok(false) => Ok(()),
                Err(error) => Err(error),
            },
            Cmd::Forget { addr } => self.forget(&addr).await,
            Cmd::PurgeHidden => self.purge_hidden(reply.as_ref()),
            Cmd::Search { query, before } => self.read(reply.as_ref(), Job::Search { query, before }),
            Cmd::Older { key, before, limit } => self.read(reply.as_ref(), Job::Older { key, before, limit: usize::try_from(limit).unwrap_or(usize::MAX) }),
            Cmd::ClearHistory => self.clear_history(),
            Cmd::Export { key } => {
                if let (Err(error), Some(reply)) = (self.export(key, reply.as_ref()), reply.as_ref()) {
                    let _ = reply.try_send(Out::ExportFailed { msg: error.to_string() });
                }
                Ok(())
            }
            Cmd::Open { number } => open_window(number.as_deref(), &mut self.windows),
            Cmd::Window => {
                if let Some(window) = reply.clone() {
                    self.windows.add(window, Instant::now());
                }
                Ok(())
            }
            cmd if cmd.is_setup() => self.setup.submit(cmd, reply.clone()),
            cmd => need(self.dev.as_ref()).and_then(|device| device.engine.submit(cmd)),
        };
        if let Err(error) = res {
            let msg = error.to_string();
            tracing::warn!("command rejected: {msg}");
            if let Some(reply) = reply {
                let _ = reply.try_send(Out::Error { msg });
            }
        }
        None
    }

    async fn mute(&mut self) -> Result<()> {
        for event in toggle_mute(&mut self.state, &mut self.mic).await? {
            let _ = self.fx_tx.send(event);
        }
        self.publish(Out::Muted { on: self.state.call.muted });
        Ok(())
    }

    /// Only a known conversation, up to its last item at most: `reads` stays bounded.
    pub(super) fn mark_read(&mut self, key: String, until: String) -> Result<()> {
        let dev = need(self.dev.as_ref())?;
        if self.state.conv(&key).is_none_or(|conversation| until.get(..15) > conversation.last_stamp().get(..15)) {
            return Err(Error::Refused(Refusal::ReadMark));
        }
        if let Err(error) = dev.history.mark_read(&key, &until) {
            tracing::warn!("history (read): {error}");
        }
        self.apply_publish(Out::Read { key, until });
        Ok(())
    }

    /// Conversation read in a window: recorded, then marked read on the iPhone too. Read marks coming
    /// from the iPhone ([`Daemon::on_flags`]) do not go back to it.
    fn read_on_pc(&mut self, key: String, until: String) -> Result<()> {
        let (read_key, read_until) = (key.clone(), until.clone());
        self.mark_read(key, until)?;
        if let Some(dev) = self.dev.as_ref() {
            dev.engine.mark_read_on_phone(read_key, read_until, self.state.home());
        }
        Ok(())
    }

    /// `phase` stays `Idle` until the first HFP event: a recent dial also blocks.
    fn dial(&mut self, cmd: Cmd) -> Result<()> {
        if !self.state.hfp_up || !self.state.call.is_idle() || self.dialing.is_some_and(|dialed_at| dialed_at.elapsed() < DIAL_GUARD) {
            return Err(Error::Refused(Refusal::CallUnavailable));
        }
        need(self.dev.as_ref())?.engine.submit(cmd).inspect(|()| self.dialing = Some(Instant::now()))
    }

    /// Only a known conversation can be flagged: `convs` stays bounded.
    pub(super) fn set_conv(&mut self, key: String, flags: ConvFlags) -> Result<()> {
        let dev = need(self.dev.as_ref())?;
        if flags != ConvFlags::default() && self.state.conv(&key).is_none() {
            return Err(Error::Invalid(Field::Conversation));
        }
        if let Err(error) = dev.history.set_conv(&key, flags) {
            tracing::warn!("history (conversation): {error}");
            return Err(Error::NotSaved(Store::ConvState));
        }
        self.apply_publish(Out::Conv { key, flags });
        Ok(())
    }

    /// Local history only: nothing is erased on the iPhone.
    fn delete(&mut self, key: String, item: Option<Item>) -> Result<()> {
        match need(self.dev.as_ref())?.history.delete(&key, item.as_ref()) {
            Ok(_) => {
                self.apply_publish(Out::Deleted { key, item });
                Ok(())
            }
            Err(error) => {
                tracing::warn!("history (delete): {error}");
                Err(Error::NotSaved(Store::Delete))
            }
        }
    }

    async fn set_settings(&mut self, new: Settings) -> Result<()> {
        let new = new.rebase(&self.settings)?;
        // Other country: conversations regrouped before anything changes; failure: settings refused.
        let old_home = self.state.home();
        let regrouped = self.rekey(numbering::home(new.country.as_deref(), new.lang.as_deref(), i18n::system_locale("LC_TELEPHONE").as_deref()))?;
        if let Err(error) = settings_store::save(&new) {
            tracing::warn!("settings: {error}");
            if regrouped {
                let _ = self.rekey(old_home);
            }
            return Err(Error::NotSaved(Store::Settings));
        }
        let purge = new.retention_days.is_some() && new.retention_days != self.settings.retention_days;
        if new.lang != self.settings.lang {
            i18n::set_lang(new.lang.as_deref());
        }
        self.settings = new;
        self.sync_links();
        self.apply_publish(settings_out(&self.settings, self.addr()).await);
        if regrouped && let Err(error) = self.reload() {
            tracing::warn!("history (reload): {error}");
        }
        if purge {
            self.apply_retention();
        }
        Ok(())
    }

    /// Grouping keys of the history aligned on the country `home` numbers are read with; `true` if they changed.
    pub(super) fn rekey(&mut self, home: Option<numbering::Id>) -> Result<bool> {
        let Some(dev) = self.dev.as_mut() else { return Ok(false) };
        match dev.history.rekey(home) {
            Ok(changed) => {
                if changed {
                    tracing::info!(country = home.map(numbering::code).unwrap_or_default(), "history: numbers regrouped");
                }
                Ok(changed)
            }
            Err(error) => {
                tracing::error!("history (keys): {error}");
                Err(Error::History(Box::new(error)))
            }
        }
    }

    /// Restarts the link in the background; the result goes to the requester only.
    fn reconnect(&self, reply: Option<mpsc::Sender<Out>>) -> Result<()> {
        let addr = need(self.addr())?.clone();
        if !self.state.call.is_idle() {
            return Err(Error::Refused(Refusal::InCall));
        }
        if self.reconnecting.swap(true, Ordering::AcqRel) {
            return Err(Error::Refused(Refusal::ReconnectRunning));
        }
        let running = Arc::clone(&self.reconnecting);
        tokio::spawn(async move {
            let outcome = match bluez::Phone::new(&addr).await {
                Ok(phone) => phone.reconnect(RECONNECT_TIMEOUT).await,
                Err(error) => Err(error),
            };
            running.store(false, Ordering::Release);
            let event = match outcome {
                Ok(()) => Out::Info { msg: t!("iPhone reconnected").to_owned() },
                Err(error) => Out::Error { msg: t!("reconnection failed: {0}", error) },
            };
            if let Some(reply) = reply {
                let _ = reply.send(event).await;
            }
        });
        Ok(())
    }

    /// Registers another paired iPhone; `Ok(true)`: the daemon must restart to follow it.
    /// Removes a paired device from BlueZ; the configured one is refused. Paired devices republished.
    async fn forget(&mut self, addr: &BtAddr) -> Result<()> {
        if self.addr() == Some(addr) {
            return Err(Error::Refused(Refusal::DeviceInUse));
        }
        let known = bluez::paired().await.is_ok_and(|device| device.iter().any(|device| device.addr == *addr));
        if !known {
            return Err(Error::Refused(Refusal::UnknownDevice));
        }
        let conn = zbus::Connection::system().await?;
        bluez::remove_device(&conn, addr).await?;
        tracing::info!("device removed from BlueZ");
        self.apply_publish(settings_out(&self.settings, self.addr()).await);
        Ok(())
    }

    async fn set_device(&self, new: &BtAddr) -> Result<bool> {
        if self.fixed_addr {
            return Err(Error::Refused(Refusal::AddressFromCli));
        }
        if !self.state.call.is_idle() {
            return Err(Error::Refused(Refusal::InCall));
        }
        let known = bluez::paired().await.is_ok_and(|device| device.iter().any(|device| device.addr == *new));
        if !known {
            return Err(Error::Refused(Refusal::UnknownDevice));
        }
        if self.addr() == Some(new) {
            return Ok(false);
        }
        device::write_device(new).map_err(Error::DeviceNotSaved)?;
        tracing::info!("device changed: restarting");
        Ok(true)
    }

    /// Queues a slow read for the read task, which answers `reply`; from a notification (no reply), nothing to do.
    fn read(&self, reply: Option<&mpsc::Sender<Out>>, job: Job) -> Result<()> {
        let dev = need(self.dev.as_ref())?;
        let Some(reply) = reply else { return Ok(()) };
        dev.reads.submit(job, reply.clone()).map_err(Error::Reads)
    }

    /// Writes the history to the download folder (home folder without one): never a path from the IPC.
    /// A refusal is answered as [`Out::ExportFailed`] by the caller.
    fn export(&self, key: Option<String>, reply: Option<&mpsc::Sender<Out>>) -> Result<()> {
        let dev = need(self.dev.as_ref())?;
        if key.as_deref().is_some_and(|key| self.state.conv(key).is_none()) {
            return Err(Error::Invalid(Field::Conversation));
        }
        let dir = dirs::download_dir().filter(|directory| directory.is_dir()).or_else(dirs::home_dir).ok_or(Error::NoHome)?;
        let Some(reply) = reply.cloned() else { return Ok(()) };
        let (reads, addr) = (dev.reads.clone(), dev.addr.clone());
        // Device name read from BlueZ away from the daemon loop (3 s at most).
        tokio::spawn(async move {
            let device = bluez::alias(&addr).await;
            if let Err(error) = reads.submit(Job::Export { key, dir, device }, reply.clone()) {
                let _ = reply.try_send(Out::ExportFailed { msg: error.msg() });
            }
        });
        Ok(())
    }

    fn purge_hidden(&mut self, reply: Option<&mpsc::Sender<Out>>) -> Result<()> {
        match need(self.dev.as_mut())?.history.purge_hidden() {
            Ok(count) => {
                tracing::info!(rows = count, "history: deleted items purged");
                if let Some(reply) = reply {
                    let _ = reply.try_send(Out::Info { msg: t!("{0} deleted item(s) purged", count) });
                }
                Ok(())
            }
            Err(error) => {
                tracing::warn!("history (purge): {error}");
                Err(Error::NotSaved(Store::Purge))
            }
        }
    }

    fn clear_history(&mut self) -> Result<()> {
        match need(self.dev.as_mut())?.history.clear() {
            Ok(()) => {
                tracing::info!("history cleared");
                self.apply_publish(Out::Cleared);
                Ok(())
            }
            Err(error) => {
                tracing::warn!("history (clear): {error}");
                Err(Error::NotSaved(Store::Clear))
            }
        }
    }

    /// Applies the retention period; `Some(rows erased)`, `None` without a period or on error.
    pub(super) fn purge_old(&mut self) -> Option<usize> {
        let days = self.settings.retention_days?;
        self.dev
            .as_mut()?
            .history
            .purge_before(&crate::core::support::timestamp::ago(u64::from(days) * 86_400))
            .inspect_err(|error| tracing::warn!("history (retention): {error}"))
            .ok()
    }

    /// Retention applied; if rows are gone, the history is republished.
    pub(super) fn apply_retention(&mut self) {
        if self.purge_old().is_some_and(|count| count > 0)
            && let Err(error) = self.reload()
        {
            tracing::warn!("history (reload): {error}");
        }
    }

    /// Republishes the history after a purge: clients clear their threads then receive what remains.
    fn reload(&mut self) -> rusqlite::Result<()> {
        let Some(dev) = self.dev.as_ref() else { return Ok(()) };
        let idle = self.state.call.is_idle();
        self.state.apply(Out::Cleared);
        self.hub.publish(Out::Cleared, idle);
        for event in dev.history.load(HISTORY)? {
            self.state.apply(event.clone());
            self.hub.publish(event, idle);
        }
        Ok(())
    }
}

/// Settings published to the clients: languages and paired devices reread each time.
pub(super) async fn settings_out(settings: &Settings, addr: Option<&BtAddr>) -> Out {
    let devices = bluez::paired().await.unwrap_or_else(|error| {
        tracing::warn!("paired devices: {error}");
        vec![]
    });
    let lang = settings.lang.as_deref();
    let sys = i18n::system_locale("LC_TELEPHONE");
    let home = numbering::home(settings.country.as_deref(), lang, sys.as_deref()).map(numbering::code);
    let auto = numbering::home(None, lang, sys.as_deref()).map(numbering::code);
    Out::Settings { settings: settings.clone(), langs: i18n::available(), devices, device: addr.cloned(), home, auto }
}
