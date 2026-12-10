//! Daemon mode: the engine driven through JSON lines.
//! Input (stdin): `{"cmd":"send","to":…,"text":…}`, `{"cmd":"answer"}`, `{"cmd":"hangup"}`, `{"cmd":"quit"}`.
//! Output (stdout): see [`Out`]. End of stdin = stop.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::controller::engine::Engine;
use crate::core::error::Result;
use crate::model::address::BluetoothAddress;
use crate::model::protocol::{Command, Out, parse_command};
use crate::service::ipc::MAXIMUM_LINE;
use crate::translate;

/// Writes a value as JSON on one stdout line (format of CLI and daemon outputs).
///
/// # Errors
/// Stdout closed (`EPIPE`: reader gone) or unwritable; the caller stops printing.
pub fn emit<T: serde::Serialize>(value: &T) -> std::io::Result<()> {
    use std::io::Write as _;
    let text = serde_json::to_string(value)?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{text}")?;
    out.flush()
}

/// `serve` mode loop: JSON commands on stdin, outputs on stdout, until `quit` or end of stdin.
///
/// # Errors
/// Reading stdin impossible. A line longer than [`MAXIMUM_LINE`] bytes ends the loop, like on the socket.
pub async fn serve(address: &BluetoothAddress, interval: Duration) -> Result<()> {
    let (engine, mut events) = Engine::start(address, interval);
    let printer = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Err(error) = emit(&event) {
                tracing::debug!("stdout: {error}");
                break;
            }
        }
    });

    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if (&mut stdin).take(MAXIMUM_LINE as u64 + 1).read_until(b'\n', &mut buffer).await? == 0 {
            break;
        }
        if buffer.last() != Some(&b'\n') && buffer.len() > MAXIMUM_LINE {
            let _ = emit(&Out::Error { message: translate!("line longer than {0} bytes rejected", MAXIMUM_LINE) });
            break;
        }
        let line = String::from_utf8_lossy(&buffer);
        if line.trim().is_empty() {
            continue;
        }
        let outcome = match parse_command(&line) {
            Ok(Command::Quit) => break,
            Ok(command) => engine.submit(command),
            Err(error) => Err(error),
        };
        if let Err(error) = outcome {
            let _ = emit(&Out::Error { message: error.to_string() });
        }
    }
    engine.shutdown().await;
    // The engine tasks are finished: the channel closes, printing drains then stops.
    let _ = tokio::time::timeout(Duration::from_secs(1), printer).await;
    Ok(())
}
