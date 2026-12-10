//! `bluez-message`: iPhone SMS and calls in an egui window. Client of the `bluez-messaged` daemon
//! (engine and notifications): closing the window interrupts nothing.

use std::fs::{File, TryLockError};
use std::process::ExitCode;

use bluez_message::service::ipc::forward_open;
use bluez_message::view;
use clap::Parser;
use eframe::egui;

#[derive(Parser)]
#[command(about = "iPhone SMS and calls: client window of the bluez-messaged daemon")]
struct Arguments {
    /// Shows the SMS conversation with this number (passed on to the window already open).
    #[arg(long, value_name = "NUMBER", value_parser = open_number)]
    open: Option<String>,
}

/// Number set by the daemon in the environment ([`bluez_message::service::ipc::OPEN_ENV`]); an invalid or
/// inherited value is ignored (never printed: it is a number).
fn env_open() -> Option<String> {
    let raw = std::env::var(bluez_message::service::ipc::OPEN_ENV).ok()?;
    let number = open_number(&raw);
    if number.is_err() {
        tracing::warn!("{}: invalid number ignored", bluez_message::service::ipc::OPEN_ENV);
    }
    number.ok()
}

/// Same form as the daemon check: separators removed, `+` then 3 to 20 digits.
fn open_number(raw: &str) -> Result<String, String> {
    let number = bluez_message::model::phone::strip_separators(raw);
    bluez_message::model::bmessage::validate_number(&number).map_err(|error| error.to_string())?;
    Ok(number)
}

fn main() -> ExitCode {
    bluez_message::core::log::initialize();
    bluez_message::core::support::process::forbid_core_dumps();
    let mut arguments = Arguments::parse();
    arguments.open = arguments.open.or_else(env_open);
    // Single window: a second launch brings the first forward and exits.
    let _lock = match instance_lock() {
        Ok(file) => file,
        Err(TryLockError::WouldBlock) => {
            // The open window comes forward (on `--open` if given); without the daemon, it stays as it is.
            return match (forward_open(arguments.open.clone()), arguments.open) {
                (Ok(()), _) => ExitCode::SUCCESS,
                (Err(error), Some(_)) => {
                    eprintln!("bluez-message: {error}");
                    ExitCode::FAILURE
                }
                (Err(_), None) => {
                    eprintln!("bluez-message: already open");
                    ExitCode::SUCCESS
                }
            };
        }
        Err(TryLockError::Error(error)) => {
            tracing::warn!("instance lock: {error}");
            None
        }
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title("bmessage")
        .with_app_id("bluez-message")
        .with_inner_size([900.0, 640.0])
        .with_min_inner_size([640.0, 420.0])
        .with_active(true);
    view::run("bluez-message", viewport, true, move |context| view::layout::App::new(context.palette, context.tx, context.events, arguments.open))
}

/// Instance lock `bluez-message-gui.lock` next to the daemon socket, released by the system on exit (even
/// on crash). `WouldBlock`: a window is already open. Without `XDG_RUNTIME_DIR`: no lock.
fn instance_lock() -> Result<Option<File>, TryLockError> {
    let Ok(path) = bluez_message::core::config::gui_lock_path() else { return Ok(None) };
    let file = bluez_message::service::ipc::lock_file(&path).map_err(TryLockError::Error)?;
    file.try_lock()?;
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_number_normalises_and_rejects() {
        assert_eq!(open_number("+33 6 00-00-00-00").unwrap(), "+33600000000");
        assert!(open_number("abc").is_err());
        assert!(Arguments::try_parse_from(["bluez-message", "--open", "12"]).is_err());
    }
}
