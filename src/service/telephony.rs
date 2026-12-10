//! Calls through the `org.pipewire.Telephony` service (session bus): PipeWire holds the HFP profile
//! (role `hfp_hf`) and the SCO audio; this module only tracks calls and drives them.
//! States are translated into [`HandsFreeEvent`] to keep the interface's call state machine.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::message::Type;
use zbus::{Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, fdo};

use crate::core::error::{Error, Result};
use crate::model::address::BluetoothAddress;
use crate::model::call::{HandsFreeEvent, Indicator};
use crate::model::phone::clean;
use crate::service::bluez::property_string;
use crate::service::hfp::{HandsFreeCommand, mask};
use crate::translate;

const SERVICE: &str = "org.pipewire.Telephony";
const ROOT: &str = "/org/pipewire/Telephony";
const AUDIO_GATEWAY_INTERFACE: &str = "org.pipewire.Telephony.AudioGateway1";
const CALL_INTERFACE: &str = "org.pipewire.Telephony.Call1";
const OBJECT_MANAGER_INTERFACE: &str = "org.freedesktop.DBus.ObjectManager";
const RETRY: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const MAXIMUM_CALLS: usize = 8;
const MAXIMUM_NUMBER: usize = 64;
/// Signals queued before the oldest are dropped (silently: a resync covers calls in progress).
const QUEUED: NonZeroUsize = NonZeroUsize::new(64).unwrap();

type Properties = HashMap<String, OwnedVariant>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

/// AG whose `Address` matches `address` (case ignored: the address read is normalised).
fn pick_audio_gateway(objs: &Objects, address: &BluetoothAddress) -> Option<OwnedObjectPath> {
    objs.iter()
        .find(|(_, ifs)| ifs.get(AUDIO_GATEWAY_INTERFACE).and_then(|properties| property_string(properties, "Address")).is_some_and(|reported| reported.parse::<BluetoothAddress>().is_ok_and(|parsed| parsed == *address)))
        .map(|(path, _)| path.clone())
}

/// `State` of a Telephony call; unknown state kept as is (bounded).
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallState {
    Incoming,
    Dialing,
    Alerting,
    Active,
    Held,
    Waiting,
    Disconnected,
    Other(String),
}

impl CallState {
    fn parse(state: &str) -> Self {
        match state {
            "incoming" => Self::Incoming,
            "dialing" => Self::Dialing,
            "alerting" => Self::Alerting,
            "active" => Self::Active,
            "held" => Self::Held,
            "waiting" => Self::Waiting,
            "disconnected" => Self::Disconnected,
            _ => Self::Other(state.chars().take(MAXIMUM_NUMBER).collect()),
        }
    }

    /// Priority for the displayed call; `None`: not displayed (`waiting`, unknown).
    fn rank(&self) -> Option<u8> {
        match self {
            Self::Active => Some(0),
            Self::Held => Some(1),
            Self::Dialing => Some(2),
            Self::Alerting => Some(3),
            Self::Incoming => Some(4),
            _ => None,
        }
    }

    /// In conversation (answered, possibly put on hold).
    fn is_up(&self) -> bool {
        matches!(self, Self::Active | Self::Held)
    }
}

fn indicator(name: Indicator, value: u8) -> HandsFreeEvent {
    HandsFreeEvent::Indicator { name, value }
}

/// Events of a call state; `None` for a state with no effect (`waiting`, unknown).
fn call_events(state: &CallState, number: &str) -> Option<Vec<HandsFreeEvent>> {
    Some(match state {
        CallState::Incoming if number.is_empty() => vec![HandsFreeEvent::IncomingCall],
        CallState::Incoming => vec![HandsFreeEvent::IncomingCall, HandsFreeEvent::Clip { number: number.into() }],
        // The number follows, otherwise an unanswered outgoing call ends without one and is not logged.
        CallState::Dialing | CallState::Alerting => {
            let setup = if *state == CallState::Dialing { 2 } else { 3 };
            let mut events = vec![indicator(Indicator::CallSetup, setup)];
            if !number.is_empty() {
                events.push(HandsFreeEvent::Clip { number: number.into() });
            }
            events
        }
        // HFP order: call=1 before callsetup=0, otherwise the client state closes the call and loses the number;
        // the number follows, for a client discovering the call already in progress.
        CallState::Active | CallState::Held => vec![indicator(Indicator::Call, 1), indicator(Indicator::CallSetup, 0), HandsFreeEvent::Clip { number: number.into() }],
        CallState::Disconnected => end_events(),
        CallState::Waiting | CallState::Other(_) => return None,
    })
}

fn end_events() -> Vec<HandsFreeEvent> {
    vec![indicator(Indicator::CallSetup, 0), indicator(Indicator::Call, 0)]
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    state: CallState,
    number: String,
    /// First seen already in conversation, without ringing or dialing: an app call (`CallKit`: Discord, Element…)
    /// that the iPhone routes over HFP. Neither shown nor recorded; also hides a cellular call already up when the
    /// link comes back.
    app: bool,
}

/// Tracked state: selected AG, its calls, and the call last reported (only its changes emit).
#[derive(Debug, Default)]
struct Tracker {
    audio_gateway: Option<OwnedObjectPath>,
    calls: HashMap<OwnedObjectPath, Call>,
    shown: Option<Call>,
    /// Last secondary calls reported (put on hold, waiting to be answered).
    lines: Lines,
}

/// Secondary calls: the displayed call is on hold, number put on hold, number waiting for an answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Lines {
    hold: bool,
    held: Option<String>,
    waiting: Option<String>,
}

impl Lines {
    fn event(&self) -> HandsFreeEvent {
        HandsFreeEvent::Lines { hold: self.hold, held: self.held.clone(), waiting: self.waiting.clone() }
    }
}

impl Tracker {
    /// A call is tracked or displayed: periodic resync, since a queue overflow loses signals unseen.
    fn busy(&self) -> bool {
        !self.calls.is_empty() || self.shown.is_some()
    }

    fn owns_call(&self, path: &str) -> bool {
        self.audio_gateway.as_ref().is_some_and(|audio_gateway| path.strip_prefix(audio_gateway.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }

    /// Events of the switch from the previous displayed call to the current priority call.
    fn emit(&mut self) -> Vec<HandsFreeEvent> {
        let current = self
            .calls
            .values()
            .filter(|call| !call.app)
            .filter_map(|call| call.state.rank().map(|rank| (rank, call)))
            .min_by(|(first_rank, first), (second_rank, second)| first_rank.cmp(second_rank).then_with(|| first.number.cmp(&second.number)))
            .map(|(_, call)| call.clone());
        // Secondary: a call put on hold behind the displayed call, a second ringing call.
        let other = |state: CallState| self.calls.values().filter(|call| !call.app && call.state == state).map(|call| call.number.clone()).min();
        let lines = match &current {
            Some(call) if call.state == CallState::Held => Lines { hold: true, held: None, waiting: other(CallState::Waiting) },
            Some(_) => Lines { hold: false, held: other(CallState::Held), waiting: other(CallState::Waiting) },
            None => Lines::default(),
        };
        let mut events = vec![];
        if current != self.shown {
            let up = |call: &Option<Call>| call.as_ref().is_some_and(|call| call.state.is_up());
            events = match &current {
                // No call in conversation any more, another rings or dials: close the old one first.
                Some(call) if up(&self.shown) && !up(&current) => {
                    let mut closing = end_events();
                    closing.extend(call_events(&call.state, &call.number).unwrap_or_default());
                    closing
                }
                Some(call) => call_events(&call.state, &call.number).unwrap_or_default(),
                None => end_events(),
            };
            self.shown = current;
        }
        if lines != self.lines {
            events.push(lines.event());
            self.lines = lines;
        }
        events
    }

    fn set_audio_gateway(&mut self, path: OwnedObjectPath) -> Vec<HandsFreeEvent> {
        tracing::debug!(audio_gateway = path.as_str(), "HFP audio gateway added");
        self.audio_gateway = Some(path);
        self.calls.clear();
        self.shown = None;
        self.lines = Lines::default();
        vec![HandsFreeEvent::Connected, HandsFreeEvent::ServiceLevelConnectionReady]
    }

    /// AG or service lost: possible end of call then `Disconnected`.
    fn lose_audio_gateway(&mut self) -> Vec<HandsFreeEvent> {
        if self.audio_gateway.take().is_none() {
            return vec![];
        }
        tracing::debug!("HFP audio gateway lost");
        self.calls.clear();
        let mut events = self.emit();
        events.push(HandsFreeEvent::Disconnected);
        events
    }

    fn upsert_call(&mut self, path: &OwnedObjectPath, properties: &Properties) -> Vec<HandsFreeEvent> {
        if !self.owns_call(path.as_str()) {
            return vec![];
        }
        let state = property_string(properties, "State");
        // Unknown call: created only on a real state, otherwise an `Other("")` entry would never be removed.
        if !self.calls.contains_key(path) && (matches!(state, None | Some("disconnected")) || self.calls.len() >= MAXIMUM_CALLS) {
            return vec![];
        }
        let app = matches!(state, Some("active" | "held"));
        let call = self.calls.entry(path.clone()).or_insert_with(|| Call { state: CallState::Other(String::new()), number: String::new(), app });
        if let Some(number) = property_string(properties, "LineIdentification") {
            call.number = clean(number, false).chars().take(MAXIMUM_NUMBER).collect();
        }
        if let Some(reported) = state {
            call.state = CallState::parse(reported);
        }
        tracing::debug!(path = path.as_str(), state = ?call.state, number = mask(&call.number), app = call.app, "call");
        if call.state == CallState::Disconnected {
            self.calls.remove(path);
        }
        self.emit()
    }

    fn remove_call(&mut self, path: &OwnedObjectPath) -> Vec<HandsFreeEvent> {
        if self.calls.remove(path).is_none() {
            return vec![];
        }
        self.emit()
    }

    fn on_signal(&mut self, message: &Message, address: &BluetoothAddress) -> Vec<HandsFreeEvent> {
        let header = message.header();
        let (Some(interface), Some(member), Some(path)) = (header.interface(), header.member(), header.path()) else { return vec![] };
        match (interface.as_str(), member.as_str()) {
            (OBJECT_MANAGER_INTERFACE, "InterfacesAdded") => {
                let Ok((object, ifs)) = message.body().deserialize::<(OwnedObjectPath, HashMap<String, Properties>)>() else { return vec![] };
                if let Some(properties) = ifs.get(CALL_INTERFACE) {
                    return self.upsert_call(&object, properties);
                }
                if self.audio_gateway.is_none() && pick_audio_gateway(&HashMap::from([(object.clone(), ifs)]), address).is_some() {
                    return self.set_audio_gateway(object);
                }
                vec![]
            }
            (OBJECT_MANAGER_INTERFACE, "InterfacesRemoved") => {
                let Ok((object, ifs)) = message.body().deserialize::<(OwnedObjectPath, Vec<String>)>() else { return vec![] };
                if self.audio_gateway.as_ref() == Some(&object) && ifs.iter().any(|removed| removed == AUDIO_GATEWAY_INTERFACE) {
                    self.lose_audio_gateway()
                } else if ifs.iter().any(|removed| removed == CALL_INTERFACE) {
                    self.remove_call(&object)
                } else {
                    vec![]
                }
            }
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                let Ok((changed_interface, properties, _)) = message.body().deserialize::<(String, Properties, Vec<String>)>() else { return vec![] };
                if changed_interface != CALL_INTERFACE {
                    return vec![];
                }
                self.upsert_call(&OwnedObjectPath::from(path.to_owned()), &properties)
            }
            _ => vec![],
        }
    }

    /// Realigns with the service state, emitting only the differences; `Err` if the service is absent.
    async fn sync(&mut self, connection: &Connection, address: &BluetoothAddress) -> Result<Vec<HandsFreeEvent>> {
        let found = pick_audio_gateway(&managed(connection, ROOT).await?, address);
        let mut events = vec![];
        if found != self.audio_gateway {
            events.extend(self.lose_audio_gateway());
            if let Some(audio_gateway) = found {
                events.extend(self.set_audio_gateway(audio_gateway));
            }
        }
        let Some(audio_gateway) = self.audio_gateway.clone() else { return Ok(events) };
        match managed(connection, audio_gateway.as_str()).await {
            Ok(objs) => {
                self.calls.retain(|path, _| objs.get(path).is_some_and(|ifs| ifs.contains_key(CALL_INTERFACE)));
                for (path, ifs) in objs {
                    if let Some(properties) = ifs.get(CALL_INTERFACE) {
                        events.extend(self.upsert_call(&path, properties));
                    }
                }
                events.extend(self.emit());
            }
            Err(error) => tracing::warn!("calls of {} unreadable: {error}", audio_gateway.as_str()),
        }
        Ok(events)
    }

    /// First call found in the priority order `states` (not the table order).
    fn find(&self, states: &[CallState]) -> Option<OwnedObjectPath> {
        states.iter().find_map(|state| self.calls.iter().filter(|(_, call)| !call.app && call.state == *state).map(|(path, _)| path).min_by_key(|path| path.as_str()).cloned())
    }

    async fn exec(&self, connection: &Connection, command: HandsFreeCommand) -> Result<()> {
        let none = |what: &str| Err(Error::Hfp(what.into()));
        let audio_gateway = || self.audio_gateway.clone().ok_or_else(|| Error::Hfp(translate!("no phone").into()));
        let (path, interface, method) = match command {
            HandsFreeCommand::Answer => match self.find(&[CallState::Incoming]) {
                Some(path) => (path, CALL_INTERFACE, "Answer"),
                None => return none(translate!("no incoming call")),
            },
            HandsFreeCommand::Reject => match self.find(&[CallState::Waiting, CallState::Incoming]) {
                Some(path) => (path, CALL_INTERFACE, "Hangup"),
                None => return none(translate!("no call to reject")),
            },
            HandsFreeCommand::Hangup => match self.find(&[CallState::Active, CallState::Dialing, CallState::Alerting, CallState::Held, CallState::Incoming]) {
                Some(path) => (path, CALL_INTERFACE, "Hangup"),
                None => (audio_gateway()?, AUDIO_GATEWAY_INTERFACE, "HangupAll"),
            },
            HandsFreeCommand::HoldAnswer => (audio_gateway()?, AUDIO_GATEWAY_INTERFACE, "HoldAndAnswer"),
            HandsFreeCommand::Swap => (audio_gateway()?, AUDIO_GATEWAY_INTERFACE, "SwapCalls"),
            HandsFreeCommand::Dial(number) => return call_with(connection, audio_gateway()?.as_str(), AUDIO_GATEWAY_INTERFACE, "Dial", &(number.as_str(),)).await.map(drop),
        };
        call(connection, path.as_str(), interface, method).await?;
        Ok(())
    }
}

/// Time-bounded method call: a frozen service does not block the loop.
async fn call(connection: &Connection, path: &str, interface: &str, method: &str) -> Result<Message> {
    call_with(connection, path, interface, method, &()).await
}

async fn call_with<B>(connection: &Connection, path: &str, interface: &str, method: &str, body: &B) -> Result<Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    tokio::time::timeout(CALL_TIMEOUT, connection.call_method(Some(SERVICE), path, Some(interface), method, body))
        .await
        .map_err(|_| Error::Hfp(translate!("{0}: timed out", method)))?
        .map_err(Error::from)
}

async fn managed(connection: &Connection, path: &str) -> Result<Objects> {
    Ok(call(connection, path, OBJECT_MANAGER_INTERFACE, "GetManagedObjects").await?.body().deserialize::<Objects>()?)
}

/// Tracks the calls of `address` until `commands` is closed (`Ok`). `on_event` receives `Connected`/`ServiceLevelConnectionReady`
/// when the phone appears, then the call events; `on_warn` reports the service's absence once.
/// On `Err`, the end of call and `Disconnected` have already been emitted.
///
/// # Errors
/// Session bus unreachable or subscription refused (end of call and `Disconnected` already emitted).
pub async fn run(
    address: &BluetoothAddress,
    commands: &mut mpsc::Receiver<HandsFreeCommand>,
    mut on_event: impl FnMut(&HandsFreeEvent),
    mut on_warn: impl FnMut(String),
) -> Result<()> {
    let connection = Connection::session().await?;
    // Subscriptions before the sync: no signal lost in between. A rule's `sender` filter
    // only applies to the unique name: the sender is checked against the current owner.
    let dbus = fdo::DBusProxy::new(&connection).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, SERVICE)]).await?;
    let rule = MatchRule::builder().msg_type(Type::Signal).path_namespace(ROOT).build()?;
    let mut signals = MessageStream::for_match_rule(rule, &connection, Some(QUEUED)).await?;
    let mut retry = tokio::time::interval(RETRY);
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut tracker = Tracker::default();
    let mut owner: Option<String> = None;
    let (mut need_sync, mut present, mut warned) = (true, false, false);
    let outcome = loop {
        if need_sync {
            need_sync = false;
            owner = dbus.get_name_owner(zbus::names::WellKnownName::from_static_str_unchecked(SERVICE).into()).await.ok().map(|owner_name| owner_name.to_string());
            let synced = match owner {
                Some(_) => tracker.sync(&connection, address).await,
                None => Err(Error::Hfp(translate!("service missing").into())),
            };
            match synced {
                Ok(events) => {
                    present = true;
                    warned = false;
                    events.iter().for_each(&mut on_event);
                }
                Err(error) => {
                    present = false;
                    retry.reset();
                    tracing::debug!("Telephony: {error}");
                    if !warned {
                        warned = true;
                        on_warn(translate!("org.pipewire.Telephony service missing: enable bluez5.roles hfp_hf and bluez5.telephony-dbus-service in WirePlumber").to_owned());
                    }
                }
            }
        }
        tokio::select! {
            signal_message = signals.next() => match signal_message {
                Some(Ok(signal_message)) if signal_message.header().sender().map(zbus::names::UniqueName::as_str) == owner.as_deref() => {
                    tracker.on_signal(&signal_message, address).iter().for_each(&mut on_event);
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => tracing::debug!("D-Bus signal: {error}"),
                None => break Err(Error::Hfp(translate!("D-Bus stream closed").into())),
            },
            owner_change = owners.next() => {
                if owner_change.is_none() {
                    break Err(Error::Hfp(translate!("D-Bus stream closed").into()));
                }
                tracker.lose_audio_gateway().iter().for_each(&mut on_event);
                need_sync = true;
            }
            command = commands.recv() => match command {
                None => break Ok(()),
                Some(command) => if let Err(error) = tracker.exec(&connection, command).await {
                    tracing::warn!("call command: {error}");
                    on_warn(translate!("call command: {0}", error));
                },
            },
            // Resync is a diff: it emits only what changed since the last known state.
            _ = retry.tick(), if !present || tracker.busy() => need_sync = true,
        }
    };
    if outcome.is_err() {
        tracker.lose_audio_gateway().iter().for_each(&mut on_event);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn path(text: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(text).unwrap()
    }

    fn properties(kv: &[(&str, &str)]) -> Properties {
        kv.iter().map(|(key, value)| ((*key).to_owned(), OwnedVariant::try_from(Variant::from(*value)).unwrap())).collect()
    }

    fn indicator(name: &str, value: u8) -> HandsFreeEvent {
        super::indicator(name.into(), value)
    }

    #[test]
    fn picks_audio_gateway_by_address() {
        let objs: Objects = HashMap::from([
            (path("/org/pipewire/Telephony/ag1"), HashMap::from([(AUDIO_GATEWAY_INTERFACE.to_owned(), properties(&[("Address", "11:22:33:44:55:66")]))])),
            (path("/org/pipewire/Telephony/ag2"), HashMap::from([(AUDIO_GATEWAY_INTERFACE.to_owned(), properties(&[("Address", "AA:BB:CC:DD:00:70")]))])),
        ]);
        let address = |text: &str| text.parse::<BluetoothAddress>().unwrap();
        assert_eq!(pick_audio_gateway(&objs, &address("aa:bb:cc:dd:00:70")), Some(path("/org/pipewire/Telephony/ag2")));
        assert_eq!(pick_audio_gateway(&objs, &address("00:00:00:00:00:00")), None);
    }

    #[test]
    fn maps_call_states() {
        let event = |state: &str, number: &str| call_events(&CallState::parse(state), number);
        assert_eq!(event("incoming", "+331"), Some(vec![HandsFreeEvent::IncomingCall, HandsFreeEvent::Clip { number: "+331".into() }]));
        assert_eq!(event("incoming", ""), Some(vec![HandsFreeEvent::IncomingCall]));
        assert_eq!(event("alerting", ""), Some(vec![indicator("callsetup", 3)]));
        assert_eq!(event("dialing", "+331"), Some(vec![indicator("callsetup", 2), HandsFreeEvent::Clip { number: "+331".into() }]));
        assert_eq!(event("active", "+331"), Some(vec![indicator("call", 1), indicator("callsetup", 0), HandsFreeEvent::Clip { number: "+331".into() }]));
        assert_eq!(event("active", ""), Some(vec![indicator("call", 1), indicator("callsetup", 0), HandsFreeEvent::Clip { number: String::new() }]));
        assert_eq!(event("waiting", "+331"), None);
        assert_eq!(event("ringing?", "+331"), None);
    }

    #[test]
    fn call_lifecycle() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.set_audio_gateway(path("/org/pipewire/Telephony/ag1")), [HandsFreeEvent::Connected, HandsFreeEvent::ServiceLevelConnectionReady]);
        // Call from another AG: ignored.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag10/call1"), &properties(&[("State", "incoming")])).is_empty());
        let call_path = path("/org/pipewire/Telephony/ag1/call1");
        let events = tracker.upsert_call(&call_path, &properties(&[("LineIdentification", "+331"), ("State", "incoming")]));
        assert_eq!(events, [HandsFreeEvent::IncomingCall, HandsFreeEvent::Clip { number: "+331".into() }]);
        assert_eq!(tracker.upsert_call(&call_path, &properties(&[("State", "active")])), [indicator("call", 1), indicator("callsetup", 0), HandsFreeEvent::Clip { number: "+331".into() }]);
        assert_eq!(tracker.upsert_call(&call_path, &properties(&[("State", "disconnected")])), end_events());
        // Removal after `disconnected`: no second end event.
        assert!(tracker.remove_call(&call_path).is_empty());
        assert_eq!(tracker.lose_audio_gateway(), [HandsFreeEvent::Disconnected]);
        assert!(tracker.lose_audio_gateway().is_empty());
    }

    #[test]
    fn shows_highest_priority_call() {
        let mut tracker = Tracker::default();
        tracker.set_audio_gateway(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        tracker.upsert_call(&first, &properties(&[("State", "dialing")]));
        tracker.upsert_call(&first, &properties(&[("State", "active")]));
        // Second incoming call: the active call stays displayed, nothing is emitted.
        assert!(tracker.upsert_call(&second, &properties(&[("LineIdentification", "+332"), ("State", "incoming")])).is_empty());
        // Property unchanged: no re-emission.
        assert!(tracker.upsert_call(&first, &properties(&[("State", "active")])).is_empty());
        let mut want = end_events();
        want.extend([HandsFreeEvent::IncomingCall, HandsFreeEvent::Clip { number: "+332".into() }]);
        assert_eq!(tracker.remove_call(&first), want);
        // Unknown end: ignored.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag1/call9"), &properties(&[("State", "disconnected")])).is_empty());
        // Property without state on an unknown call: no phantom entry.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag1/call8"), &properties(&[("LineIdentification", "+338")])).is_empty());
        assert!(!tracker.calls.contains_key(&path("/org/pipewire/Telephony/ag1/call8")));
    }

    #[test]
    fn losing_audio_gateway_ends_call() {
        let mut tracker = Tracker::default();
        tracker.set_audio_gateway(path("/org/pipewire/Telephony/ag1"));
        let call_path = path("/org/pipewire/Telephony/ag1/call1");
        tracker.upsert_call(&call_path, &properties(&[("State", "incoming")]));
        tracker.upsert_call(&call_path, &properties(&[("State", "active")]));
        let mut want = end_events();
        want.push(HandsFreeEvent::Disconnected);
        assert_eq!(tracker.lose_audio_gateway(), want);
    }

    #[test]
    fn app_call_ignored() {
        let mut tracker = Tracker::default();
        tracker.set_audio_gateway(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        // Discord through CallKit: active at once, flapping, no event.
        for _ in 0..2 {
            assert!(tracker.upsert_call(&first, &properties(&[("LineIdentification", "+33600000001"), ("State", "active")])).is_empty());
            assert!(tracker.upsert_call(&first, &properties(&[("State", "disconnected")])).is_empty());
        }
        assert!(tracker.upsert_call(&first, &properties(&[("State", "active")])).is_empty());
        assert_eq!(tracker.find(&[CallState::Active]), None, "never targeted by a command");
        // A cellular call meanwhile: shown as usual.
        assert_eq!(tracker.upsert_call(&second, &properties(&[("LineIdentification", "+332"), ("State", "incoming")])), [HandsFreeEvent::IncomingCall, HandsFreeEvent::Clip { number: "+332".into() }]);
        assert_eq!(tracker.upsert_call(&second, &properties(&[("State", "active")])), [indicator("call", 1), indicator("callsetup", 0), HandsFreeEvent::Clip { number: "+332".into() }]);
    }

    #[test]
    fn second_call_lines() {
        let mut tracker = Tracker::default();
        tracker.set_audio_gateway(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        tracker.upsert_call(&first, &properties(&[("LineIdentification", "+331"), ("State", "incoming")]));
        tracker.upsert_call(&first, &properties(&[("State", "active")]));
        let lines = |hold, held: Option<&str>, waiting: Option<&str>| HandsFreeEvent::Lines { hold, held: held.map(Into::into), waiting: waiting.map(Into::into) };
        assert_eq!(tracker.upsert_call(&second, &properties(&[("LineIdentification", "+332"), ("State", "waiting")])), [lines(false, None, Some("+332"))]);
        assert_eq!(tracker.find(&[CallState::Waiting, CallState::Incoming]), Some(second.clone()));
        // Hold + answer: a goes on hold, b in conversation.
        tracker.upsert_call(&first, &properties(&[("State", "held")]));
        let events = tracker.upsert_call(&second, &properties(&[("State", "active")]));
        assert_eq!(events.last(), Some(&lines(false, Some("+331"), None)));
        assert!(events.contains(&HandsFreeEvent::Clip { number: "+332".into() }));
        // Hanging up targets the active call, not the one on hold.
        assert_eq!(tracker.find(&[CallState::Active, CallState::Dialing, CallState::Alerting, CallState::Held, CallState::Incoming]), Some(second.clone()));
        let events = tracker.remove_call(&second);
        assert_eq!(events.last(), Some(&lines(true, None, None)));
        assert_eq!(tracker.remove_call(&first).last(), Some(&lines(false, None, None)));
    }
}
