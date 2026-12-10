//! Adapter, search and pairing (`org.bluez.Adapter1`, `org.bluez.Agent1`), available with or without
//! a configured device: an actor fed by [`Setup::submit`], publishing its [`Out`] to the daemon.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use zbus::{Connection, ObjectPath, Variant, interface, proxy};

use crate::core::error::{Error, Queue, Result};
use crate::model::address::{ADAPTER, BluetoothAddress};
use crate::model::protocol::{Command, Nearby, Out};
use crate::service::bluez::{self, bounded, is_phone, property_bool};
use crate::service::ipc::Clients;

/// Agent object exported on the system bus.
const AGENT_PATH: &str = "/org/bluez_message/agent";
/// Simple BlueZ call (property, discovery).
const CALL: Duration = Duration::from_secs(3);
/// `Pair`, passkey confirmation included.
const PAIR: Duration = Duration::from_secs(60);
/// Wait for the user's answer to a passkey.
const ANSWER: Duration = Duration::from_secs(30);
/// Profile connection after pairing or on request.
const CONNECT: Duration = Duration::from_secs(30);
/// Search stopped after this delay.
const SEARCH: Duration = Duration::from_secs(60);
/// Adapter state reread every `REFRESH` ticks (1 s) while a client is connected.
const REFRESH: u32 = 5;
/// Pending commands.
const QUEUE: usize = 8;

#[proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
    fn set_discovery_filter(&self, filter: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
    #[zbus(property)]
    fn powered(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_powered(&self, value: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn discovering(&self) -> zbus::Result<bool>;
}

#[proxy(interface = "org.bluez.AgentManager1", default_service = "org.bluez", default_path = "/org/bluez")]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn unregister_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

/// Pairing in progress: its device and, while a passkey waits, the channel of the answer.
#[derive(Default)]
struct Pairing {
    target: Option<BluetoothAddress>,
    answer: Option<oneshot::Sender<bool>>,
}

type Shared = Arc<Mutex<Pairing>>;

/// Owner of `org.bluez` when the agent was last registered: the only caller the agent answers.
type Owner = Arc<Mutex<Option<String>>>;

fn lock(shared: &Shared) -> MutexGuard<'_, Pairing> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Pairing actor: commands in, events out (published by the daemon).
pub struct Setup {
    tx: mpsc::Sender<(Command, Option<mpsc::Sender<Out>>)>,
    task: JoinHandle<()>,
}

impl Setup {
    /// Exports the agent on `connection` (the only system connection of the pairing) and starts the actor;
    /// the agent is registered with BlueZ at each pairing (BlueZ may have restarted).
    ///
    /// # Errors
    /// Agent path refused by the object server.
    pub async fn start(connection: Connection, out: mpsc::UnboundedSender<Out>, clients: Clients) -> Result<Self> {
        let (pairing, bluez) = (Shared::default(), Owner::default());
        connection.object_server().at(AGENT_PATH, Agent { pairing: pairing.clone(), bluez: bluez.clone(), out: out.clone(), rt: tokio::runtime::Handle::current() }).await?;
        let adapter = AdapterProxy::builder(&connection).path(ADAPTER).cache_properties(zbus::proxy::CacheProperties::No).build().await?;
        let (tx, rx) = mpsc::channel(QUEUE);
        let actor = Actor { connection, adapter, out, clients, pairing, bluez, agent: false, search: None, adapter_state: None, found: None };
        Ok(Self { tx, task: tokio::spawn(actor.run(rx)) })
    }

    /// Queues a setup command ([`Command::is_setup`]); its error goes to `reply` only.
    ///
    /// # Errors
    /// [`Error::Busy`]: queue full or actor stopped.
    pub fn submit(&self, command: Command, reply: Option<mpsc::Sender<Out>>) -> Result<()> {
        self.tx.try_send((command, reply)).map_err(|_| Error::Busy(Queue::Setup))
    }

    /// Stops the search started here, cancels the pairing, unregisters the agent (5 s at most).
    pub async fn shutdown(self) {
        drop(self.tx);
        let mut task = self.task;
        if tokio::time::timeout(Duration::from_secs(5), &mut task).await.is_err() {
            task.abort();
        }
    }
}

struct Actor {
    connection: Connection,
    adapter: AdapterProxy<'static>,
    out: mpsc::UnboundedSender<Out>,
    clients: Clients,
    pairing: Shared,
    bluez: Owner,
    /// Agent registered with BlueZ at least once.
    agent: bool,
    /// End of the search started by this actor.
    search: Option<Instant>,
    /// Last published states, to publish only the changes.
    adapter_state: Option<Out>,
    found: Option<Out>,
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<(Command, Option<mpsc::Sender<Out>>)>) {
        let mut tasks = JoinSet::new();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ticks = 0u32;
        self.refresh().await;
        loop {
            tokio::select! {
                received = rx.recv() => {
                    let Some((command, reply)) = received else { break };
                    if let Err(error) = self.handle(command, reply.as_ref(), &mut tasks).await
                        && let Some(reply) = reply
                    {
                        let _ = reply.try_send(Out::Error { message: error.to_string() });
                    }
                    self.refresh().await;
                }
                _ = tick.tick() => {
                    ticks = ticks.wrapping_add(1);
                    if let Some(end) = self.search {
                        if Instant::now() >= end || self.clients.count() == 0 {
                            self.stop().await;
                            self.refresh().await;
                        } else {
                            self.scan().await;
                        }
                    }
                    if ticks.is_multiple_of(REFRESH) && self.clients.count() > 0 {
                        self.refresh().await;
                    }
                }
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
        tasks.shutdown().await;
        self.close().await;
    }

    async fn handle(&mut self, command: Command, reply: Option<&mpsc::Sender<Out>>, tasks: &mut JoinSet<()>) -> Result<()> {
        match command {
            Command::Powered { on } => bounded(CALL, self.adapter.set_powered(on)).await?,
            Command::Discover { on: true } => {
                // Classic Bluetooth only: phones (HFP, MAP) are BR/EDR. Filter refused: unfiltered search.
                let filter = HashMap::from([("Transport", Variant::from("bredr"))]);
                let _ = bounded(CALL, self.adapter.set_discovery_filter(filter)).await;
                match bounded(CALL, self.adapter.start_discovery()).await {
                    Err(error) if !bluez::is_error(&error, "org.bluez.Error.InProgress") => return Err(error),
                    _ => {}
                }
                self.search = Some(Instant::now() + SEARCH);
                self.found = None;
                self.scan().await;
            }
            Command::Discover { on: false } => self.stop().await,
            Command::Pair { address } => {
                {
                    let mut pairing = lock(&self.pairing);
                    if pairing.target.is_some() {
                        return Err(Error::PairingBusy);
                    }
                    pairing.target = Some(address.clone());
                }
                if let Err(error) = self.register().await {
                    *lock(&self.pairing) = Pairing::default();
                    return Err(error);
                }
                // The search slows down pairing.
                self.stop().await;
                tasks.spawn(pair(self.connection.clone(), address, self.pairing.clone(), self.out.clone()));
            }
            Command::Confirm { ok } => {
                let answer = lock(&self.pairing).answer.take().ok_or(Error::NoConfirmation)?;
                let _ = answer.send(ok);
            }
            Command::Connect { address } => {
                let (connection, reply) = (self.connection.clone(), reply.cloned());
                tasks.spawn(async move {
                    if let Err(error) = connect(&connection, &address).await
                        && let Some(reply) = reply
                    {
                        let _ = reply.send(Out::Error { message: error.to_string() }).await;
                    }
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Registers the agent (already registered: success).
    async fn register(&mut self) -> Result<()> {
        let am = AgentManagerProxy::new(&self.connection).await?;
        let path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        // BlueZ may have restarted since the last pairing: its new name is the one to trust.
        *self.bluez.lock().unwrap_or_else(PoisonError::into_inner) = bluez::bluez_owner(&self.connection).await;
        match bounded(CALL, am.register_agent(&path, "DisplayYesNo")).await {
            Err(error) if !bluez::is_error(&error, "org.bluez.Error.AlreadyExists") => return Err(error),
            _ => {}
        }
        self.agent = true;
        Ok(())
    }

    /// Stops the search started here (the one of another program stays).
    async fn stop(&mut self) {
        if self.search.take().is_some()
            && let Err(error) = bounded(CALL, self.adapter.stop_discovery()).await
        {
            tracing::debug!("StopDiscovery: {error}");
        }
    }

    /// Devices seen, phones first then by name; published if the list changed.
    async fn scan(&mut self) {
        let objs = match bounded(CALL, bluez::managed(&self.connection)).await {
            Ok(objects) => objects,
            Err(error) => {
                tracing::debug!("search: {error}");
                return;
            }
        };
        let mut found: Vec<Nearby> = bluez::devices(&objs)
            .map(|(address, device)| {
                let name = bluez::name(device, &address);
                Nearby::new(address, &name, property_bool(device, "Paired"), property_bool(device, "Connected"), is_phone(device))
            })
            .collect();
        found.sort_by_cached_key(|device| (!device.phone, device.name.to_lowercase()));
        let event = Out::found(found);
        if self.found.as_ref() != Some(&event) {
            self.found = Some(event.clone());
            let _ = self.out.send(event);
        }
    }

    /// Adapter state, published if it changed; unreadable: adapter absent.
    async fn refresh(&mut self) {
        let read = async { Ok::<_, Error>((self.adapter.powered().await?, self.adapter.discovering().await?)) };
        let event = match bounded(CALL, read).await {
            Ok((powered, discovering)) => Out::Adapter { present: true, powered, discovering },
            Err(_) => Out::Adapter { present: false, powered: false, discovering: false },
        };
        if matches!(event, Out::Adapter { powered: false, .. }) {
            self.search = None;
        }
        if self.adapter_state.as_ref() != Some(&event) {
            self.adapter_state = Some(event.clone());
            let _ = self.out.send(event);
        }
    }

    async fn close(&mut self) {
        let target = std::mem::take(&mut *lock(&self.pairing)).target;
        if let Some(address) = target
            && let Ok(device) = bluez::device(&self.connection, &address).await
        {
            let _ = bounded(CALL, device.cancel_pairing()).await;
        }
        self.stop().await;
        let path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        if self.agent
            && let Ok(am) = AgentManagerProxy::new(&self.connection).await
        {
            let _ = bounded(CALL, am.unregister_agent(&path)).await;
        }
        let _ = self.connection.object_server().remove::<Agent, _>(&path).await;
    }
}

/// `Pair` (already paired: success), `Trusted`, then `Out::Paired` and best-effort profile connection.
async fn pair(connection: Connection, address: BluetoothAddress, pairing: Shared, out: mpsc::UnboundedSender<Out>) {
    // Target released whatever ends the task: error, panic, or abort at shutdown.
    let release = Release(pairing, address.clone());
    let outcome = async {
        let device = bluez::device(&connection, &address).await?;
        match bounded(PAIR, device.pair()).await {
            Err(error) if !bluez::is_error(&error, "org.bluez.Error.AlreadyExists") => {
                // Timeout or failure: BlueZ may still hold the attempt (harmless error otherwise).
                let _ = bounded(CALL, device.cancel_pairing()).await;
                return Err(error);
            }
            _ => {}
        }
        // Trusted: the phone reconnects its profiles without authorization.
        bounded(CALL, device.set_trusted(true)).await?;
        Ok(device)
    }
    .await;
    drop(release);
    match outcome {
        Ok(device) => {
            let _ = out.send(Out::Paired { address, ok: true, error: None });
            if let Err(error) = bounded(CONNECT, device.connect()).await {
                tracing::debug!("connection after pairing: {error}");
            }
        }
        Err(error) => {
            tracing::info!("pairing failed: {error}");
            let _ = out.send(Out::Paired { address, ok: false, error: Some(error.to_string()) });
        }
    }
}

/// Resets the pairing in progress when dropped, unless a cancel already released it for a newer attempt.
struct Release(Shared, BluetoothAddress);

impl Drop for Release {
    fn drop(&mut self) {
        let mut pairing = lock(&self.0);
        if pairing.target.as_ref() == Some(&self.1) {
            *pairing = Pairing::default();
        }
    }
}

async fn connect(connection: &Connection, address: &BluetoothAddress) -> Result<()> {
    let device = bluez::device(connection, address).await?;
    bounded(CONNECT, device.connect()).await
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

fn rejected() -> AgentError {
    AgentError::Rejected("rejected by bluez-message".into())
}

/// `org.bluez.Agent1`: answers only for the device being paired here.
struct Agent {
    pairing: Shared,
    bluez: Owner,
    out: mpsc::UnboundedSender<Out>,
    /// zbus dispatches handlers on its own executor: tokio timers must run on this handle.
    rt: tokio::runtime::Handle,
}

impl Agent {
    fn is_target(&self, device: &ObjectPath<'_>) -> bool {
        lock(&self.pairing).target.as_ref().is_some_and(|target| target.path() == device.as_str())
    }

    /// The call comes from BlueZ (see [`bluez::is_bluez`]).
    fn called_by_bluez(&self, header: &zbus::message::Header<'_>) -> bool {
        let owner = self.bluez.lock().unwrap_or_else(PoisonError::into_inner);
        bluez::is_bluez(header.sender().map(zbus::names::UniqueName::as_str), owner.as_deref())
    }
}

// Signatures imposed by `org.bluez.Agent1` (zbus methods are async, unused arguments kept).
#[allow(clippy::unused_async, clippy::unused_async_trait_impl)]
#[interface(name = "org.bluez.Agent1")]
impl Agent {
    /// Passkey shown on the phone: accepted only if the user confirms it within 30 s.
    async fn request_confirmation(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: ObjectPath<'_>, passkey: u32) -> std::result::Result<(), AgentError> {
        if !self.called_by_bluez(&header) {
            return Err(rejected());
        }
        let rx = {
            let mut pairing = lock(&self.pairing);
            let ask = pairing.target.clone().filter(|target| target.path() == device.as_str()).and_then(|target| Out::confirm(target, passkey));
            let Some(ask) = ask else { return Err(rejected()) };
            let (tx, rx) = oneshot::channel();
            pairing.answer = Some(tx);
            let _ = self.out.send(ask);
            rx
        };
        let confirmed = self.rt.spawn(async move { matches!(tokio::time::timeout(ANSWER, rx).await, Ok(Ok(true))) });
        let confirmed = confirmed.await.unwrap_or(false);
        lock(&self.pairing).answer = None;
        if confirmed { Ok(()) } else { Err(rejected()) }
    }

    async fn request_authorization(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: ObjectPath<'_>) -> std::result::Result<(), AgentError> {
        if self.called_by_bluez(&header) && self.is_target(&device) { Ok(()) } else { Err(rejected()) }
    }

    async fn authorize_service(&self, #[zbus(header)] header: zbus::message::Header<'_>, device: ObjectPath<'_>, _uuid: &str) -> std::result::Result<(), AgentError> {
        if self.called_by_bluez(&header) && self.is_target(&device) { Ok(()) } else { Err(rejected()) }
    }

    /// PIN codes and typed passkeys are not supported (`DisplayYesNo`).
    async fn request_pin_code(&self, _device: ObjectPath<'_>) -> std::result::Result<String, AgentError> {
        Err(rejected())
    }

    async fn request_passkey(&self, _device: ObjectPath<'_>) -> std::result::Result<u32, AgentError> {
        Err(rejected())
    }

    async fn display_pin_code(&self, _device: ObjectPath<'_>, _pincode: &str) -> std::result::Result<(), AgentError> {
        Err(rejected())
    }

    async fn display_passkey(&self, _device: ObjectPath<'_>, _passkey: u32, _entered: u16) {}

    /// Request cancelled by BlueZ: the pending answer is dropped (the confirmation is rejected).
    async fn cancel(&self, #[zbus(header)] header: zbus::message::Header<'_>) {
        if self.called_by_bluez(&header) {
            lock(&self.pairing).answer = None;
        }
    }

    async fn release(&self, #[zbus(header)] header: zbus::message::Header<'_>) {
        if self.called_by_bluez(&header) {
            lock(&self.pairing).answer = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, BluetoothAddress, Mutex, Pairing, Release, lock};

    #[test]
    fn late_release_keeps_newer_target() {
        let (old, new): (BluetoothAddress, BluetoothAddress) = ("00:11:22:33:44:55".parse().unwrap(), "66:77:88:99:AA:BB".parse().unwrap());
        let shared = Arc::new(Mutex::new(Pairing { target: Some(new.clone()), answer: None }));
        drop(Release(shared.clone(), old));
        assert_eq!(lock(&shared).target.as_ref(), Some(&new), "cancelled attempt ending late");
        drop(Release(shared.clone(), new));
        assert!(lock(&shared).target.is_none());
    }
}
