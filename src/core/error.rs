use std::fmt;

use crate::translate;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    InvalidNumber(String),
    InvalidAddress(String),
    InvalidFolder(String),
    /// `HOME` missing: no configuration or data directory.
    NoHome,
    TransferFailed,
    TransferTimeout,
    Dbus(#[from] zbus::Error),
    Fdo(#[from] zbus::fdo::Error),
    Io(#[from] std::io::Error),
    Database(#[from] rusqlite::Error),
    Hfp(String),
    /// `user_version` of a history written by a newer version (or corrupted).
    DatabaseVersion(i64),
    /// A pairing is already running (one at a time).
    PairingBusy,
    /// `Confirm` received while no passkey is waiting.
    NoConfirmation,
    /// Client input rejected before any action.
    Invalid(Field),
    /// Client command that is not valid JSON or not a known command.
    BadCommand(serde_json::Error),
    /// Settings edited from an older revision: applying them would undo a change made elsewhere.
    StaleSettings,
    /// `XDG_RUNTIME_DIR` missing or relative: no socket path.
    NoRuntimeDirectory,
    /// A bounded queue is full: the command is dropped, not delayed.
    Busy(Queue),
    /// Command only the `bluez-messaged` daemon handles, sent to an engine.
    DaemonOnly,
    /// Operation bounded in time that did not finish.
    Timeout,
    /// Microphone mute requested outside a call.
    MicrophoneNoCall,
    /// `wpctl` did not report a usable default source.
    MicrophoneNoSource,
    /// Command needing an iPhone while the daemon runs in setup mode.
    NoDevice,
    /// Command refused by the daemon in its current state.
    Refused(Refusal),
    /// Write that failed; details are logged by the daemon only.
    NotSaved(Store),
    /// History that cannot be loaded or regrouped.
    History(Box<Error>),
    /// Device file that cannot be written.
    DeviceNotSaved(std::io::Error),
    /// Slow read not queued.
    Reads(Refused),
    /// Internal channel of the daemon closed.
    Stopped(Channel),
}

/// Reason named by [`Error::Refused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Unknown conversation or marker past its last item.
    ReadMark,
    /// HFP down or a call already in progress or being dialed.
    CallUnavailable,
    InCall,
    ReconnectRunning,
    /// Address given on the command line: the device cannot change.
    AddressFromCli,
    /// Address not among the paired devices.
    UnknownDevice,
    /// Device configured in the daemon: it cannot be removed.
    DeviceInUse,
}

/// Data named by [`Error::NotSaved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    ConversationState,
    Delete,
    Settings,
    Purge,
    Clear,
}

/// Channel named by [`Error::Stopped`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Engine,
    Commands,
}

/// Client field rejected by [`Error::Invalid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// Empty text or longer than the given number of characters.
    Text(usize),
    ReadMarker,
    Search,
    HistoryRequest,
    Deletion,
    Conversation,
    Language,
    Retention,
    Country,
    QuickReplies,
}

/// Queue named by [`Error::Busy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queue {
    Send,
    Hfp,
    Setup,
}

/// Why a read was not queued.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Queue full: retry later.
    Busy,
    /// Read task stopped.
    Stopped,
}

impl Refused {
    /// Message for the requester.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Busy => translate!("history busy, try again").to_owned(),
            Self::Stopped => translate!("cannot read the history").to_owned(),
        }
    }
}

/// Translated messages (`thiserror` only accepts literals); system details left as is.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sentence = match self {
            Self::InvalidNumber(text) => translate!("invalid number: {0}", crate::core::log::mask(text)),
            Self::InvalidAddress(address) => translate!("invalid Bluetooth address: {0}", crate::core::log::mask(address)),
            Self::InvalidFolder(folder) => translate!("invalid MAP folder: {0}", format!("{folder:?}")),
            Self::NoHome => translate!("HOME not set").to_owned(),
            Self::TransferFailed => translate!("OBEX transfer failed").to_owned(),
            Self::TransferTimeout => translate!("OBEX transfer timed out").to_owned(),
            Self::Dbus(error) => format!("D-Bus: {error}"),
            Self::Fdo(error) => format!("D-Bus: {error}"),
            Self::Io(error) => translate!("I/O: {0}", error),
            Self::Database(error) => format!("SQLite: {error}"),
            Self::Hfp(error) => format!("HFP: {error}"),
            Self::DatabaseVersion(version) => translate!("history database version {0} is not supported", version),
            Self::PairingBusy => translate!("pairing already in progress").to_owned(),
            Self::NoConfirmation => translate!("no pairing waiting for confirmation").to_owned(),
            Self::Invalid(Field::Text(maximum)) => translate!("empty text or longer than {0} characters", maximum),
            Self::Invalid(Field::ReadMarker) => translate!("invalid read marker").to_owned(),
            Self::Invalid(Field::Search) => translate!("invalid search").to_owned(),
            Self::Invalid(Field::HistoryRequest) => translate!("invalid history request").to_owned(),
            Self::Invalid(Field::Deletion) => translate!("invalid deletion").to_owned(),
            Self::Invalid(Field::Conversation) => translate!("invalid conversation").to_owned(),
            Self::Invalid(Field::Language) => translate!("invalid language code").to_owned(),
            Self::Invalid(Field::Retention) => translate!("invalid retention").to_owned(),
            Self::Invalid(Field::Country) => translate!("unknown country").to_owned(),
            Self::Invalid(Field::QuickReplies) => translate!("invalid quick replies").to_owned(),
            // Kind and position only: serde quotes the offending value (number, address).
            Self::BadCommand(error) => translate!("unreadable command: {0}", format!("{:?} {}:{}", error.classify(), error.line(), error.column())),
            Self::StaleSettings => translate!("settings changed elsewhere, try again").to_owned(),
            Self::NoRuntimeDirectory => translate!("XDG_RUNTIME_DIR missing or relative").to_owned(),
            Self::Busy(Queue::Send) => translate!("send queue full").to_owned(),
            Self::Busy(Queue::Hfp) => translate!("HFP busy").to_owned(),
            Self::Busy(Queue::Setup) => translate!("setup queue full").to_owned(),
            Self::DaemonOnly => translate!("command handled by the bluez-messaged daemon").to_owned(),
            Self::Timeout => translate!("timed out").to_owned(),
            Self::MicrophoneNoCall => translate!("microphone: no call in progress").to_owned(),
            Self::MicrophoneNoSource => translate!("microphone: default source not found").to_owned(),
            Self::NoDevice => translate!("no device configured").to_owned(),
            Self::Refused(Refusal::ReadMark) => translate!("mark as read: unknown conversation or future date").to_owned(),
            Self::Refused(Refusal::CallUnavailable) => translate!("cannot call: phone not linked or a call is already in progress").to_owned(),
            Self::Refused(Refusal::InCall) => translate!("not during a call").to_owned(),
            Self::Refused(Refusal::ReconnectRunning) => translate!("reconnection already in progress").to_owned(),
            Self::Refused(Refusal::AddressFromCli) => translate!("address set on the command line").to_owned(),
            Self::Refused(Refusal::UnknownDevice) => translate!("unknown device (not paired)").to_owned(),
            Self::Refused(Refusal::DeviceInUse) => translate!("device in use: choose another one first").to_owned(),
            Self::NotSaved(Store::ConversationState) => translate!("cannot save the conversation state (history)").to_owned(),
            Self::NotSaved(Store::Delete) => translate!("cannot delete (history)").to_owned(),
            Self::NotSaved(Store::Settings) => translate!("cannot save settings").to_owned(),
            Self::NotSaved(Store::Purge) => translate!("cannot purge the history").to_owned(),
            Self::NotSaved(Store::Clear) => translate!("cannot clear the history").to_owned(),
            Self::History(error) => translate!("history: {0}", error),
            Self::DeviceNotSaved(error) => translate!("cannot save the device: {0}", error),
            Self::Reads(error) => error.message(),
            Self::Stopped(Channel::Engine) => translate!("engine stopped").to_owned(),
            Self::Stopped(Channel::Commands) => translate!("command channel closed").to_owned(),
        };
        f.write_str(&sentence)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn bad_command_hides_value() {
        let error = serde_json::from_str::<u8>("\"+33600000001\"").unwrap_err();
        assert!(!Error::BadCommand(error).to_string().contains("336"));
    }

    #[test]
    fn invalid_input_masked() {
        let text = Error::InvalidNumber("+33600000001x".into()).to_string();
        assert!(!text.contains("33600000") && text.ends_with("****001x"), "{text}");
        let shown_address = Error::InvalidAddress("AA:BB:CC:DD:EE:FG".into()).to_string();
        assert!(!shown_address.contains("AA:BB") && shown_address.ends_with("****E:FG"), "{shown_address}");
    }
}
