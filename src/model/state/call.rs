//! Current call: phases, caller, mute, and how the hands-free events move it along.

use std::time::Instant;

use crate::core::support::timestamp;
use crate::model::call::{HandsFreeEvent, Indicator};
use crate::model::numbering::{self, Id};
use crate::model::protocol::CallKind;
use crate::translate;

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
pub fn shown_number(number: Option<&str>) -> &str {
    match number {
        Some(number) if !number.is_empty() => number,
        _ => translate!("Hidden number"),
    }
}

impl Call {
    /// Number able to receive an SMS (separators removed, valid, not a landline): replies to a declined call.
    #[must_use]
    pub fn sms_number(&self, home: Option<Id>) -> Option<String> {
        let number = crate::model::phone::strip_separators(self.number.as_deref()?);
        crate::model::bmessage::validate_number(&number).ok()?;
        (!numbering::is_landline(&number, home)).then_some(number)
    }

    /// Name from the phonebook and number joined by `sep`, otherwise the number alone (or "Hidden number").
    #[must_use]
    pub fn caller(&self, sep: &str) -> String {
        match (self.name.as_deref(), self.number.as_deref()) {
            (Some(name), Some(number)) if !number.is_empty() => format!("{name}{sep}{number}"),
            (_, number) => shown_number(number).to_owned(),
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

    pub(super) fn call_changed(&self, before: &Call, mut effects: Vec<Effect>) -> Vec<Effect> {
        let now = self.call.view();
        if !now.is_idle() && now != *before {
            effects.push(Effect::Call(now));
        }
        effects
    }

    pub(super) fn on_call(&mut self, event: HandsFreeEvent) -> Vec<Effect> {
        let home = self.home();
        let call = &mut self.call;
        match event {
            HandsFreeEvent::ServiceLevelConnectionReady => {
                self.service_level_connection = true;
                vec![]
            }
            HandsFreeEvent::IncomingCall | HandsFreeEvent::Ring if call.is_idle() => {
                call.phase = Phase::Incoming;
                call.started = timestamp::now();
                vec![]
            }
            HandsFreeEvent::Clip { number } => {
                call.name = self.names.get(&numbering::key(&number, home)).cloned();
                call.number = Some(number);
                if call.is_idle() {
                    call.phase = Phase::Incoming;
                    call.started = timestamp::now();
                }
                vec![]
            }
            HandsFreeEvent::Lines { hold, held, waiting } => {
                (call.hold, call.held, call.waiting) = (hold, held, waiting);
                vec![]
            }
            HandsFreeEvent::Indicator { name: Indicator::Call, value } => {
                call.call = value == 1;
                if call.call {
                    if call.phase != Phase::Active {
                        if call.started.is_empty() {
                            call.started = timestamp::now();
                        }
                        call.phase = Phase::Active;
                        call.since = Some(Instant::now());
                    }
                    return vec![];
                }
                if call.setup == 0 { self.end_call() } else { vec![] }
            }
            HandsFreeEvent::Indicator { name: Indicator::CallSetup, value } => {
                call.setup = value;
                match value {
                    0 if !call.call => self.end_call(),
                    2 | 3 if !call.call => {
                        if call.is_idle() {
                            call.started = timestamp::now();
                        }
                        call.phase = Phase::Outgoing;
                        call.dialed = true;
                        vec![]
                    }
                    _ => vec![],
                }
            }
            _ => vec![],
        }
    }

    pub(super) fn end_call(&mut self) -> Vec<Effect> {
        let call = std::mem::take(&mut self.call);
        if call.is_idle() {
            return vec![];
        }
        let kind = match (call.dialed, call.since) {
            (true, _) => CallKind::Out,
            (false, Some(_)) => CallKind::In,
            (false, None) => CallKind::Missed,
        };
        let seconds = call.since.map_or(0, |since| since.elapsed().as_secs());
        let started = if call.started.is_empty() { timestamp::now() } else { call.started };
        vec![Effect::CallEnd(Ended { number: call.number.unwrap_or_default(), timestamp: started, kind, seconds })]
    }
}

#[cfg(test)]
mod tests {
    use crate::model::call::HandsFreeEvent;
    use crate::model::protocol::{CallKind, Out, Profile};
    use crate::model::state::State;
    use crate::model::state::effect::{Effect, Ended};
    use crate::model::state::test_support::{indicator, shown};

    use super::*;

    fn ended(effects: &[Effect]) -> Ended {
        match effects {
            [Effect::CallEnd(entry)] => entry.clone(),
            _ => panic!("fin d'appel attendue : {effects:?}"),
        }
    }

    #[test]
    fn incoming_answered_then_ended() {
        let mut state = State::default();
        assert_eq!(shown(&state.apply(Out::Call(HandsFreeEvent::IncomingCall))).phase, Phase::Incoming);
        state.apply(indicator("callsetup", 1));
        assert_eq!(state.apply(Out::Call(HandsFreeEvent::Ring)), []);
        assert_eq!(shown(&state.apply(Out::Call(HandsFreeEvent::Clip { number: "+331".into() }))).number.as_deref(), Some("+331"));
        assert_eq!(state.apply(Out::Call(HandsFreeEvent::Clip { number: "+331".into() })), []);
        let view = shown(&state.apply(indicator("call", 1)));
        assert_eq!((view.phase, view.number.as_deref(), view.since.is_some()), (Phase::Active, Some("+331"), true));
        assert_eq!(state.apply(indicator("callsetup", 0)), []);
        // Startup during a call: number learned without ringing.
        let mut late = State::default();
        late.apply(indicator("call", 1));
        late.apply(indicator("callsetup", 0));
        let view = shown(&late.apply(Out::Call(HandsFreeEvent::Clip { number: "+332".into() })));
        assert_eq!((view.phase, view.number.as_deref()), (Phase::Active, Some("+332")));
        let entry = ended(&state.apply(indicator("call", 0)));
        assert_eq!((entry.number.as_str(), entry.kind, entry.timestamp.len()), ("+331", CallKind::In, 15));
        assert_eq!(state.call, Call::default());
    }

    #[test]
    fn mute_and_second_call() {
        let mut state = State::default();
        assert_eq!(state.set_muted(true), [], "no call: nothing to mute");
        state.apply(indicator("call", 1));
        state.apply(Out::Call(HandsFreeEvent::Clip { number: "+331".into() }));
        assert!(shown(&state.set_muted(true)).muted);
        assert_eq!(state.set_muted(true), []);
        let lines = |hold, held: Option<&str>, waiting: Option<&str>| {
            Out::Call(HandsFreeEvent::Lines { hold, held: held.map(Into::into), waiting: waiting.map(Into::into) })
        };
        assert_eq!(shown(&state.apply(lines(false, None, Some("+332")))).waiting.as_deref(), Some("+332"));
        // Hold + answer: the second becomes the main call, the first goes on hold.
        state.apply(Out::Call(HandsFreeEvent::Clip { number: "+332".into() }));
        let view = shown(&state.apply(lines(false, Some("+331"), None)));
        assert_eq!((view.number.as_deref(), view.held.as_deref(), view.waiting), (Some("+332"), Some("+331"), None));
        // The second hangs up: only the first remains, on hold.
        state.apply(Out::Call(HandsFreeEvent::Clip { number: "+331".into() }));
        assert!(shown(&state.apply(lines(true, None, None))).hold);
        assert_eq!(ended(&state.apply(indicator("call", 0))).kind, CallKind::In);
        assert!(!state.call.muted);
    }

    #[test]
    fn incoming_rejected_and_hfp_loss() {
        let mut state = State::default();
        state.apply(Out::Call(HandsFreeEvent::IncomingCall));
        state.apply(indicator("callsetup", 1));
        let entry = ended(&state.apply(indicator("callsetup", 0)));
        assert_eq!((entry.kind, entry.seconds, entry.number.as_str()), (CallKind::Missed, 0, ""));
        state.apply(Out::Call(HandsFreeEvent::IncomingCall));
        assert_eq!(ended(&state.apply(Out::Status { link: Profile::Hfp, up: false })).kind, CallKind::Missed);
        assert_eq!(state.call.phase, Phase::Idle);
    }

    #[test]
    fn outgoing_call() {
        let mut state = State::default();
        assert!(matches!(&state.apply(indicator("callsetup", 2))[..], [Effect::Call(call)] if call.phase == Phase::Outgoing));
        assert!(matches!(&state.apply(indicator("call", 1))[..], [Effect::Call(call)] if call.phase == Phase::Active && call.since.is_some()));
        state.apply(indicator("callsetup", 0));
        assert_eq!(ended(&state.apply(indicator("call", 0))).kind, CallKind::Out);
    }

    #[test]
    fn unanswered_outgoing_call_keeps_its_number() {
        let mut state = State::default();
        state.apply(indicator("callsetup", 3));
        assert!(matches!(&state.apply(Out::Call(HandsFreeEvent::Clip { number: "+331".into() }))[..], [Effect::Call(call)] if call.phase == Phase::Outgoing));
        let entry = ended(&state.apply(indicator("callsetup", 0)));
        assert_eq!((entry.kind, entry.seconds, entry.number.as_str()), (CallKind::Out, 0, "+331"));
    }

    #[test]
    fn muted_event_reaches_clients() {
        let mut state = State::default();
        assert_eq!(state.apply(Out::Muted { on: true }), [], "no call");
        state.apply(Out::Call(HandsFreeEvent::IncomingCall));
        state.apply(indicator("call", 1));
        assert!(shown(&state.apply(Out::Muted { on: true })).muted);
        assert!(!shown(&state.apply(Out::Muted { on: false })).muted);
    }
}
