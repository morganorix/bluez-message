//! Requests of the background thread: page or oEmbed, then thumbnail, every body bounded.

use std::io::{Cursor, Read};
use std::time::Duration;

use eframe::egui;
use image::{ImageReader, Limits};
use ureq::unversioned::transport::DefaultConnector;
use ureq::{Agent, ResponseExt};

use super::html::{DESCRIPTION_MAXIMUM, Meta, TITLE_MAXIMUM, absolute, parse, tidy};
use super::safe_resolver::SafeResolver;
use super::{THUMB, domain, https};

/// Whole request, redirects included.
const TIMEOUT: Duration = Duration::from_secs(5);
const REDIRECTS: u32 = 3;

/// Read of the page, stopped earlier at `</head>`.
pub(super) const HTML_MAXIMUM: u64 = 512 * 1024;
const IMAGE_MAXIMUM: u64 = 2 * 1024 * 1024;

/// oEmbed answer (a few hundred bytes in practice).
const OEMBED_MAXIMUM: u64 = 16 * 1024;

/// Decoded image: side and memory.
const IMAGE_SIDE: u32 = 4096;
const IMAGE_ALLOC: u64 = 64 * 1024 * 1024;

/// Generic: the site learns neither the application nor its version.
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64)";

/// Result of the thread; the texture is created on the GUI thread.
pub(super) struct Fetched {
    pub(super) meta: Meta,
    pub(super) domain: String,
    pub(super) image: Option<egui::ColorImage>,
}

#[derive(Debug, thiserror::Error)]
enum Fail {
    // Fixed texts: ureq errors may carry the URL, kept out of the logs.
    #[error("request failed")]
    Http(#[from] ureq::Error),
    #[error("read failed")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Image(#[from] image::ImageError),
    #[error("not an HTML page")]
    NotHtml,
    #[error("not an image")]
    NotImage,
    #[error("no title")]
    NoTitle,
    #[error("invalid oEmbed answer")]
    OEmbed(#[from] serde_json::Error),
}

pub(super) fn agent() -> Agent {
    let config = Agent::config_builder()
        .https_only(true)
        .max_redirects(REDIRECTS)
        .timeout_global(Some(TIMEOUT))
        // The default reads the `*_PROXY` variables: requests go straight to the site.
        .proxy(None)
        .user_agent(USER_AGENT)
        .build();
    Agent::with_parts(config, DefaultConnector::default(), SafeResolver::default())
}

pub(super) fn fetch(agent: &Agent, url: &str) -> Option<Fetched> {
    let domain = domain(url)?;
    let got = match youtube(url) {
        Some(id) => video(agent, id),
        None => page(agent, url),
    };
    match got {
        Ok((meta, image)) => Some(Fetched { meta, domain, image }),
        Err(error) => {
            tracing::debug!(%domain, "link preview: {error}");
            None
        }
    }
}

/// Meta data of the page, then its image (a failing image leaves the preview without one).
fn page(agent: &Agent, url: &str) -> Result<(Meta, Option<egui::ColorImage>), Fail> {
    let mut response = agent.get(url).call()?;
    let html = response.body().mime_type().is_some_and(|mime| mime == "text/html" || mime == "application/xhtml+xml");
    if !html {
        return Err(Fail::NotHtml);
    }
    let base = response.get_uri().clone();
    let head = read_head(response.body_mut().as_reader().take(HTML_MAXIMUM))?;
    let meta = parse(&head);
    if meta.title.is_empty() {
        return Err(Fail::NoTitle);
    }
    let image = meta.image.as_deref().and_then(|link| absolute(&base, link)).and_then(|address| thumbnail(agent, &address));
    Ok((meta, image))
}

/// Id of a `YouTube` video link (`youtu.be/ID`, `watch?v=ID`, `shorts/ID`, `live/ID`, `embed/ID`).
fn youtube(url: &str) -> Option<&str> {
    let rest = url.get(8..).filter(|_| https(url))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let path = path.split('#').next().unwrap_or_default();
    let id = match host.as_str() {
        "youtu.be" => path.split('/').next(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" => match path.split_once('/') {
            Some(("shorts" | "live" | "embed", id)) => id.split('/').next(),
            None if path == "watch" => {
                query.split('#').next().unwrap_or_default().split('&').find_map(|kv| kv.strip_prefix("v="))
            }
            _ => None,
        },
        _ => None,
    }?;
    (id.len() == 11 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')).then_some(id)
}

/// `YouTube` answers its watch pages with an anti-bot page, or puts the title past [`HTML_MAXIMUM`]:
/// its oEmbed endpoint gives the title and the thumbnail in a few hundred bytes.
fn video(agent: &Agent, id: &str) -> Result<(Meta, Option<egui::ColorImage>), Fail> {
    // `id` is checked by `youtube`: nothing to encode in it.
    let url = format!("https://www.youtube.com/oembed?format=json&url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{id}");
    let body = agent.get(&url).call()?.body_mut().with_config().limit(OEMBED_MAXIMUM).read_to_string()?;
    let meta = oembed(&body)?;
    if meta.title.is_empty() {
        return Err(Fail::NoTitle);
    }
    let image = meta.image.as_deref().filter(|address| https(address)).and_then(|address| thumbnail(agent, address));
    Ok((meta, image))
}

/// Title, channel (as description) and thumbnail of an oEmbed answer.
fn oembed(body: &str) -> Result<Meta, Fail> {
    #[derive(serde::Deserialize)]
    struct OEmbed {
        #[serde(default)]
        title: String,
        #[serde(default)]
        author_name: String,
        thumbnail_url: Option<String>,
    }
    let embed: OEmbed = serde_json::from_str(body)?;
    Ok(Meta {
        title: tidy(&embed.title, TITLE_MAXIMUM),
        description: tidy(&embed.author_name, DESCRIPTION_MAXIMUM),
        image: embed.thumbnail_url.map(|address| address.trim().to_owned()),
    })
}

/// Image of a preview; a failing one leaves the preview without it.
fn thumbnail(agent: &Agent, url: &str) -> Option<egui::ColorImage> {
    picture(agent, url).map_err(|error| tracing::debug!("link preview image: {error}")).ok()
}

fn picture(agent: &Agent, url: &str) -> Result<egui::ColorImage, Fail> {
    let mut response = agent.get(url).call()?;
    if !response.body().mime_type().is_some_and(|mime| mime.starts_with("image/")) {
        return Err(Fail::NotImage);
    }
    thumb(&response.body_mut().with_config().limit(IMAGE_MAXIMUM).read_to_vec()?)
}

/// Start of the page up to `</head>` (included) or the end of `reader`.
fn read_head(mut reader: impl Read) -> std::io::Result<String> {
    let (mut buffer, mut chunk) = (Vec::new(), [0u8; 8192]);
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        // Tag possibly split between two reads.
        let from = buffer.len().saturating_sub(6);
        // `Read` never reports more than `chunk.len()` bytes; otherwise the page is not trusted.
        let Some(read) = chunk.get(..count) else { return Err(std::io::Error::other("read longer than its buffer")) };
        buffer.extend_from_slice(read);
        if let Some(i) = buffer.get(from..).and_then(|tail| tail.windows(7).position(|window| window.eq_ignore_ascii_case(b"</head>"))) {
            buffer.truncate(from + i + 7);
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

/// Decodes a bounded image and reduces it to [`THUMB`] pixels at most.
fn thumb(bytes: &[u8]) -> Result<egui::ColorImage, Fail> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(IMAGE_SIDE);
    limits.max_image_height = Some(IMAGE_SIDE);
    limits.max_alloc = Some(IMAGE_ALLOC);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(THUMB, THUMB).to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw()))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use crate::view::widget::preview::THUMB;
    use crate::view::widget::preview::html::Meta;

    use super::*;

    #[test]
    fn youtube_links_use_oembed() {
        let id = Some("abcdEFGH_-1");
        for url in [
            "https://youtu.be/abcdEFGH_-1?si=abc",
            "https://www.youtube.com/watch?feature=share&v=abcdEFGH_-1#t=3",
            "https://M.YouTube.com/watch?v=abcdEFGH_-1",
            "https://youtube.com/shorts/abcdEFGH_-1",
            "https://www.youtube.com/live/abcdEFGH_-1?x=1",
        ] {
            assert_eq!(youtube(url), id, "{url}");
        }
        for url in [
            "http://youtu.be/abcdEFGH_-1",
            "https://youtu.be/short",
            "https://youtu.be/abcdEFGH_-1%2F",
            "https://www.youtube.com/watch?v=abcdEFGH_&x",
            "https://www.youtube.com/@channel",
            "https://youtube.com.example.org/watch?v=abcdEFGH_-1",
            "https://example.org/watch?v=abcdEFGH_-1",
        ] {
            assert_eq!(youtube(url), None, "{url}");
        }
    }

    #[test]
    fn reads_oembed() {
        let body = r#"{"title":"A &amp; B\u202e  video","author_name":"Chan","type":"video",
            "thumbnail_url":"https://i.ytimg.com/vi/abcdEFGH_-1/hqdefault.jpg","html":"<iframe>"}"#;
        assert_eq!(
            oembed(body).unwrap(),
            Meta {
                title: "A & B video".into(),
                description: "Chan".into(),
                image: Some("https://i.ytimg.com/vi/abcdEFGH_-1/hqdefault.jpg".into())
            }
        );
        assert_eq!(oembed("{}").unwrap(), Meta::default());
        assert!(oembed("<html>").is_err());
    }

    #[test]
    fn head_reading_stops_at_end_of_head() {
        let page = format!("<head><title>x</title></HEAD>{}", "<p>body</p>".repeat(100_000));
        assert_eq!(read_head(page.as_bytes()).unwrap(), "<head><title>x</title></HEAD>");
        // Split across two 8 KiB reads.
        let split = format!("{}</head>tail", " ".repeat(8190));
        assert!(read_head(split.as_bytes()).unwrap().ends_with("</head>"));
        let big = "a".repeat(2 * HTML_MAXIMUM as usize);
        assert_eq!(read_head(big.as_bytes().take(HTML_MAXIMUM)).unwrap().len(), HTML_MAXIMUM as usize);
    }

    #[test]
    fn images_bounded() {
        let encode = |width: u32, height: u32| {
            let mut out = Cursor::new(Vec::new());
            image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let thumbnail = thumb(&encode(400, 200)).unwrap();
        assert_eq!(thumbnail.size, [THUMB as usize, THUMB as usize / 2]);
        assert!(thumb(&encode(IMAGE_SIDE + 1, 1)).is_err());
        assert!(thumb(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
        assert!(thumb(&[0x89, b'P', b'N', b'G', 0, 1, 2]).is_err());
    }
}
