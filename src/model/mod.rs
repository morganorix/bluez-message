//! Types shared by the whole program (daemon, interface, command-line tool): plain data and the rules
//! that check it, without any access to Bluetooth, D-Bus, files or the database.

pub mod call;
pub mod protocol;
pub mod sms;
