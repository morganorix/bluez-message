//! Pages of the windows: conversation list, conversation thread and its composer, settings, setup wizard.

mod call;
pub(crate) mod composer;
pub(crate) mod convs;
pub(crate) mod prefs;
pub(crate) mod setup;
pub(crate) mod thread;

pub use call::Popin;
