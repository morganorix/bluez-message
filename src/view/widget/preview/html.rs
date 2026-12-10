//! Reading of the page head: Open Graph, then title and description tags, bounded and unescaped.

use ureq::http::Uri;

use crate::model::phone;

use super::https;

pub(super) const TITLE_MAXIMUM: usize = 200;
pub(super) const DESCRIPTION_MAXIMUM: usize = 300;

/// What a page says about itself.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Meta {
    pub(super) title: String,
    pub(super) description: String,
    pub(super) image: Option<String>,
}

/// `og:*` tags, falling back on `<title>` and `<meta name="description">`.
pub(super) fn parse(head: &str) -> Meta {
    let Ok(dom) = tl::parse(head, tl::ParserOptions::default()) else { return Meta::default() };
    let parser = dom.parser();
    let (mut og, mut plain) = (Meta::default(), Meta::default());
    // Tag names in any case (`query_selector` only matches lower case).
    let tags = || dom.nodes().iter().filter_map(tl::Node::as_tag);
    let named = |tag: &tl::HTMLTag, name: &str| tag.name().as_bytes().eq_ignore_ascii_case(name.as_bytes());
    for tag in tags().filter(|tag| named(tag, "meta")) {
        let attribute = |key: &str| tag.attributes().get(key).flatten().map(|fallback| fallback.as_utf8_str().into_owned());
        let Some(content) = attribute("content") else { continue };
        match attribute("property").or_else(|| attribute("name")).map(|key| key.to_ascii_lowercase()).as_deref() {
            Some("og:title") => og.title = content,
            Some("og:description") => og.description = content,
            Some("og:image") => og.image = Some(content),
            Some("description") => plain.description = content,
            _ => {}
        }
    }
    if let Some(tag) = tags().find(|tag| named(tag, "title")) {
        plain.title = text(tag, parser);
    }
    let pick = |preferred: String, fallback: String| if preferred.trim().is_empty() { fallback } else { preferred };
    Meta {
        title: tidy(&pick(og.title, plain.title), TITLE_MAXIMUM),
        description: tidy(&pick(og.description, plain.description), DESCRIPTION_MAXIMUM),
        image: og.image.map(|address| unescape(address.trim())),
    }
}

/// Text inside `tag`, walked with an explicit stack: `tl`'s recursive `inner_text` could overflow
/// the thread stack on a deeply nested page.
fn text(tag: &tl::HTMLTag, parser: &tl::Parser) -> String {
    let mut out = String::new();
    // Children pushed in reverse order so that they pop in document order.
    let push = |stack: &mut Vec<tl::NodeHandle>, parent: &tl::HTMLTag| {
        let start = stack.len();
        stack.extend(parent.children().top().iter().copied());
        if let Some(pushed) = stack.get_mut(start..) {
            pushed.reverse();
        }
    };
    let mut stack = vec![];
    push(&mut stack, tag);
    while let Some(node) = stack.pop().and_then(|handle| handle.get(parser)) {
        match node {
            tl::Node::Raw(raw) => out.push_str(&raw.as_utf8_str()),
            tl::Node::Tag(child) => push(&mut stack, child),
            tl::Node::Comment(_) => {}
        }
        if out.len() > 4 * TITLE_MAXIMUM {
            break;
        }
    }
    out
}

/// Entities decoded, invisible characters removed, spaces collapsed, at most `max` characters.
pub(super) fn tidy(text: &str, maximum: usize) -> String {
    let text = phone::clean(&unescape(text), false);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= maximum {
        return text;
    }
    let mut cut: String = text.chars().take(maximum - 1).collect();
    cut.push('…');
    cut
}

/// Common HTML entities; any other one stays as is.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        // Entity name: fewer than 10 bytes before the `;`.
        let decoded = after.split_once(';').filter(|(name, _)| name.len() < 10).and_then(|(name, tail)| {
            let character = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .map(|digits| u32::from_str_radix(digits, 16))
                    .or_else(|| name.strip_prefix('#').map(str::parse))
                    .and_then(Result::ok)
                    .and_then(char::from_u32),
            };
            character.map(|character| (character, tail))
        });
        if let Some((character, tail)) = decoded {
            out.push(character);
            rest = tail;
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `og:image` made absolute against the page (after redirects); https only.
pub(super) fn absolute(base: &Uri, image: &str) -> Option<String> {
    if https(image) {
        return Some(image.to_owned());
    }
    if let Some(rest) = image.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    if image.starts_with('/') && base.scheme_str() == Some("https") {
        return Some(format!("https://{}{image}", base.authority()?));
    }
    None
}

#[cfg(test)]
mod tests {
    use ureq::http::Uri;

    use crate::view::widget::preview::fetch::HTML_MAXIMUM;

    use super::*;

    #[test]
    fn unescape_keeps_multibyte_text() {
        assert_eq!(unescape("é&amp;ü &#x1F600; &#233; &bogus; &"), "é&ü 😀 é &bogus; &");
        // Name of 10 bytes or more: not an entity.
        assert_eq!(unescape("&abcdefghij;é"), "&abcdefghij;é");
        assert_eq!(unescape("&é;"), "&é;");
    }

    #[test]
    fn reads_open_graph_then_falls_back() {
        let og = &format!(
            r#"<html><head><title>Plain</title>
            <meta property="og:title" content="Caf&eacute; &amp; th&#233; &#x2014; ok">
            <meta property="og:description" content="  A   {}page ">
            <meta property="og:image" content="/img/a.png?x=1&amp;y=2">
            </head><body>ignored</body></html>"#,
            '\u{202E}'
        );
        assert_eq!(
            parse(og),
            Meta { title: "Caf&eacute; & thé — ok".into(), description: "A page".into(), image: Some("/img/a.png?x=1&y=2".into()) }
        );
        let plain = r#"<head><TITLE> Only
            title </TITLE><meta name="Description" content="Desc"></head>"#;
        assert_eq!(parse(plain), Meta { title: "Only title".into(), description: "Desc".into(), image: None });
        assert_eq!(parse("not html at all"), Meta::default());
    }

    #[test]
    fn bounds_the_texts() {
        let long = "é".repeat(TITLE_MAXIMUM + 50);
        let title = tidy(&long, TITLE_MAXIMUM);
        assert_eq!(title.chars().count(), TITLE_MAXIMUM);
        assert!(title.ends_with('…'));
        assert_eq!(tidy("short", TITLE_MAXIMUM), "short");
        assert_eq!(unescape("a & b &unknown; &#0; &#xZZ; &amp"), "a & b &unknown; \0 &#xZZ; &amp");
    }

    #[test]
    fn nested_title_without_recursion() {
        assert_eq!(parse("<head><title>a<b>b<!-- c --></b>c</title></head>").title, "abc");
        // Deeper than a recursive walk survives on a 2 MiB thread stack, within HTML_MAX.
        let length = 70_000;
        let deep = format!("<head><title>x{}y{}</title></head>", "<b>".repeat(length), "</b>".repeat(length));
        assert!(deep.len() < HTML_MAXIMUM as usize);
        assert_eq!(parse(&deep).title, "xy");
    }

    #[test]
    fn only_https_images() {
        let base: Uri = "https://example.com/a/b".parse().unwrap();
        assert_eq!(absolute(&base, "https://cdn.example.com/i.png").as_deref(), Some("https://cdn.example.com/i.png"));
        assert_eq!(absolute(&base, "//cdn.example.com/i.png").as_deref(), Some("https://cdn.example.com/i.png"));
        assert_eq!(absolute(&base, "/i.png").as_deref(), Some("https://example.com/i.png"));
        for bad in ["http://example.com/i.png", "i.png", "data:image/png;base64,AAAA", "javascript:x"] {
            assert_eq!(absolute(&base, bad), None, "{bad}");
        }
    }
}
