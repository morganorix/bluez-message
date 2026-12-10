//! Names of the project: no abbreviation in the identifiers of `src/` and `tests/`.
//!
//! Every identifier is cut into words (`fx_tx` → `fx`, `tx`; `BtAddr` → `bt`, `addr`); a word of
//! `ABBREVIATIONS` fails the test, unless the whole identifier belongs to `std` or a dependency (`EXTERNAL`).
//! Comments and literals are not read. Single-letter names are checked by clippy (`min_ident_chars`).
//! Kept on purpose: `ui`, `ctx`, `tx`, `rx`, `id`, `url`, `uri`, and the Bluetooth profile names.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const ABBREVIATIONS: &[&str] = &[
    "act", "acts", "addr", "ag", "arg", "args", "attr", "bat", "bg", "bt", "buf", "cfg", "cmd", "cmds", "cnt", "col", "conf", "conn", "conv", "convs", "ct", "ctl",
    "cur", "db", "desc", "dev", "devs", "dir", "dirs", "ev", "evs", "fg", "fmt", "fx", "hf", "hist", "idx", "iface", "img", "imgs", "ind", "init", "lang", "len",
    "max", "mic", "min", "ms", "msg", "msgs", "nb", "num", "obj", "pal", "params", "pos", "pref", "prefs", "prev", "prop", "props", "ptr", "req", "res", "resp",
    "rev", "secs", "sel", "seq", "sig", "slc", "src", "st", "str", "sub", "tmp", "ts", "val", "vals",
];

/// Names owned by `std`, a dependency or the project's public contract (binary name): allowed anywhere.
const EXTERNAL: &[&str] = &[
    "AddrInUse", "AsyncBufReadExt", "BufRead", "BufReader", "BufWriter", "DirBuilder", "DirBuilderExt", "FromStr", "IpAddr", "Ipv4Addr", "Params", "PathBuf", "Pos2",
    "TempDir", "as_str", "bluez-msg-call", "fmt", "from_str", "include_str", "params", "pos2", "str", "tm_min", "write_str",
];

/// Names of `std` or a dependency allowed only as a member (`value.len()`, `Align::Max`, `#[arg(…)]`, `dirs::…`):
/// the same word naming a variable of the project fails.
const EXTERNAL_MEMBERS: &[&str] = &[
    "MAX", "MIN", "Max", "Min", "arg", "args", "args_os", "as_os_str", "as_secs", "as_secs_f32", "as_utf8_str", "bg_fill", "bg_stroke", "cfg", "checked_sub", "create_dir", "create_dir_all",
    "current_dir", "dirs", "download_dir", "error_fg_color", "extreme_bg_color", "faint_bg_color", "fixed_pos", "from_min_max", "from_min_size", "from_secs",
    "from_static_str_unchecked", "from_str_radix", "galley_pos", "get_or_init", "home_dir", "is_dir", "len", "len_utf8", "max", "max_alloc", "max_height",
    "max_image_height", "max_image_width", "max_rect", "max_redirects", "max_rows", "max_width", "min", "min_by", "min_by_key", "min_ident_chars", "min_size", "msg_type", "num",
    "pos_from_cursor", "push_str", "read_dir", "receive_name_owner_changed_with_args", "remove_dir_all", "rev", "saturating_sub", "scheme_str", "send_viewport_cmd",
    "set_max_width", "temp_dir", "to_str", "try_init", "warn_fg_color", "weak_bg_fill", "with_max_level", "with_min_inner_size",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

fn is_identifier(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

/// Identifiers of a Rust source (comments, string and character literals are skipped), each with
/// whether it is used as a member: after `.`, `::` or `#[`, or before `::`.
fn identifiers(text: &str) -> Vec<(String, bool)> {
    let characters: Vec<char> = text.chars().collect();
    let at = |index: usize| characters.get(index).copied().unwrap_or('\0');
    let mut found = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        let character = at(index);
        if character == '/' && at(index + 1) == '/' {
            while index < characters.len() && at(index) != '\n' {
                index += 1;
            }
        } else if character == '/' && at(index + 1) == '*' {
            index += 2;
            while index < characters.len() && !(at(index) == '*' && at(index + 1) == '/') {
                index += 1;
            }
            index += 2;
        } else if character == '"' {
            index += 1;
            while index < characters.len() && at(index) != '"' {
                index += if at(index) == '\\' { 2 } else { 1 };
            }
            index += 1;
        } else if character == '\'' {
            // A character literal (`'a'`, `'\n'`), otherwise a lifetime: its name is read next.
            if at(index + 1) == '\\' {
                index += 3;
                while index < characters.len() && at(index) != '\'' {
                    index += 1;
                }
                index += 1;
            } else if at(index + 2) == '\'' {
                index += 3;
            } else {
                index += 1;
            }
        } else if is_identifier(character) {
            let start = index;
            while is_identifier(at(index)) {
                index += 1;
            }
            let word: String = characters.get(start..index).unwrap_or_default().iter().collect();
            let hashes = characters.iter().skip(index).take_while(|&&next| next == '#').count();
            if (word == "r" || word == "br") && at(index + hashes) == '"' {
                // Raw string: ends at a quote followed by as many `#`.
                index += hashes + 1;
                while index < characters.len() && !(at(index) == '"' && (1..=hashes).all(|offset| at(index + offset) == '#')) {
                    index += 1;
                }
                index += hashes + 1;
            } else if !character.is_numeric() {
                let before: String = characters.get(start.saturating_sub(2)..start).unwrap_or_default().iter().collect();
                // `..` is a range, not a member access.
                let dotted = before.ends_with('.') && before != "..";
                let member = dotted || before == "::" || before == "#["
                    || (at(index) == ':' && at(index + 1) == ':')
                    || (at(index) == '!' && at(index + 1) != '=');
                found.push((word, member));
            }
        } else {
            index += 1;
        }
    }
    found
}

/// Words of an identifier, in lower case: cut at `_`, at a capital and around digits.
fn words(identifier: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut previous = '_';
    let mut rest = identifier.chars().peekable();
    while let Some(character) = rest.next() {
        if character.is_alphabetic() {
            let lower_next = rest.peek().is_some_and(|next| next.is_lowercase());
            let starts = !previous.is_alphabetic() || (character.is_uppercase() && (previous.is_lowercase() || lower_next));
            if starts {
                found.push(String::new());
            }
            if let Some(word) = found.last_mut() {
                word.extend(character.to_lowercase());
            }
        }
        previous = character;
    }
    found
}

#[test]
fn no_abbreviated_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    let mut faults: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in files.iter().filter(|file| !file.ends_with("tests/naming.rs")) {
        let shown = file.strip_prefix(root).unwrap_or(file).display().to_string();
        // The first part of the path is the folder `src` or `tests` that Cargo imposes.
        let relative = shown.trim_end_matches(".rs").split('/').skip(1).map(str::to_owned);
        for (identifier, member) in identifiers(&fs::read_to_string(file).unwrap()).into_iter().chain(relative.map(|part| (part, false))) {
            let external = EXTERNAL.contains(&identifier.as_str()) || (member && EXTERNAL_MEMBERS.contains(&identifier.as_str()));
            if !external && words(&identifier).iter().any(|word| ABBREVIATIONS.contains(&word.as_str())) {
                faults.entry(identifier).or_default().insert(shown.clone());
            }
        }
    }
    let report: Vec<String> = faults.iter().map(|(identifier, locations)| format!("{identifier}: {}", locations.iter().cloned().collect::<Vec<_>>().join(" "))).collect();
    assert!(report.is_empty(), "{} abbreviated names:\n{}", report.len(), report.join("\n"));
}

#[test]
fn reader_skips_comments_and_literals() {
    let text = "// addr\n/* cmd */ let a = \"msg \\\" ts\"; let b = r#\"conv \" db\"#; let c = ['d', '\\'', b'e']; fn keep<'life>() {}";
    let names: Vec<String> = identifiers(text).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["let", "a", "let", "b", "let", "c", "b", "fn", "keep", "life"]);
    let members: Vec<String> = identifiers("x.len(); u8::max(..len); #[arg] dirs::y()").into_iter().filter(|&(_, member)| member).map(|(name, _)| name).collect();
    assert_eq!(members, ["len", "u8", "max", "arg", "dirs", "y"]);
    assert_eq!(words("BtAddr"), ["bt", "addr"]);
    assert_eq!(words("MAX_LINE"), ["max", "line"]);
    assert_eq!(words("IpAddr4_x"), ["ip", "addr", "x"]);
    assert_eq!(words("UUIDValue"), ["uuid", "value"]);
}
