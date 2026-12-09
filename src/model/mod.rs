//! Types shared by the whole program (daemon, interface, command-line tool): plain data and the rules
//! that check it, without any access to Bluetooth, D-Bus, files or the database.

pub mod address;
pub mod attachment;
pub mod bmessage;
pub mod call;
pub mod numbering;
pub mod phone;
pub mod protocol;
pub mod settings;
pub mod sms;
pub mod state;
pub mod tapback;
