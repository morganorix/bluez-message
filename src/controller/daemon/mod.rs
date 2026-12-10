//! The iPhone SMS/calls daemon run by `bluez-messaged`: holds the MAP + calls engine, notifies on behalf
//! of Navi (even with the window closed) and serves the state to clients (GUI) on the socket.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, mpsc, watch};

use crate::controller::engine::{Engine, KnownFull};
use crate::core::config;
use crate::core::error::{Channel, Error, Result};
use crate::model::address::BtAddr;
use crate::model::protocol::Out;
use crate::model::settings::Settings;
use crate::model::state::{Effect, State};
use crate::service::history::History;
use crate::service::history_reads::Reads;
use crate::service::microphone::MicHold;
use crate::service::notify;
use crate::service::setup::Setup;
use crate::service::window_launcher::Popin;
use crate::{core::paths, service::device, service::ipc, service::settings_store};

use battery::battery_watch;
use commands::settings_out;
use contacts::sync_contacts;
use link_watch::{Links, link_watch};

mod events;
mod commands;
mod contacts;
mod link_watch;
mod battery;

/// SMS and calls replayed at startup (the most recent ones).
const HISTORY: usize = 1000;

/// How often the retention period is applied.
const RETENTION_EVERY: Duration = Duration::from_hours(24);

/// Time during which a new outgoing call is refused after a dial.
const DIAL_GUARD: Duration = Duration::from_secs(5);

/// Maximum time of a reconnection requested from Settings.
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Wait for the notification thread at shutdown.
const NOTIFY_FLUSH: Duration = Duration::from_secs(1);

/// Outcome of [`run`].
pub enum Exit {
    Done,
    /// Device changed: restart the daemon.
    Restart,
}

/// What the command line gives the daemon.
pub struct Options {
    /// iPhone Bluetooth address; default: contents of ~/.config/bluez-message/device.
    pub addr: Option<BtAddr>,
    /// MAP polling period in seconds.
    pub interval: u64,
}

/// Runs the daemon until a signal ([`Exit::Done`]) or a device change ([`Exit::Restart`]).
///
/// # Errors
/// Startup failure: device, socket, D-Bus or history.
pub async fn run(args: Options) -> Result<Exit> {
    let fixed_addr = args.addr.is_some();
    // No device: setup mode (socket, settings and pairing only) until the wizard registers one.
    let addr = device::resolve_addr(args.addr)?;
    let settings = settings_store::load();
    let path = config::socket_path()?;
    let bound = ipc::bind(&path).await?;
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let (dev, mut events) = if let Some(addr) = addr {
        let history = open_history(&addr)?;
        let reads = Reads::spawn(history.reader()?);
        let (engine, events) = Engine::start_with(&addr, Duration::from_secs(args.interval), known_full(&history)?);
        (Some(Linked { addr, history, reads, engine }), Some(events))
    } else {
        tracing::info!("no device configured: setup mode");
        (None, None)
    };

    let (req_tx, mut requests) = mpsc::channel::<ipc::Request>(64);
    let hub = ipc::spawn_server(bound, req_tx.clone());
    let bus = zbus::Connection::system().await?;
    let (setup_tx, mut setup_events) = mpsc::unbounded_channel();
    let setup = Setup::start(bus, setup_tx, hub.clients()).await?;
    let (fx_tx, fx_rx) = std_mpsc::channel();
    let notifier = notify::spawn(fx_rx, move |cmd| {
        // Notification action (answer, reply…): lost if the queue is full or the daemon is stopping.
        if let Err(error) = req_tx.try_send((cmd, None)) {
            tracing::warn!("notification action dropped: {error}");
        }
    });
    tracing::info!(socket = %path.display(), "daemon ready");

    let (links_tx, links_rx) = watch::channel(Links::default());
    let mut daemon = Daemon {
        dev,
        fixed_addr,
        settings,
        state: State::default(),
        hub,
        windows: ipc::Windows::default(),
        setup,
        fx_tx,
        notifier,
        links_tx,
        mic: None,
        dialing: None,
        popin: Popin::default(),
        reconnecting: Arc::default(),
        recap: 0,
    };
    daemon.sync_links();
    daemon.start().await?;
    let mut daily = tokio::time::interval_at(tokio::time::Instant::now() + RETENTION_EVERY, RETENTION_EVERY);
    // Without a device the senders are dropped: the contacts branch stays disabled.
    let (ct_tx, mut contacts) = mpsc::channel(1);
    let (bat_tx, mut battery) = mpsc::channel(1);
    if let Some(dev) = &daemon.dev {
        tokio::spawn(battery_watch(dev.addr.clone(), bat_tx));
        let reconnected = Arc::new(Notify::new());
        tokio::spawn(sync_contacts(dev.addr.clone(), ct_tx, Arc::clone(&reconnected)));
        tokio::spawn(link_watch(dev.addr.clone(), links_rx, dev.engine.nudger(), reconnected));
    }
    let outcome = loop {
        tokio::select! {
            event = next(events.as_mut()) => {
                let Some(event) = event else { break Err(Error::Stopped(Channel::Engine)) };
                daemon.on_event(event).await;
            }
            Some(event) = setup_events.recv() => daemon.on_setup(event).await,
            Some(list) = contacts.recv() => daemon.on_contacts(list.as_deref()),
            Some(percent) = battery.recv() => daemon.apply_publish(Out::Battery { percent }),
            received = requests.recv() => {
                let Some((cmd, reply)) = received else { break Err(Error::Stopped(Channel::Commands)) };
                if let Some(exit) = daemon.on_request(cmd, reply).await {
                    break Ok(exit);
                }
            }
            _ = daily.tick() => daemon.apply_retention(),
            _ = term.recv() => break Ok(Exit::Done),
            _ = int.recv() => break Ok(Exit::Done),
        }
    };
    daemon.shutdown(&path).await;
    outcome
}

/// Next engine event; never resolves without a device.
async fn next(events: Option<&mut mpsc::UnboundedReceiver<Out>>) -> Option<Out> {
    match events {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// The device part of a command, or the error sent back to the requester.
fn need<T>(dev: Option<T>) -> Result<T> {
    dev.ok_or(Error::NoDevice)
}

/// SQLite history; unreadable database: the daemon runs anyway (in-memory history) rather than looping under systemd.
fn open_history(addr: &BtAddr) -> Result<History> {
    let db = paths::data_dir().ok_or(Error::NoHome)?.join("bluez-message/history.db");
    History::open(&db, addr)
        .or_else(|error| {
            tracing::error!("history {}: {error}; in-memory history for this session", db.display());
            History::memory(addr)
        })
}

/// Check of the MAP engine: full text of a cut SMS useless to fetch ([`History`]'s `full_unneeded`; own
/// read connection, the writes of the daemon loop are not blocked). A read error counts as "useful".
fn known_full(history: &History) -> Result<KnownFull> {
    let reader = std::sync::Mutex::new(history.reader()?);
    Ok(Box::new(move |sms, sent| {
        let Ok(reader) = reader.lock() else { return false };
        reader.full_unneeded(sms, sent).unwrap_or_else(|error| {
            tracing::warn!("history (full text): {error}");
            false
        })
    }))
}

/// What exists only once a device is configured.
struct Linked {
    addr: BtAddr,
    history: History,
    /// Slow reads of `history`, away from the daemon loop.
    reads: Reads,
    engine: Engine,
}

/// Daemon state: device (engine, history), setup, call state and clients; one method per event or command.
struct Daemon {
    /// `None`: setup mode, the device commands are refused.
    dev: Option<Linked>,
    /// Address given as an argument: changing device is refused.
    fixed_addr: bool,
    settings: Settings,
    state: State,
    hub: ipc::Hub,
    /// Main windows receiving [`Out::Open`].
    windows: ipc::Windows,
    /// Adapter, search and pairing (both modes).
    setup: Setup,
    /// Effects towards Navi notifications.
    fx_tx: std_mpsc::Sender<Effect>,
    /// Notification thread, joined at shutdown so that `CloseAll` is applied before an `exec`.
    notifier: std::thread::JoinHandle<()>,
    /// State seen by the link watch.
    links_tx: watch::Sender<Links>,
    /// PC microphone muted by the bubble: restored at the end of the call.
    mic: Option<MicHold>,
    /// Last dial, for [`DIAL_GUARD`].
    dialing: Option<Instant>,
    popin: Popin,
    /// Reconnection requested from Settings in progress (only one at a time).
    reconnecting: Arc<AtomicBool>,
    /// Received SMS, unread on the iPhone, inserted by the current listing: summed up in one notification.
    recap: usize,
}

impl Daemon {
    /// Publishes to the clients, the current call state deciding what the snapshot keeps.
    fn publish(&self, event: Out) {
        self.hub.publish(event, self.state.call.is_idle());
    }

    /// Applies to the daemon state, then publishes.
    fn apply_publish(&mut self, event: Out) {
        self.state.apply(event.clone());
        self.publish(event);
    }

    fn addr(&self) -> Option<&BtAddr> {
        self.dev.as_ref().map(|device| &device.addr)
    }

    /// Settings, retention, then the local history: the snapshot replays it to each client.
    async fn start(&mut self) -> Result<()> {
        self.apply_publish(settings_out(&self.settings, self.addr()).await);
        if self.dev.is_none() {
            return Ok(());
        }
        // Failure logged: the history keeps its former keys.
        let _ = self.rekey(self.state.home());
        if let Some(count) = self.purge_old() {
            tracing::info!(rows = count, "history: retention applied");
        }
        for event in need(self.dev.as_ref())?.history.load(HISTORY).map_err(|error| Error::History(Box::new(error.into())))? {
            self.state.apply(event.clone());
            self.hub.publish(event, true);
        }
        Ok(())
    }

    async fn shutdown(self, socket: &Path) {
        // Pairing cancelled and agent unregistered before the engine stops.
        self.setup.shutdown().await;
        if let Some(dev) = self.dev {
            dev.engine.shutdown().await;
        }
        // Socket removed before the lock is released (held by `hub`).
        let _ = std::fs::remove_file(socket);
        drop(self.hub);
        if let Some(held) = self.mic {
            held.restore().await;
        }
        // Pending effects (`CloseAll`) applied; bounded: a stuck notification server does not block the stop.
        drop(self.fx_tx);
        let notifier = tokio::task::spawn_blocking(move || self.notifier.join());
        if tokio::time::timeout(NOTIFY_FLUSH, notifier).await.is_err() {
            tracing::warn!("notifications: not flushed in time");
        }
    }
}
