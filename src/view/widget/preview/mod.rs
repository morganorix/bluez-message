//! Link previews (title, description, thumbnail) fetched by the GUI only, when `link_previews` is on:
//! a single background thread, https only, bounded body and image, public addresses only (no request
//! to the local network, even after a redirect). Neither the URL nor the address is logged, at most
//! the domain in debug.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use eframe::egui;
use ureq::http::Uri;

use fetch::{Fetched, agent, fetch};

mod fetch;
mod html;
mod safe_resolver;

/// Pending requests; beyond that, a link is asked again after `RETRY`.
const QUEUE: usize = 32;
const RETRY: Duration = Duration::from_secs(2);

/// Previews kept (failures included), least recently shown dropped first; pending ones are kept.
const CACHE: usize = 64;

/// Thumbnail side, in pixels.
pub const THUMB: u32 = 96;

/// Preview shown under a bubble.
pub struct Card {
    pub title: String,
    pub description: String,
    pub domain: String,
    pub image: Option<egui::TextureHandle>,
}

enum Entry {
    Pending,
    /// Queue full: asked again from that instant.
    Deferred(Instant),
    Ready(Option<Card>),
}

/// Requests to the fetching thread (URLs) and its results (URL, card data or failure).
type Worker = (SyncSender<String>, Receiver<(String, Option<Fetched>)>);

/// Previews of the links seen, with their fetching thread (started on first need).
#[derive(Default)]
pub struct Previews {
    worker: Option<Worker>,
    cache: HashMap<String, Entry>,
    order: VecDeque<String>,
}

impl Previews {
    /// Preview of `url` if ready; otherwise asks for it (once) and returns `None`, also on failure.
    /// To be called only for visible bubbles: every call may start a request.
    pub fn get(&mut self, ctx: &egui::Context, url: &str) -> Option<&Card> {
        self.receive(ctx);
        match self.cache.get(url) {
            None => self.ask(ctx, url),
            Some(Entry::Deferred(at)) if Instant::now() >= *at => self.ask(ctx, url),
            Some(Entry::Deferred(at)) => ctx.request_repaint_after(at.saturating_duration_since(Instant::now())),
            Some(_) => self.touch(url),
        }
        match self.cache.get(url) {
            Some(Entry::Ready(card)) => card.as_ref(),
            _ => None,
        }
    }

    /// Preview of `url` if already ready, without asking for it: bubbles out of view keep their height.
    #[must_use]
    pub fn ready(&self, url: &str) -> Option<&Card> {
        match self.cache.get(url) {
            Some(Entry::Ready(card)) => card.as_ref(),
            _ => None,
        }
    }

    /// Marks `url` as the most recently shown.
    fn touch(&mut self, url: &str) {
        if let Some(i) = self.order.iter().position(|queued| queued == url)
            && let Some(queued) = self.order.remove(i)
        {
            self.order.push_back(queued);
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let Some((_, rx)) = &self.worker else { return };
        let done: Vec<_> = rx.try_iter().collect();
        for (url, found) in done {
            let card = found.map(|found| Card {
                title: found.meta.title,
                description: found.meta.description,
                domain: found.domain,
                image: found.image.map(|image| ctx.load_texture("link-preview", image, egui::TextureOptions::LINEAR)),
            });
            self.insert(url, Entry::Ready(card));
        }
    }

    fn ask(&mut self, ctx: &egui::Context, url: &str) {
        if !https(url) {
            self.insert(url.to_owned(), Entry::Ready(None));
            return;
        }
        if self.worker.is_none() {
            self.worker = spawn(ctx.clone());
        }
        let Some((tx, _)) = &self.worker else {
            self.insert(url.to_owned(), Entry::Ready(None));
            return;
        };
        match tx.try_send(url.to_owned()) {
            Ok(()) => self.insert(url.to_owned(), Entry::Pending),
            Err(TrySendError::Full(_)) => {
                self.insert(url.to_owned(), Entry::Deferred(Instant::now() + RETRY));
                ctx.request_repaint_after(RETRY);
            }
            Err(TrySendError::Disconnected(_)) => self.insert(url.to_owned(), Entry::Ready(None)),
        }
    }

    fn insert(&mut self, url: String, entry: Entry) {
        if let Some(cached) = self.cache.get_mut(&url) {
            *cached = entry;
            return;
        }
        if self.order.len() >= CACHE {
            // At most `QUEUE` + 1 entries are pending: an evictable one always exists.
            let cache = &self.cache;
            let i = self.order.iter().position(|queued| !matches!(cache.get(queued), Some(Entry::Pending))).unwrap_or(0);
            if let Some(old) = self.order.remove(i) {
                self.cache.remove(&old);
            }
        }
        self.order.push_back(url.clone());
        self.cache.insert(url, entry);
    }
}

fn spawn(ctx: egui::Context) -> Option<Worker> {
    let (tx, jobs) = mpsc::sync_channel::<String>(QUEUE);
    let (done, rx) = mpsc::channel();
    let started = std::thread::Builder::new().name("link-previews".into()).spawn(move || {
        let agent = agent();
        for url in jobs {
            if done.send((url.clone(), fetch(&agent, &url))).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    match started {
        Ok(_) => Some((tx, rx)),
        Err(error) => {
            tracing::warn!("link previews: thread not started: {error}");
            None
        }
    }
}

fn https(url: &str) -> bool {
    url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// Host of `url` without `www.`, for display and logs.
fn domain(url: &str) -> Option<String> {
    let host = url.parse::<Uri>().ok()?.host()?.to_ascii_lowercase();
    Some(host.strip_prefix("www.").map(str::to_owned).unwrap_or(host))
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use super::*;

    #[test]
    fn non_https_never_fetched() {
        let ctx = egui::Context::default();
        let mut previews = Previews::default();
        for url in ["http://example.com/", "ftp://example.com/"] {
            assert!(previews.get(&ctx, url).is_none());
        }
        assert!(previews.worker.is_none());
        assert_eq!(domain("https://www.Example.com/a").as_deref(), Some("example.com"));
    }

    #[test]
    fn cache_is_bounded() {
        let mut previews = Previews::default();
        for i in 0..CACHE + 10 {
            previews.insert(format!("https://{i}.example/"), Entry::Ready(None));
        }
        assert_eq!((previews.cache.len(), previews.order.len()), (CACHE, CACHE));
        assert!(!previews.cache.contains_key("https://0.example/"));
        previews.insert(format!("https://{}.example/", CACHE + 9), Entry::Pending);
        assert_eq!(previews.order.len(), CACHE);
    }

    #[test]
    fn eviction_keeps_pending_and_recently_shown() {
        let mut previews = Previews::default();
        previews.insert("https://pending.example/".into(), Entry::Pending);
        previews.insert("https://shown.example/".into(), Entry::Ready(None));
        for i in 0..CACHE - 2 {
            previews.insert(format!("https://{i}.example/"), Entry::Ready(None));
        }
        previews.touch("https://shown.example/");
        previews.insert("https://new.example/".into(), Entry::Ready(None));
        previews.insert("https://newer.example/".into(), Entry::Ready(None));
        assert!(previews.cache.contains_key("https://pending.example/"));
        assert!(previews.cache.contains_key("https://shown.example/"));
        assert!(!previews.cache.contains_key("https://0.example/"));
        assert!(!previews.cache.contains_key("https://1.example/"));
        assert_eq!(previews.order.len(), CACHE);
    }
}
