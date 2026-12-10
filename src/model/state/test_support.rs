use crate::model::call::HfEvent;
use crate::model::protocol::{Hit, Out};
use crate::model::sms::Sms;

    use crate::model::sms::Folder;
    use crate::model::state::call::Call;
    use crate::model::state::effect::Effect;

pub(super) fn hit(id: i64, ts: &str, text: &str) -> Hit {
    Hit { id, key: "600000001".into(), number: "+33600000001".into(), timestamp: ts.into(), text: text.into(), outgoing: false }
}

pub(super) fn sms(handle: &str, addr: &str, ts: &str, text: &str, sent: bool) -> Out {
    let mut sms = Sms { handle: handle.into(), timestamp: ts.into(), text: text.into(), ..Default::default() };
    if sent {
        sms.recipient_address = addr.into();
    } else {
        sms.address = addr.into();
        sms.sender = "Alice".into();
    }
    Out::Sms { sms, folder: if sent { Folder::Sent } else { Folder::Inbox }, new: false }
}

pub(super) fn ind(name: &str, value: u8) -> Out {
    Out::Call(HfEvent::Indicator { name: name.into(), value })
}

pub(super) fn shown(fx: &[Effect]) -> Call {
    match fx {
        [Effect::Call(call)] => call.clone(),
        _ => panic!("vue d'appel attendue : {fx:?}"),
    }
}
