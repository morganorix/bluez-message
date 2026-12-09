//! Current call: phases, caller, mute, and how the hands-free events move it along.

use std::time::Instant;

use crate::core::support::timestamp;
use crate::model::call::{HfEvent, Indicator};
use crate::model::numbering::{self, Id};
use crate::model::protocol::CallKind;
use crate::t;

use super::State;
use super::effect::{Effect, Ended};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Incoming,
    Outgoing,
    Active,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Call {
    pub phase: Phase,
    pub number: Option<String>,
    /// Name of the iPhone contact for `number`.
    pub name: Option<String>,
    /// Start of the conversation (switch to `Active`).
    pub since: Option<Instant>,
    /// PC microphone muted by the daemon.
    pub muted: bool,
    /// The main call itself is on hold.
    pub hold: bool,
    /// Other call put on hold; second call ringing (empty number if hidden).
    pub held: Option<String>,
    pub waiting: Option<String>,
    /// HFP `call` indicator (the name mirrors the protocol).
    #[allow(clippy::struct_field_names)]
    call: bool,
    setup: u8,
    /// Call placed from the iPhone (went through `Outgoing`).
    dialed: bool,
    /// Start (MAP format), for the history.
    started: String,
}

/// Number as shown: "Hidden number" when absent or empty.
#[must_use]
pub fn shown_number(n: Option<&str>) -> &str {
    match n {
        Some(n) if !n.is_empty() => n,
        _ => t!("Hidden number"),
    }
}

impl Call {
    /// Number able to receive an SMS (separators removed, valid, not a landline): replies to a declined call.
    #[must_use]
    pub fn sms_number(&self, home: Option<Id>) -> Option<String> {
        let n = crate::model::phone::strip_separators(self.number.as_deref()?);
        crate::model::bmessage::validate_number(&n).ok()?;
        (!numbering::is_landline(&n, home)).then_some(n)
    }

    /// Name from the phonebook and number joined by `sep`, otherwise the number alone (or "Hidden number").
    #[must_use]
    pub fn caller(&self, sep: &str) -> String {
        match (self.name.as_deref(), self.number.as_deref()) {
            (Some(name), Some(n)) if !n.is_empty() => format!("{name}{sep}{n}"),
            (_, n) => shown_number(n).to_owned(),
        }
    }

    /// No call in progress.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Idle
    }

    /// What is displayed, without the raw HFP indicators.
    pub(super) fn view(&self) -> Call {
        Call { call: false, setup: 0, dialed: false, started: String::new(), ..self.clone() }
    }
}

impl State {
    /// Mutes or unmutes the current call's microphone (state only; audio is handled by the daemon).
    pub fn set_muted(&mut self, on: bool) -> Vec<Effect> {
        if self.call.is_idle() {
            return vec![];
        }
        let before = self.call.view();
        self.call.muted = on;
        self.call_changed(&before, vec![])
    }

    pub(super) fn call_changed(&self, before: &Call, mut fx: Vec<Effect>) -> Vec<Effect> {
        let now = self.call.view();
        if !now.is_idle() && now != *before {
            fx.push(Effect::Call(now));
        }
        fx
    }

    pub(super) fn on_call(&mut self, ev: HfEvent) -> Vec<Effect> {
        let home = self.home();
        let c = &mut self.call;
        match ev {
            HfEvent::SlcReady => {
                self.slc = true;
                vec![]
            }
            HfEvent::IncomingCall | HfEvent::Ring if c.is_idle() => {
                c.phase = Phase::Incoming;
                c.started = timestamp::now();
                vec![]
            }
            HfEvent::Clip { number } => {
                c.name = self.names.get(&numbering::key(&number, home)).cloned();
                c.number = Some(number);
                if c.is_idle() {
                    c.phase = Phase::Incoming;
                    c.started = timestamp::now();
                }
                vec![]
            }
            HfEvent::Lines { hold, held, waiting } => {
                (c.hold, c.held, c.waiting) = (hold, held, waiting);
                vec![]
            }
            HfEvent::Indicator { name: Indicator::Call, value } => {
                c.call = value == 1;
                if c.call {
                    if c.phase != Phase::Active {
                        if c.started.is_empty() {
                            c.started = timestamp::now();
                        }
                        c.phase = Phase::Active;
                        c.since = Some(Instant::now());
                    }
                    return vec![];
                }
                if c.setup == 0 { self.end_call() } else { vec![] }
            }
            HfEvent::Indicator { name: Indicator::CallSetup, value } => {
                c.setup = value;
                match value {
                    0 if !c.call => self.end_call(),
                    2 | 3 if !c.call => {
                        if c.is_idle() {
                            c.started = timestamp::now();
                        }
                        c.phase = Phase::Outgoing;
                        c.dialed = true;
                        vec![]
                    }
                    _ => vec![],
                }
            }
            _ => vec![],
        }
    }

    pub(super) fn end_call(&mut self) -> Vec<Effect> {
        let c = std::mem::take(&mut self.call);
        if c.is_idle() {
            return vec![];
        }
        let kind = match (c.dialed, c.since) {
            (true, _) => CallKind::Out,
            (false, Some(_)) => CallKind::In,
            (false, None) => CallKind::Missed,
        };
        let secs = c.since.map_or(0, |t| t.elapsed().as_secs());
        let started = if c.started.is_empty() { timestamp::now() } else { c.started };
        vec![Effect::CallEnd(Ended { number: c.number.unwrap_or_default(), timestamp: started, kind, secs })]
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HfEvent;
    use crate::model::protocol::{CallKind, Out, Profile};
    use crate::model::state::State;
    use crate::model::state::effect::{Effect, Ended};
    use crate::model::state::test_support::{ind, shown};

    use super::*;

    fn ended(fx: &[Effect]) -> Ended {
        match fx {
            [Effect::CallEnd(e)] => e.clone(),
            _ => panic!("fin d'appel attendue : {fx:?}"),
        }
    }

    #[test]
    fn incoming_answered_then_ended() {
        let mut st = State::default();
        assert_eq!(shown(&st.apply(Out::Call(HfEvent::IncomingCall))).phase, Phase::Incoming);
        st.apply(ind("callsetup", 1));
        assert_eq!(st.apply(Out::Call(HfEvent::Ring)), []);
        assert_eq!(shown(&st.apply(Out::Call(HfEvent::Clip { number: "+331".into() }))).number.as_deref(), Some("+331"));
        assert_eq!(st.apply(Out::Call(HfEvent::Clip { number: "+331".into() })), []);
        let v = shown(&st.apply(ind("call", 1)));
        assert_eq!((v.phase, v.number.as_deref(), v.since.is_some()), (Phase::Active, Some("+331"), true));
        assert_eq!(st.apply(ind("callsetup", 0)), []);
        // Startup during a call: number learned without ringing.
        let mut late = State::default();
        late.apply(ind("call", 1));
        late.apply(ind("callsetup", 0));
        let v = shown(&late.apply(Out::Call(HfEvent::Clip { number: "+332".into() })));
        assert_eq!((v.phase, v.number.as_deref()), (Phase::Active, Some("+332")));
        let e = ended(&st.apply(ind("call", 0)));
        assert_eq!((e.number.as_str(), e.kind, e.timestamp.len()), ("+331", CallKind::In, 15));
        assert_eq!(st.call, Call::default());
    }

    #[test]
    fn mute_and_second_call() {
        let mut st = State::default();
        assert_eq!(st.set_muted(true), [], "no call: nothing to mute");
        st.apply(ind("call", 1));
        st.apply(Out::Call(HfEvent::Clip { number: "+331".into() }));
        assert!(shown(&st.set_muted(true)).muted);
        assert_eq!(st.set_muted(true), []);
        let lines = |hold, held: Option<&str>, waiting: Option<&str>| {
            Out::Call(HfEvent::Lines { hold, held: held.map(Into::into), waiting: waiting.map(Into::into) })
        };
        assert_eq!(shown(&st.apply(lines(false, None, Some("+332")))).waiting.as_deref(), Some("+332"));
        // Hold + answer: the second becomes the main call, the first goes on hold.
        st.apply(Out::Call(HfEvent::Clip { number: "+332".into() }));
        let v = shown(&st.apply(lines(false, Some("+331"), None)));
        assert_eq!((v.number.as_deref(), v.held.as_deref(), v.waiting), (Some("+332"), Some("+331"), None));
        // The second hangs up: only the first remains, on hold.
        st.apply(Out::Call(HfEvent::Clip { number: "+331".into() }));
        assert!(shown(&st.apply(lines(true, None, None))).hold);
        assert_eq!(ended(&st.apply(ind("call", 0))).kind, CallKind::In);
        assert!(!st.call.muted);
    }

    #[test]
    fn incoming_rejected_and_hfp_loss() {
        let mut st = State::default();
        st.apply(Out::Call(HfEvent::IncomingCall));
        st.apply(ind("callsetup", 1));
        let e = ended(&st.apply(ind("callsetup", 0)));
        assert_eq!((e.kind, e.secs, e.number.as_str()), (CallKind::Missed, 0, ""));
        st.apply(Out::Call(HfEvent::IncomingCall));
        assert_eq!(ended(&st.apply(Out::Status { link: Profile::Hfp, up: false })).kind, CallKind::Missed);
        assert_eq!(st.call.phase, Phase::Idle);
    }

    #[test]
    fn outgoing_call() {
        let mut st = State::default();
        assert!(matches!(&st.apply(ind("callsetup", 2))[..], [Effect::Call(c)] if c.phase == Phase::Outgoing));
        assert!(matches!(&st.apply(ind("call", 1))[..], [Effect::Call(c)] if c.phase == Phase::Active && c.since.is_some()));
        st.apply(ind("callsetup", 0));
        assert_eq!(ended(&st.apply(ind("call", 0))).kind, CallKind::Out);
    }

    #[test]
    fn unanswered_outgoing_call_keeps_its_number() {
        let mut st = State::default();
        st.apply(ind("callsetup", 3));
        assert!(matches!(&st.apply(Out::Call(HfEvent::Clip { number: "+331".into() }))[..], [Effect::Call(c)] if c.phase == Phase::Outgoing));
        let e = ended(&st.apply(ind("callsetup", 0)));
        assert_eq!((e.kind, e.secs, e.number.as_str()), (CallKind::Out, 0, "+331"));
    }

    #[test]
    fn muted_event_reaches_clients() {
        let mut st = State::default();
        assert_eq!(st.apply(Out::Muted { on: true }), [], "no call");
        st.apply(Out::Call(HfEvent::IncomingCall));
        st.apply(ind("call", 1));
        assert!(shown(&st.apply(Out::Muted { on: true })).muted);
        assert!(!shown(&st.apply(Out::Muted { on: false })).muted);
    }
}
