use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use futures_util::StreamExt;

use bluez_message::controller::json_lines::emit;
use bluez_message::core::error::Result;
use bluez_message::model::address::BluetoothAddress;
use bluez_message::model::call::HandsFreeEvent;
use bluez_message::model::sms::Folder;
use bluez_message::{core::i18n, service::hfp, service::map::MapClient, translate};

#[derive(Parser)]
#[command(about = "iPhone SMS/call relay over Bluetooth (MAP + HFP)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List a MAP folder (inbox, sent, outbox, deleted), one JSON per line
    List { address: BluetoothAddress, #[arg(default_value = "inbox")] folder: String },
    /// Send an SMS
    Send { address: BluetoothAddress, to: String, text: String },
    /// Watch the inbox by polling, one JSON per line
    Watch { address: BluetoothAddress, #[arg(long, default_value_t = 5)] interval: u64 },
    /// Raw RFCOMM hands-free unit (no audio), one JSON per line; requires `hfp_hf` disabled in WirePlumber
    Hfp { address: BluetoothAddress, #[arg(long)] answer: bool },
    /// MAP + HFP daemon driven by JSON lines (stdin/stdout), for the bar
    Serve { address: BluetoothAddress, #[arg(long, default_value_t = 5)] interval: u64 },
    /// Export the history (or one conversation) to a JSON file of the Downloads folder, via the daemon
    Export { #[arg(long)] key: Option<String> },
    /// Translation files (see locales/README.md)
    Locale {
        #[command(subcommand)]
        action: LocaleCommand,
    },
}

#[derive(Subcommand)]
enum LocaleCommand {
    /// Print the up-to-date template (all keys, empty values) to copy to ~/.config/bluez-message/locales/<lang>.json
    Template,
    /// Check a translation file: missing or unknown keys, {n} markers
    Check { file: std::path::PathBuf },
}

#[tokio::main]
async fn main() -> ExitCode {
    bluez_message::core::log::initialize();
    bluez_message::core::support::process::forbid_core_dumps();
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{}", translate!("error: {0}", error));
            ExitCode::FAILURE
        }
    }
}

/// Whole duration of a one-shot MAP command (connection included).
const ONESHOT_TIMEOUT: Duration = Duration::from_secs(120);

/// Bounds a one-shot command; on expiry the dropped session is released by obexd.
async fn oneshot<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(ONESHOT_TIMEOUT, future)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "MAP"))?
}

/// Closes the session; the command error wins, a failed close is only logged.
async fn finish<T>(client: MapClient, outcome: Result<T>) -> Result<T> {
    if let Err(error) = client.close().await {
        tracing::warn!("MAP close: {error}");
    }
    outcome
}

/// `Ok(FAILURE)`: failure already reported (incomplete translation file).
async fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::List { address, folder } => {
            let folder: Folder = folder.parse()?;
            let list = oneshot(async {
                let client = MapClient::connect(&address).await?;
                let outcome = client.list(folder).await;
                finish(client, outcome).await
            }).await?;
            for message in &list {
                if emit(message).is_err() {
                    break;
                }
            }
        }
        Command::Send { address, to, text } => {
            oneshot(async {
                let client = MapClient::connect(&address).await?;
                let outcome = client.send(&to, &text).await;
                finish(client, outcome).await
            }).await?;
        }
        Command::Watch { address, interval } => {
            let client = MapClient::connect(&address).await?;
            let outcome: Result<()> = async {
                let stream = client.watch(Duration::from_secs(interval.max(1)));
                tokio::pin!(stream);
                loop {
                    tokio::select! {
                        item = stream.next() => match item { Some(item) => if emit(&item?).is_err() { break }, None => break },
                        _ = tokio::signal::ctrl_c() => break,
                    }
                }
                Ok(())
            }.await;
            finish(client, outcome).await?;
        }
        Command::Hfp { address, answer } => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let run = hfp::run(&address, rx, |event| {
                match event {
                    HandsFreeEvent::Clip { number } => tracing::info!(number = %hfp::mask(number), "CLIP"),
                    HandsFreeEvent::IncomingCall if answer => { let _ = tx.try_send(hfp::HandsFreeCommand::Answer); }
                    _ => {}
                }
                let _ = emit(event);
            });
            tokio::select! {
                outcome = run => outcome?,
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Command::Serve { address, interval } => {
            bluez_message::controller::json_lines::serve(&address, Duration::from_secs(interval.max(1))).await?;
        }
        Command::Export { key } => match tokio::task::spawn_blocking(move || export(key)).await.map_err(std::io::Error::other)?? {
            Ok(path) => println!("{path}"),
            Err(message) => {
                eprintln!("{}", translate!("error: {0}", message));
                return Ok(ExitCode::FAILURE);
            }
        },
        Command::Locale { action: LocaleCommand::Template } => print!("{}", i18n::TEMPLATE),
        Command::Locale { action: LocaleCommand::Check { file } } => {
            let json = std::fs::read_to_string(&file)?;
            match i18n::check(&json) {
                Ok(issues) if issues.is_empty() => println!("{}", translate!("{0}: complete", file.display())),
                Ok(issues) => {
                    for issue in &issues {
                        println!("{issue}");
                    }
                    eprintln!("{}", translate!("{0} issue(s)", issues.len()));
                    return Ok(ExitCode::FAILURE);
                }
                Err(error) => {
                    eprintln!("{}", translate!("invalid JSON: {0}", error));
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Asks the running daemon for an export ([`Command::Export`]) and waits for its answer, skipping the snapshot sent
/// first; returns the path of the written file, or the daemon's refusal (already translated).
fn export(key: Option<String>) -> Result<std::result::Result<String, String>> {
    use bluez_message::model::protocol::Command as Request;
    use std::io::{BufRead, Read, Write};
    /// Snapshot lines can carry a whole conversation page: generous bound, still finite.
    const MAXIMUM: u64 = 16 * 1024 * 1024;
    let mut stream = std::os::unix::net::UnixStream::connect(bluez_message::core::config::socket_path()?)?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut line = serde_json::to_vec(&Request::Export { key }).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reader = std::io::BufReader::new(stream);
    loop {
        line.clear();
        if (&mut reader).take(MAXIMUM).read_until(b'\n', &mut line)? == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        if let Some(done) = serde_json::from_slice(&line).ok().and_then(export_reply) {
            return Ok(done);
        }
    }
}

/// Answer to [`bluez_message::model::protocol::Command::Export`] among the daemon's lines; anything else (snapshot, broadcast errors) is skipped.
fn export_reply(out: bluez_message::model::protocol::Out) -> Option<std::result::Result<String, String>> {
    use bluez_message::model::protocol::Out;
    match out {
        Out::Exported { path } => Some(Ok(path)),
        Out::ExportFailed { message } => Some(Err(message)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::export_reply;
    use bluez_message::model::protocol::Out;

    #[test]
    fn export_waits_for_its_own_answer() {
        assert_eq!(export_reply(Out::Error { message: "calls unavailable".into() }), None, "broadcast error skipped");
        assert_eq!(export_reply(Out::ExportFailed { message: "x".into() }), Some(Err("x".into())));
        assert_eq!(export_reply(Out::Exported { path: "/tmp/x.json".into() }), Some(Ok("/tmp/x.json".into())));
    }
}
