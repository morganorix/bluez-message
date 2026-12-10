//! Slow history reads (search, pages, export) served one at a time by a task of their own, on the
//! read-only connection of a [`Reader`]: the daemon loop only queues them and keeps receiving SMS,
//! calls and commands meanwhile.

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::core::error::Refused;
use crate::model::protocol::{Cursor, Out};
use crate::service::history::Reader;
use crate::translate;

/// Reads waiting for their turn; beyond, the requester is told to retry.
const QUEUE: usize = 4;
/// Longest wait for room in the requester's channel: past it the reply is dropped (client gone or stuck).
const REPLY_WAIT: Duration = Duration::from_secs(2);

/// A read asked by one client, answered to that client only.
pub enum Job {
    Search { query: String, before: Option<Cursor> },
    Older { key: String, before: Cursor, limit: usize },
    /// Into `directory`, chosen by the daemon (never a path from the IPC), headed by the `device` name.
    Export { key: Option<String>, directory: PathBuf, device: Option<String> },
}

/// Queue of the read task.
#[derive(Clone)]
pub struct Reads(mpsc::Sender<(Job, mpsc::Sender<Out>)>);

impl Reads {
    /// Starts the read task on `reader` (inside a Tokio runtime).
    #[must_use]
    pub fn spawn(reader: Reader) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE);
        tokio::spawn(serve(reader, rx));
        Self(tx)
    }

    /// Queues `job`, answered on `reply`; never waits.
    ///
    /// # Errors
    /// Queue full or read task stopped.
    pub fn submit(&self, job: Job, reply: mpsc::Sender<Out>) -> Result<(), Refused> {
        self.0.try_send((job, reply)).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => Refused::Busy,
            mpsc::error::TrySendError::Closed(_) => Refused::Stopped,
        })
    }
}

async fn serve(mut reader: Reader, mut rx: mpsc::Receiver<(Job, mpsc::Sender<Out>)>) {
    while let Some((job, reply)) = rx.recv().await {
        // The connection goes to the blocking thread and comes back with the answer.
        let Ok((back, out)) = tokio::task::spawn_blocking(move || {
            let out = run(&reader, job);
            (reader, out)
        })
        .await
        else {
            tracing::error!("history read task stopped");
            return;
        };
        reader = back;
        if reply.send_timeout(out, REPLY_WAIT).await.is_err() {
            tracing::warn!("history read: reply dropped (client gone or not reading)");
        }
    }
}

fn run(reader: &Reader, job: Job) -> Out {
    match job {
        Job::Search { query, before } => match reader.search(&query, before.as_ref()) {
            Ok((items, next)) => Out::Hits { query, items, next },
            Err(error) => failed("search", &error),
        },
        Job::Older { key, before, limit } => match reader.older(&key, &before, limit) {
            Ok((items, next)) => Out::Older { key, items, next },
            Err(error) => failed("older", &error),
        },
        Job::Export { key, directory, device } => match reader.export_to(&directory, key.as_deref(), device.as_deref()) {
            Ok(path) => {
                tracing::info!("history exported");
                Out::Exported { path: path.display().to_string() }
            }
            Err(error) => {
                tracing::warn!("history (export): {error}");
                Out::ExportFailed { message: translate!("cannot export the history").to_owned() }
            }
        },
    }
}

fn failed(what: &str, error: &rusqlite::Error) -> Out {
    tracing::warn!("history ({what}): {error}");
    Out::Error { message: translate!("cannot read the history").to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::address::BluetoothAddress;
    use crate::model::sms::Sms;
    use crate::service::history::History;

    fn history() -> History {
        let history = History::memory(&"00:11:22:33:44:55".parse::<BluetoothAddress>().unwrap()).unwrap();
        history.add_sms(&sms("20261015T100000", "été"), false).unwrap();
        history
    }

    fn sms(timestamp: &str, text: &str) -> Sms {
        Sms { handle: timestamp.into(), address: "+33600000001".into(), timestamp: timestamp.into(), text: text.into(), ..Default::default() }
    }

    fn search(query: &str) -> Job {
        Job::Search { query: query.into(), before: None }
    }

    #[tokio::test]
    async fn answers_the_requester_while_the_writer_goes_on() {
        let history = history();
        let reads = Reads::spawn(history.reader().unwrap());
        let (tx, mut rx) = mpsc::channel(1);
        reads.submit(search("ete"), tx).unwrap();
        // Queued without waiting: the writer is free at once.
        assert!(history.add_sms(&sms("20261015T110000", "encore l'été"), false).unwrap());
        let Some(Out::Hits { query, items, .. }) = rx.recv().await else { panic!("no hits") };
        assert_eq!(query, "ete");
        assert!(!items.is_empty());
    }

    #[tokio::test]
    async fn full_queue_is_refused() {
        let history = history();
        let reads = Reads::spawn(history.reader().unwrap());
        let (tx, _rx) = mpsc::channel(8);
        // Single-threaded runtime: the task has not run yet, nothing is dequeued.
        for _ in 0..QUEUE {
            reads.submit(search("a"), tx.clone()).unwrap();
        }
        assert_eq!(reads.submit(search("a"), tx).unwrap_err(), Refused::Busy);
    }

    #[tokio::test]
    async fn read_errors_become_a_message() {
        let history = history();
        let reads = Reads::spawn(history.reader().unwrap());
        let (tx, mut rx) = mpsc::channel(1);
        reads.submit(Job::Export { key: None, directory: "/nonexistent/bluez-message".into(), device: None }, tx).unwrap();
        assert!(matches!(rx.recv().await, Some(Out::ExportFailed { .. })));
    }
}
