use crate::model::call::HandsFreeEvent;
use crate::model::protocol::Out;
use crate::model::sms::Folder;

    use crate::model::sms::Sms;


pub(super) fn sms(handle: &str, new: bool) -> Out {
    Out::Sms { sms: Sms { handle: handle.into(), text: "t".into(), ..Default::default() }, folder: Folder::Inbox, new }
}

pub(super) fn indicator(name: &str, value: u8) -> Out {
    Out::Call(HandsFreeEvent::Indicator { name: name.into(), value })
}

pub(super) fn open(number: Option<&str>) -> Out {
    Out::Open { number: number.map(str::to_owned) }
}
