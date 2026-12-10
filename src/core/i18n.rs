//! Interface translation. Source texts are in English in the code (`translate!("…")`); the language
//! comes from the system locale (`LC_ALL` > `LC_MESSAGES` > `LANG`, or `BLUEZ_MESSAGE_LANG` to force it).
//! `<lang>.json` files (`{ "English source": "Translation" }`): the embedded ones (`locales/`), then those
//! of the user in `$XDG_CONFIG_HOME/bluez-message/locales/` which complete or replace them.
//! Without a file for the language: English. See `locales/README.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

/// Translations shipped with the binaries.
const EMBEDDED: &[(&str, &str)] = &[("fr", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/locales/fr.json")))];

/// Template: all keys (empty values), kept up to date by the tests.
pub const TEMPLATE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/locales/template.json"));

type Table = HashMap<String, String>;

/// Table in effect. Hot-replaceable ([`set_language`]): the old one stays in memory (a few KB per
/// language change) so that the `&'static str` already rendered stay valid.
static TABLE: RwLock<Option<&'static Table>> = RwLock::new(None);

/// Language code usable as a file name: letters, digits, `_`, `-` (no traversal).
#[must_use]
pub fn valid_language(code: &str) -> bool {
    !code.is_empty() && code.len() <= 16 && code.chars().all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
}

/// Translation of `text` in the chosen language, or `text` itself.
pub fn tr(text: &'static str) -> &'static str {
    table().get(text).map_or(text, String::as_str)
}

fn table() -> &'static Table {
    if let Some(table) = *TABLE.read().unwrap_or_else(PoisonError::into_inner) {
        return table;
    }
    // First call: language of the saved setting, otherwise the system's.
    TABLE.write().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| Box::leak(Box::new(load(stored_language()))))
}

/// Changes the language (`None`: the system's); `BLUEZ_MESSAGE_LANG` keeps priority.
/// Each language is loaded (and left in memory) only once.
pub fn set_language(language: Option<&str>) {
    static LOADED: std::sync::Mutex<BTreeMap<Option<String>, &'static Table>> = std::sync::Mutex::new(BTreeMap::new());
    let key = language.filter(|locale| valid_language(locale)).map(str::to_owned);
    let table = *LOADED.lock().unwrap_or_else(PoisonError::into_inner).entry(key.clone()).or_insert_with(|| Box::leak(Box::new(load(key))));
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) = Some(table);
}

/// Language of the saved setting, read without going through `translate!` (called while the table is being initialised).
fn stored_language() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Only {
        #[serde(rename = "lang")]
        language: Option<String>,
    }
    let path = crate::core::paths::config_directory()?.join("bluez-message/settings.json");
    let only: Only = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    only.language.filter(|locale| valid_language(locale))
}

/// Available languages: English, embedded translations and the user's files.
pub fn available() -> Vec<String> {
    let mut out = BTreeSet::from(["en".to_owned()]);
    out.extend(EMBEDDED.iter().map(|(language, _)| (*language).to_owned()));
    if let Some(Ok(rd)) = user_directory().map(std::fs::read_dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "json")
                && let Some(stem) = path.file_stem().and_then(|text| text.to_str())
                && valid_language(stem)
            {
                out.insert(stem.to_owned());
            }
        }
    }
    out.into_iter().collect()
}

/// Name of a language in that language; otherwise its code.
#[must_use]
pub fn native_name(code: &str) -> &str {
    match code.split(['_', '-']).next().unwrap_or(code) {
        "en" => "English",
        "fr" => "Français",
        "de" => "Deutsch",
        "es" => "Español",
        "it" => "Italiano",
        "pt" => "Português",
        "nl" => "Nederlands",
        "pl" => "Polski",
        "ru" => "Русский",
        "uk" => "Українська",
        "ja" => "日本語",
        "zh" => "中文",
        "ar" => "العربية",
        _ => code,
    }
}

/// Replaces `{0}`, `{1}`… of `pattern` with `args`, in a single pass: an inserted value (SMS
/// body, name) containing `{1}` is never reinterpreted.
pub fn fill(pattern: &str, arguments: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        if let Some((argument, tail)) = marker(after).and_then(|(index, tail)| arguments.get(index).map(|argument| (argument, tail))) {
            out.push_str(&argument.to_string());
            rest = tail;
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// `n}` end of a `{n}` marker (ASCII digits only) at the start of `after`, the text following a
/// `{`: number and text after the marker.
fn marker(after: &str) -> Option<(usize, &str)> {
    let end = after.find(|character: char| !character.is_ascii_digit())?;
    let (digits, tail) = after.split_at_checked(end)?;
    let tail = tail.strip_prefix('}')?;
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok().map(|index| (index, tail))
}

/// `translate!("Text")` translates; `translate!("Sent to {0}", who)` translates then replaces the markers.
#[macro_export]
macro_rules! translate {
    ($s:literal) => {
        $crate::core::i18n::tr($s)
    };
    ($s:literal, $($a:expr),+ $(,)?) => {
        $crate::core::i18n::fill($crate::core::i18n::tr($s), &[$(&$a as &dyn ::std::fmt::Display),+])
    };
}

fn env(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|value| !value.is_empty())
}

/// System locale of a category (`LC_MESSAGES`, `LC_TELEPHONE`…): `LC_ALL` > `category` > `LANG`.
#[must_use]
pub fn system_locale(category: &str) -> Option<String> {
    ["LC_ALL", category, "LANG"].iter().find_map(|variable| env(variable))
}

/// Codes to try, from the most general to the most specific: `pt_BR.UTF-8@euro` → `["pt", "pt_BR"]`.
/// `BLUEZ_MESSAGE_LANG`, then `preference` (setting), then the system locale.
fn langs(preference: Option<String>) -> Vec<String> {
    let raw = env("BLUEZ_MESSAGE_LANG").or(preference).or_else(|| system_locale("LC_MESSAGES")).unwrap_or_default();
    let code = raw.split(['.', '@']).next().unwrap_or_default();
    // File name: letters, digits, `_` and `-` only (no path traversal).
    if code.is_empty() || code == "C" || code == "POSIX" || !code.chars().all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-') {
        return vec![];
    }
    let base = code.split(['_', '-']).next().unwrap_or(code).to_owned();
    if base == code { vec![base] } else { vec![base, code.to_owned()] }
}

fn user_directory() -> Option<PathBuf> {
    crate::core::paths::config_directory().map(|directory| directory.join("bluez-message/locales"))
}

fn load(preference: Option<String>) -> Table {
    let mut table = HashMap::new();
    for language in langs(preference) {
        if let Some((_, json)) = EMBEDDED.iter().find(|(locale, _)| *locale == language) {
            merge(&mut table, json, &format!("embedded {language}"));
        }
        if let Some(path) = user_directory().map(|directory| directory.join(format!("{language}.json"))) {
            match std::fs::read_to_string(&path) {
                Ok(json) => merge(&mut table, &json, &path.display().to_string()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => tracing::warn!(path = %path.display(), "translation file unreadable: {error}"),
            }
        }
    }
    table
}

/// Adds the valid translations from `json`: empty value ignored (fallback), `{n}` markers different from
/// the source rejected (the displayed text would lose or invent a value).
fn merge(table: &mut HashMap<String, String>, json: &str, origin: &str) {
    let map: BTreeMap<String, String> = match serde_json::from_str(json) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(origin, "translation file ignored (invalid JSON): {error}");
            return;
        }
    };
    for (source, translation) in map {
        if translation.is_empty() {
            continue;
        }
        if markers(&source) != markers(&translation) {
            tracing::warn!(origin, key = %source, "translation ignored: {{n}} markers differ from the source");
            continue;
        }
        table.insert(source, translation);
    }
}

/// Markers `{0}`, `{1}`… present in `text`.
#[must_use]
pub fn markers(text: &str) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('{') {
        if let Some((index, _)) = marker(after) {
            out.insert(index);
        }
        rest = after;
    }
    out
}

/// Template keys.
#[must_use]
pub fn template_keys() -> BTreeSet<String> {
    serde_json::from_str::<BTreeMap<String, String>>(TEMPLATE).map(|template| template.into_keys().collect()).unwrap_or_default()
}

/// Check of a translation file: missing keys, unknown keys, inconsistent markers.
///
/// # Errors
/// Translated message if the JSON is unreadable.
pub fn check(json: &str) -> Result<Vec<String>, String> {
    let map: BTreeMap<String, String> = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let keys = template_keys();
    let mut issues = vec![];
    for key in &keys {
        if map.get(key).is_none_or(String::is_empty) {
            issues.push(crate::translate!("missing: {0}", key));
        }
    }
    for (key, translation) in &map {
        if !keys.contains(key) {
            issues.push(crate::translate!("unknown key: {0}", key));
        } else if !translation.is_empty() && markers(key) != markers(translation) {
            issues.push(crate::translate!("{n} markers differ: {0}", key));
        }
    }
    Ok(issues)
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "tests: a wrong position fails the test")]
mod tests {
    use super::*;

    #[test]
    fn fill_keeps_multibyte_text_around_markers() {
        assert_eq!(fill("é{0}è {1}…", &[&"ü", &"😀"]), "éüè 😀…");
        // Unknown, unterminated or non-numeric markers stay as they are.
        assert_eq!(fill("{é} {9} {12 {", &[&"x"]), "{é} {9} {12 {");
        assert_eq!(markers("é{0}😀{1}{"), BTreeSet::from([0, 1]));
    }

    #[test]
    fn fill_replaces_markers() {
        assert_eq!(fill("{1}/{0} {2}", &[&"a", &2, &"c"]), "2/a c");
        assert_eq!(fill("none", &[&1]), "none");
        assert_eq!(fill("{0} {1}", &[&"{1}", &"x"]), "{1} x");
        assert_eq!(fill("{0 {+1} {9} {}", &[&"a", &"b"]), "{0 {+1} {9} {}");
    }

    #[test]
    fn markers_found() {
        assert_eq!(markers("x {0} {1} {name} {+3} {2"), BTreeSet::from([0, 1]));
        assert_eq!(markers("{{0}}"), BTreeSet::from([0]));
    }

    #[test]
    fn merge_rejects_bad_markers_and_empty() {
        let mut table = HashMap::new();
        merge(&mut table, r#"{"A {0}": "B", "C": "", "D {0}": "E {0}"}"#, "test");
        assert_eq!(table.len(), 1);
        assert_eq!(table["D {0}"], "E {0}");
        merge(&mut table, "not json", "test");
        assert_eq!(table.len(), 1);
    }

    /// `translate!("…")` literals of the source code.
    fn source_keys() -> BTreeSet<String> {
        fn walk(directory: &std::path::Path, out: &mut BTreeSet<String>) {
            for entry in std::fs::read_dir(directory).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|extension| extension == "rs") && !path.ends_with("i18n.rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let mut rest = source.as_str();
                    while let Some(i) = rest.find("translate!(\"") {
                        // `print!(`, `assert!(`… are not `translate!(`.
                        let ident = rest[..i].chars().next_back().is_some_and(|character| character.is_alphanumeric() || character == '_');
                        rest = &rest[i + "translate!(\"".len()..];
                        if ident {
                            continue;
                        }
                        let end = rest.find('"').unwrap();
                        let key = &rest[..end];
                        assert!(!key.ends_with('\\'), "no escape in a key: {}", path.display());
                        out.insert(key.to_owned());
                        rest = &rest[end..];
                    }
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut out);
        // Keys of this module (check of a file).
        out.extend(["missing: {0}", "unknown key: {0}", "{n} markers differ: {0}"].map(String::from));
        out
    }

    #[test]
    fn template_matches_sources() {
        let source = source_keys();
        let tpl = template_keys();
        let missing: Vec<_> = source.difference(&tpl).collect();
        let orphan: Vec<_> = tpl.difference(&source).collect();
        assert!(missing.is_empty() && orphan.is_empty(), "template.json : manquantes {missing:?}, orphelines {orphan:?}");
        let map: BTreeMap<String, String> = serde_json::from_str(TEMPLATE).unwrap();
        assert!(map.values().all(String::is_empty), "template.json : valeurs vides");
    }

    #[test]
    fn embedded_translations_are_complete() {
        for (language, json) in EMBEDDED {
            let issues = check(json).unwrap();
            assert!(issues.is_empty(), "{language}.json : {issues:?}");
        }
    }
}
