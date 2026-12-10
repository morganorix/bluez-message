//! Calls through the `org.pipewire.Telephony` service (session bus): PipeWire holds the HFP profile
//! (role `hfp_hf`) and the SCO audio; this module only tracks calls and drives them.
//! States are translated into [`HfEvent`] to keep the interface's call state machine.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::message::Type;
use zbus::{Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, fdo};

use crate::core::error::{Error, Result};
use crate::model::address::BtAddr;
use crate::model::call::{HfEvent, Indicator};
use crate::model::phone::clean;
use crate::service::bluez::prop_str;
use crate::service::hfp::{HfCmd, mask};
use crate::t;

const SERVICE: &str = "org.pipewire.Telephony";
const ROOT: &str = "/org/pipewire/Telephony";
const AG_IFACE: &str = "org.pipewire.Telephony.AudioGateway1";
const CALL_IFACE: &str = "org.pipewire.Telephony.Call1";
const OM_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
const RETRY: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CALLS: usize = 8;
const MAX_NUMBER: usize = 64;
/// Signals queued before the oldest are dropped (silently: a resync covers calls in progress).
const QUEUED: NonZeroUsize = NonZeroUsize::new(64).unwrap();

type Props = HashMap<String, OwnedVariant>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// AG whose `Address` matches `addr` (case ignored: the address read is normalised).
fn pick_ag(objs: &Objects, addr: &BtAddr) -> Option<OwnedObjectPath> {
    objs.iter()
        .find(|(_, ifs)| ifs.get(AG_IFACE).and_then(|properties| prop_str(properties, "Address")).is_some_and(|first| first.parse::<BtAddr>().is_ok_and(|first| first == *addr)))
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
            _ => Self::Other(state.chars().take(MAX_NUMBER).collect()),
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

fn ind(name: Indicator, value: u8) -> HfEvent {
    HfEvent::Indicator { name, value }
}

/// Events of a call state; `None` for a state with no effect (`waiting`, unknown).
fn call_events(state: &CallState, number: &str) -> Option<Vec<HfEvent>> {
    Some(match state {
        CallState::Incoming if number.is_empty() => vec![HfEvent::IncomingCall],
        CallState::Incoming => vec![HfEvent::IncomingCall, HfEvent::Clip { number: number.into() }],
        // The number follows, otherwise an unanswered outgoing call ends without one and is not logged.
        CallState::Dialing | CallState::Alerting => {
            let setup = if *state == CallState::Dialing { 2 } else { 3 };
            let mut evs = vec![ind(Indicator::CallSetup, setup)];
            if !number.is_empty() {
                evs.push(HfEvent::Clip { number: number.into() });
            }
            evs
        }
        // HFP order: call=1 before callsetup=0, otherwise the client state closes the call and loses the number;
        // the number follows, for a client discovering the call already in progress.
        CallState::Active | CallState::Held => vec![ind(Indicator::Call, 1), ind(Indicator::CallSetup, 0), HfEvent::Clip { number: number.into() }],
        CallState::Disconnected => end_events(),
        CallState::Waiting | CallState::Other(_) => return None,
    })
}

fn end_events() -> Vec<HfEvent> {
    vec![ind(Indicator::CallSetup, 0), ind(Indicator::Call, 0)]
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
    ag: Option<OwnedObjectPath>,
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
    fn event(&self) -> HfEvent {
        HfEvent::Lines { hold: self.hold, held: self.held.clone(), waiting: self.waiting.clone() }
    }
}

impl Tracker {
    /// A call is tracked or displayed: periodic resync, since a queue overflow loses signals unseen.
    fn busy(&self) -> bool {
        !self.calls.is_empty() || self.shown.is_some()
    }

    fn owns_call(&self, path: &str) -> bool {
        self.ag.as_ref().is_some_and(|ag| path.strip_prefix(ag.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }

    /// Events of the switch from the previous displayed call to the current priority call.
    fn emit(&mut self) -> Vec<HfEvent> {
        let cur = self
            .calls
            .values()
            .filter(|call| !call.app)
            .filter_map(|call| call.state.rank().map(|rank| (rank, call)))
            .min_by(|(ra, first), (rb, second)| ra.cmp(rb).then_with(|| first.number.cmp(&second.number)))
            .map(|(_, call)| call.clone());
        // Secondary: a call put on hold behind the displayed call, a second ringing call.
        let other = |state: CallState| self.calls.values().filter(|call| !call.app && call.state == state).map(|call| call.number.clone()).min();
        let lines = match &cur {
            Some(call) if call.state == CallState::Held => Lines { hold: true, held: None, waiting: other(CallState::Waiting) },
            Some(_) => Lines { hold: false, held: other(CallState::Held), waiting: other(CallState::Waiting) },
            None => Lines::default(),
        };
        let mut evs = vec![];
        if cur != self.shown {
            let up = |call: &Option<Call>| call.as_ref().is_some_and(|call| call.state.is_up());
            evs = match &cur {
                // No call in conversation any more, another rings or dials: close the old one first.
                Some(call) if up(&self.shown) && !up(&cur) => {
                    let mut events = end_events();
                    events.extend(call_events(&call.state, &call.number).unwrap_or_default());
                    events
                }
                Some(call) => call_events(&call.state, &call.number).unwrap_or_default(),
                None => end_events(),
            };
            self.shown = cur;
        }
        if lines != self.lines {
            evs.push(lines.event());
            self.lines = lines;
        }
        evs
    }

    fn set_ag(&mut self, path: OwnedObjectPath) -> Vec<HfEvent> {
        tracing::debug!(ag = path.as_str(), "HFP audio gateway added");
        self.ag = Some(path);
        self.calls.clear();
        self.shown = None;
        self.lines = Lines::default();
        vec![HfEvent::Connected, HfEvent::SlcReady]
    }

    /// AG or service lost: possible end of call then `Disconnected`.
    fn lose_ag(&mut self) -> Vec<HfEvent> {
        if self.ag.take().is_none() {
            return vec![];
        }
        tracing::debug!("HFP audio gateway lost");
        self.calls.clear();
        let mut evs = self.emit();
        evs.push(HfEvent::Disconnected);
        evs
    }

    fn upsert_call(&mut self, path: &OwnedObjectPath, properties: &Props) -> Vec<HfEvent> {
        if !self.owns_call(path.as_str()) {
            return vec![];
        }
        let state = prop_str(properties, "State");
        // Unknown call: created only on a real state, otherwise an `Other("")` entry would never be removed.
        if !self.calls.contains_key(path) && (matches!(state, None | Some("disconnected")) || self.calls.len() >= MAX_CALLS) {
            return vec![];
        }
        let app = matches!(state, Some("active" | "held"));
        let call = self.calls.entry(path.clone()).or_insert_with(|| Call { state: CallState::Other(String::new()), number: String::new(), app });
        if let Some(number) = prop_str(properties, "LineIdentification") {
            call.number = clean(number, false).chars().take(MAX_NUMBER).collect();
        }
        if let Some(state) = state {
            call.state = CallState::parse(state);
        }
        tracing::debug!(path = path.as_str(), state = ?call.state, number = mask(&call.number), app = call.app, "call");
        if call.state == CallState::Disconnected {
            self.calls.remove(path);
        }
        self.emit()
    }

    fn remove_call(&mut self, path: &OwnedObjectPath) -> Vec<HfEvent> {
        if self.calls.remove(path).is_none() {
            return vec![];
        }
        self.emit()
    }

    fn on_signal(&mut self, message: &Message, addr: &BtAddr) -> Vec<HfEvent> {
        let header = message.header();
        let (Some(iface), Some(member), Some(path)) = (header.interface(), header.member(), header.path()) else { return vec![] };
        match (iface.as_str(), member.as_str()) {
            (OM_IFACE, "InterfacesAdded") => {
                let Ok((obj, ifs)) = message.body().deserialize::<(OwnedObjectPath, HashMap<String, Props>)>() else { return vec![] };
                if let Some(properties) = ifs.get(CALL_IFACE) {
                    return self.upsert_call(&obj, properties);
                }
                if self.ag.is_none() && pick_ag(&HashMap::from([(obj.clone(), ifs)]), addr).is_some() {
                    return self.set_ag(obj);
                }
                vec![]
            }
            (OM_IFACE, "InterfacesRemoved") => {
                let Ok((obj, ifs)) = message.body().deserialize::<(OwnedObjectPath, Vec<String>)>() else { return vec![] };
                if self.ag.as_ref() == Some(&obj) && ifs.iter().any(|interface| interface == AG_IFACE) {
                    self.lose_ag()
                } else if ifs.iter().any(|interface| interface == CALL_IFACE) {
                    self.remove_call(&obj)
                } else {
                    vec![]
                }
            }
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                let Ok((changed_iface, props, _)) = message.body().deserialize::<(String, Props, Vec<String>)>() else { return vec![] };
                if changed_iface != CALL_IFACE {
                    return vec![];
                }
                self.upsert_call(&OwnedObjectPath::from(path.to_owned()), &props)
            }
            _ => vec![],
        }
    }

    /// Realigns with the service state, emitting only the differences; `Err` if the service is absent.
    async fn sync(&mut self, conn: &Connection, addr: &BtAddr) -> Result<Vec<HfEvent>> {
        let found = pick_ag(&managed(conn, ROOT).await?, addr);
        let mut evs = vec![];
        if found != self.ag {
            evs.extend(self.lose_ag());
            if let Some(ag) = found {
                evs.extend(self.set_ag(ag));
            }
        }
        let Some(ag) = self.ag.clone() else { return Ok(evs) };
        match managed(conn, ag.as_str()).await {
            Ok(objs) => {
                self.calls.retain(|path, _| objs.get(path).is_some_and(|ifs| ifs.contains_key(CALL_IFACE)));
                for (path, ifs) in objs {
                    if let Some(properties) = ifs.get(CALL_IFACE) {
                        evs.extend(self.upsert_call(&path, properties));
                    }
                }
                evs.extend(self.emit());
            }
            Err(error) => tracing::warn!("calls of {} unreadable: {error}", ag.as_str()),
        }
        Ok(evs)
    }

    /// First call found in the priority order `states` (not the table order).
    fn find(&self, states: &[CallState]) -> Option<OwnedObjectPath> {
        states.iter().find_map(|state| self.calls.iter().filter(|(_, call)| !call.app && call.state == *state).map(|(path, _)| path).min_by_key(|path| path.as_str()).cloned())
    }

    async fn exec(&self, conn: &Connection, cmd: HfCmd) -> Result<()> {
        let none = |what: &str| Err(Error::Hfp(what.into()));
        let ag = || self.ag.clone().ok_or_else(|| Error::Hfp(t!("no phone").into()));
        let (path, iface, method) = match cmd {
            HfCmd::Answer => match self.find(&[CallState::Incoming]) {
                Some(path) => (path, CALL_IFACE, "Answer"),
                None => return none(t!("no incoming call")),
            },
            HfCmd::Reject => match self.find(&[CallState::Waiting, CallState::Incoming]) {
                Some(path) => (path, CALL_IFACE, "Hangup"),
                None => return none(t!("no call to reject")),
            },
            HfCmd::Hangup => match self.find(&[CallState::Active, CallState::Dialing, CallState::Alerting, CallState::Held, CallState::Incoming]) {
                Some(path) => (path, CALL_IFACE, "Hangup"),
                None => (ag()?, AG_IFACE, "HangupAll"),
            },
            HfCmd::HoldAnswer => (ag()?, AG_IFACE, "HoldAndAnswer"),
            HfCmd::Swap => (ag()?, AG_IFACE, "SwapCalls"),
            HfCmd::Dial(number) => return call_with(conn, ag()?.as_str(), AG_IFACE, "Dial", &(number.as_str(),)).await.map(drop),
        };
        call(conn, path.as_str(), iface, method).await?;
        Ok(())
    }
}

/// Time-bounded method call: a frozen service does not block the loop.
async fn call(conn: &Connection, path: &str, iface: &str, method: &str) -> Result<Message> {
    call_with(conn, path, iface, method, &()).await
}

async fn call_with<B>(conn: &Connection, path: &str, iface: &str, method: &str, body: &B) -> Result<Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    tokio::time::timeout(CALL_TIMEOUT, conn.call_method(Some(SERVICE), path, Some(iface), method, body))
        .await
        .map_err(|_| Error::Hfp(t!("{0}: timed out", method)))?
        .map_err(Error::from)
}

async fn managed(conn: &Connection, path: &str) -> Result<Objects> {
    Ok(call(conn, path, OM_IFACE, "GetManagedObjects").await?.body().deserialize::<Objects>()?)
}

/// Tracks the calls of `addr` until `cmds` is closed (`Ok`). `on_event` receives `Connected`/`SlcReady`
/// when the phone appears, then the call events; `on_warn` reports the service's absence once.
/// On `Err`, the end of call and `Disconnected` have already been emitted.
///
/// # Errors
/// Session bus unreachable or subscription refused (end of call and `Disconnected` already emitted).
pub async fn run(
    addr: &BtAddr,
    cmds: &mut mpsc::Receiver<HfCmd>,
    mut on_event: impl FnMut(&HfEvent),
    mut on_warn: impl FnMut(String),
) -> Result<()> {
    let conn = Connection::session().await?;
    // Subscriptions before the sync: no signal lost in between. A rule's `sender` filter
    // only applies to the unique name: the sender is checked against the current owner.
    let dbus = fdo::DBusProxy::new(&conn).await?;
    let mut owners = dbus.receive_name_owner_changed_with_args(&[(0, SERVICE)]).await?;
    let rule = MatchRule::builder().msg_type(Type::Signal).path_namespace(ROOT).build()?;
    let mut signals = MessageStream::for_match_rule(rule, &conn, Some(QUEUED)).await?;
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
                Some(_) => tracker.sync(&conn, addr).await,
                None => Err(Error::Hfp(t!("service missing").into())),
            };
            match synced {
                Ok(evs) => {
                    present = true;
                    warned = false;
                    evs.iter().for_each(&mut on_event);
                }
                Err(error) => {
                    present = false;
                    retry.reset();
                    tracing::debug!("Telephony: {error}");
                    if !warned {
                        warned = true;
                        on_warn(t!("org.pipewire.Telephony service missing: enable bluez5.roles hfp_hf and bluez5.telephony-dbus-service in WirePlumber").to_owned());
                    }
                }
            }
        }
        tokio::select! {
            signal_message = signals.next() => match signal_message {
                Some(Ok(signal_message)) if signal_message.header().sender().map(zbus::names::UniqueName::as_str) == owner.as_deref() => {
                    tracker.on_signal(&signal_message, addr).iter().for_each(&mut on_event);
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => tracing::debug!("D-Bus signal: {error}"),
                None => break Err(Error::Hfp(t!("D-Bus stream closed").into())),
            },
            owner_change = owners.next() => {
                if owner_change.is_none() {
                    break Err(Error::Hfp(t!("D-Bus stream closed").into()));
                }
                tracker.lose_ag().iter().for_each(&mut on_event);
                need_sync = true;
            }
            command = cmds.recv() => match command {
                None => break Ok(()),
                Some(command) => if let Err(error) = tracker.exec(&conn, command).await {
                    tracing::warn!("call command: {error}");
                    on_warn(t!("call command: {0}", error));
                },
            },
            // Resync is a diff: it emits only what changed since the last known state.
            _ = retry.tick(), if !present || tracker.busy() => need_sync = true,
        }
    };
    if outcome.is_err() {
        tracker.lose_ag().iter().for_each(&mut on_event);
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

    fn props(kv: &[(&str, &str)]) -> Props {
        kv.iter().map(|(key, value)| ((*key).to_owned(), OwnedVariant::try_from(Variant::from(*value)).unwrap())).collect()
    }

    fn ind(name: &str, value: u8) -> HfEvent {
        super::ind(name.into(), value)
    }

    #[test]
    fn picks_ag_by_address() {
        let objs: Objects = HashMap::from([
            (path("/org/pipewire/Telephony/ag1"), HashMap::from([(AG_IFACE.to_owned(), props(&[("Address", "11:22:33:44:55:66")]))])),
            (path("/org/pipewire/Telephony/ag2"), HashMap::from([(AG_IFACE.to_owned(), props(&[("Address", "AA:BB:CC:DD:00:70")]))])),
        ]);
        let addr = |text: &str| text.parse::<BtAddr>().unwrap();
        assert_eq!(pick_ag(&objs, &addr("aa:bb:cc:dd:00:70")), Some(path("/org/pipewire/Telephony/ag2")));
        assert_eq!(pick_ag(&objs, &addr("00:00:00:00:00:00")), None);
    }

    #[test]
    fn maps_call_states() {
        let ev = |state: &str, number: &str| call_events(&CallState::parse(state), number);
        assert_eq!(ev("incoming", "+331"), Some(vec![HfEvent::IncomingCall, HfEvent::Clip { number: "+331".into() }]));
        assert_eq!(ev("incoming", ""), Some(vec![HfEvent::IncomingCall]));
        assert_eq!(ev("alerting", ""), Some(vec![ind("callsetup", 3)]));
        assert_eq!(ev("dialing", "+331"), Some(vec![ind("callsetup", 2), HfEvent::Clip { number: "+331".into() }]));
        assert_eq!(ev("active", "+331"), Some(vec![ind("call", 1), ind("callsetup", 0), HfEvent::Clip { number: "+331".into() }]));
        assert_eq!(ev("active", ""), Some(vec![ind("call", 1), ind("callsetup", 0), HfEvent::Clip { number: String::new() }]));
        assert_eq!(ev("waiting", "+331"), None);
        assert_eq!(ev("ringing?", "+331"), None);
    }

    #[test]
    fn call_lifecycle() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.set_ag(path("/org/pipewire/Telephony/ag1")), [HfEvent::Connected, HfEvent::SlcReady]);
        // Call from another AG: ignored.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag10/call1"), &props(&[("State", "incoming")])).is_empty());
        let call_path = path("/org/pipewire/Telephony/ag1/call1");
        let evs = tracker.upsert_call(&call_path, &props(&[("LineIdentification", "+331"), ("State", "incoming")]));
        assert_eq!(evs, [HfEvent::IncomingCall, HfEvent::Clip { number: "+331".into() }]);
        assert_eq!(tracker.upsert_call(&call_path, &props(&[("State", "active")])), [ind("call", 1), ind("callsetup", 0), HfEvent::Clip { number: "+331".into() }]);
        assert_eq!(tracker.upsert_call(&call_path, &props(&[("State", "disconnected")])), end_events());
        // Removal after `disconnected`: no second end event.
        assert!(tracker.remove_call(&call_path).is_empty());
        assert_eq!(tracker.lose_ag(), [HfEvent::Disconnected]);
        assert!(tracker.lose_ag().is_empty());
    }

    #[test]
    fn shows_highest_priority_call() {
        let mut tracker = Tracker::default();
        tracker.set_ag(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        tracker.upsert_call(&first, &props(&[("State", "dialing")]));
        tracker.upsert_call(&first, &props(&[("State", "active")]));
        // Second incoming call: the active call stays displayed, nothing is emitted.
        assert!(tracker.upsert_call(&second, &props(&[("LineIdentification", "+332"), ("State", "incoming")])).is_empty());
        // Property unchanged: no re-emission.
        assert!(tracker.upsert_call(&first, &props(&[("State", "active")])).is_empty());
        let mut want = end_events();
        want.extend([HfEvent::IncomingCall, HfEvent::Clip { number: "+332".into() }]);
        assert_eq!(tracker.remove_call(&first), want);
        // Unknown end: ignored.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag1/call9"), &props(&[("State", "disconnected")])).is_empty());
        // Property without state on an unknown call: no phantom entry.
        assert!(tracker.upsert_call(&path("/org/pipewire/Telephony/ag1/call8"), &props(&[("LineIdentification", "+338")])).is_empty());
        assert!(!tracker.calls.contains_key(&path("/org/pipewire/Telephony/ag1/call8")));
    }

    #[test]
    fn losing_ag_ends_call() {
        let mut tracker = Tracker::default();
        tracker.set_ag(path("/org/pipewire/Telephony/ag1"));
        let call_path = path("/org/pipewire/Telephony/ag1/call1");
        tracker.upsert_call(&call_path, &props(&[("State", "incoming")]));
        tracker.upsert_call(&call_path, &props(&[("State", "active")]));
        let mut want = end_events();
        want.push(HfEvent::Disconnected);
        assert_eq!(tracker.lose_ag(), want);
    }

    #[test]
    fn app_call_ignored() {
        let mut tracker = Tracker::default();
        tracker.set_ag(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        // Discord through CallKit: active at once, flapping, no event.
        for _ in 0..2 {
            assert!(tracker.upsert_call(&first, &props(&[("LineIdentification", "+33600000001"), ("State", "active")])).is_empty());
            assert!(tracker.upsert_call(&first, &props(&[("State", "disconnected")])).is_empty());
        }
        assert!(tracker.upsert_call(&first, &props(&[("State", "active")])).is_empty());
        assert_eq!(tracker.find(&[CallState::Active]), None, "never targeted by a command");
        // A cellular call meanwhile: shown as usual.
        assert_eq!(tracker.upsert_call(&second, &props(&[("LineIdentification", "+332"), ("State", "incoming")])), [HfEvent::IncomingCall, HfEvent::Clip { number: "+332".into() }]);
        assert_eq!(tracker.upsert_call(&second, &props(&[("State", "active")])), [ind("call", 1), ind("callsetup", 0), HfEvent::Clip { number: "+332".into() }]);
    }

    #[test]
    fn second_call_lines() {
        let mut tracker = Tracker::default();
        tracker.set_ag(path("/org/pipewire/Telephony/ag1"));
        let (first, second) = (path("/org/pipewire/Telephony/ag1/call1"), path("/org/pipewire/Telephony/ag1/call2"));
        tracker.upsert_call(&first, &props(&[("LineIdentification", "+331"), ("State", "incoming")]));
        tracker.upsert_call(&first, &props(&[("State", "active")]));
        let lines = |hold, held: Option<&str>, waiting: Option<&str>| HfEvent::Lines { hold, held: held.map(Into::into), waiting: waiting.map(Into::into) };
        assert_eq!(tracker.upsert_call(&second, &props(&[("LineIdentification", "+332"), ("State", "waiting")])), [lines(false, None, Some("+332"))]);
        assert_eq!(tracker.find(&[CallState::Waiting, CallState::Incoming]), Some(second.clone()));
        // Hold + answer: a goes on hold, b in conversation.
        tracker.upsert_call(&first, &props(&[("State", "held")]));
        let evs = tracker.upsert_call(&second, &props(&[("State", "active")]));
        assert_eq!(evs.last(), Some(&lines(false, Some("+331"), None)));
        assert!(evs.contains(&HfEvent::Clip { number: "+332".into() }));
        // Hanging up targets the active call, not the one on hold.
        assert_eq!(tracker.find(&[CallState::Active, CallState::Dialing, CallState::Alerting, CallState::Held, CallState::Incoming]), Some(second.clone()));
        let evs = tracker.remove_call(&second);
        assert_eq!(evs.last(), Some(&lines(true, None, None)));
        assert_eq!(tracker.remove_call(&first).last(), Some(&lines(false, None, None)));
    }
}
