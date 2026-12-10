//! `bluez-messaged`: the iPhone SMS/calls daemon. Holds the MAP + calls engine, notifies on behalf of Navi
//! (even with the window closed) and serves the state to clients (GUI) on `$XDG_RUNTIME_DIR/bluez-message.sock`.

use std::process::ExitCode;

use bluez_message::controller::daemon::{Exit, Options, run};
use bluez_message::model::address::BluetoothAddress;
use clap::Parser;

#[derive(Parser)]
#[command(about = "iPhone SMS/call relay daemon (Navi notifications, socket for the GUI)")]
struct Arguments {
    /// iPhone Bluetooth address; default: contents of ~/.config/bluez-message/device.
    address: Option<BluetoothAddress>,
    /// MAP polling period in seconds.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(2..=300))]
    interval: u64,
}

#[tokio::main]
async fn main() -> ExitCode {
    bluez_message::core::log::initialize();
    bluez_message::core::support::process::forbid_core_dumps();
    let arguments = Arguments::parse();
    match run(Options { address: arguments.address, interval: arguments.interval }).await {
        Ok(Exit::Done) => ExitCode::SUCCESS,
        // New iPhone: the same binary restarts (same PID under systemd) and rereads `device`.
        Ok(Exit::Restart) => {
            use std::os::unix::process::CommandExt;
            let restarted = std::env::current_exe().map(|exe| std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec());
            eprintln!("bluez-messaged: restart: {}", restarted.map_or_else(|error| error.to_string(), |error| error.to_string()));
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("bluez-messaged: {error}");
            ExitCode::FAILURE
        }
    }
}
