//! Layers of the library: each folder of `src/` may only use itself and the folders below it.
//!
//! `core` (no business logic) ← `model` (shared types and rules) ← `service` (outside access) ←
//! `controller` (orchestration). `view` (egui) uses `core`, `model` and `service`, never `controller`.
//! A file breaking the rule fails this test with its path and the offending path.
//!
//! The files are read as text: a path in a comment counts too, on purpose. A doc link to a higher
//! layer is a dependency of the documentation, and is refused like an import.
//! `model` must moreover stay without outside access (files, environment, network, processes, D-Bus,
//! database, async runtime, windows).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Layers and what each one may use.
const LAYERS: [(&str, &[&str]); 5] = [
    ("core", &["core"]),
    ("model", &["core", "model"]),
    ("service", &["core", "model", "service"]),
    ("controller", &["core", "model", "service", "controller"]),
    ("view", &["core", "model", "service", "view"]),
];

/// What `src/` may hold besides the layer folders (hidden files, such as editor swap files, are ignored).
const ROOT_ENTRIES: [&str; 3] = ["bin", "lib.rs", "main.rs"];

/// Modules of `std` and dependencies that reach outside the program, forbidden in `model`.
const OUTSIDE_STD: [&str; 5] = ["env", "fs", "net", "os", "process"];
const OUTSIDE_CRATES: [&str; 9] = ["dirs", "eframe", "libc", "rusqlite", "tempfile", "tokio", "ureq", "winit", "zbus"];

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

fn is_ident(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

/// Offsets of `word` in `text` where it is not glued to a preceding identifier or `$`
/// (`$crate::`, `other_crate::` and `format!` are not `crate::` nor `translate!`).
fn starts_of<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(word).map(|(at, _)| at).filter(move |&at| !text.get(..at).and_then(|before| before.chars().next_back()).is_some_and(|character| character == '$' || is_ident(character)))
}

/// First segment of every `root::…` path in `text`, grouped imports included
/// (`crate::{core::config, service::ipc}` gives `core` and `service`).
fn first_segments(text: &str, root: &str) -> BTreeSet<String> {
    let prefix = format!("{root}::");
    let mut found = BTreeSet::new();
    for at in starts_of(text, &prefix) {
        let rest = text.get(at + prefix.len()..).unwrap_or_default();
        if let Some(group) = rest.strip_prefix('{') {
            let mut depth = 1_usize;
            let end = group
                .char_indices()
                .find(|&(_, character)| {
                    match character {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map_or(group.len(), |(i, _)| i);
            for item in split_top_level(group.get(..end).unwrap_or_default()) {
                let first: String = item.trim().chars().take_while(|&character| is_ident(character)).collect();
                if !first.is_empty() {
                    found.insert(first);
                }
            }
        } else {
            let name: String = rest.chars().take_while(|&character| is_ident(character)).collect();
            if !name.is_empty() {
                found.insert(name);
            }
        }
    }
    found
}

/// Items of a `{…}` import list, split on the commas that are not inside a nested list.
fn split_top_level(list: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    for (i, character) in list.char_indices() {
        match character {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.extend(list.get(start..i));
                start = i + 1;
            }
            _ => {}
        }
    }
    items.extend(list.get(start..));
    items
}

/// Names of the `#[macro_export]` macros of `text`: they live at the crate root whatever their file.
fn exported_macros(text: &str) -> Vec<String> {
    text.split("#[macro_export]")
        .skip(1)
        .filter_map(|after| after.trim_start().strip_prefix("macro_rules!"))
        .map(|rest| rest.trim_start().chars().take_while(|&character| is_ident(character)).collect::<String>())
        .filter(|name| !name.is_empty())
        .collect()
}

/// Modules used by `text`: the first segment of its `crate::…` paths, plus the layer of every
/// exported macro it calls (`translate!(…)` and `crate::translate!(…)` count as `core`, where `translate!` is defined).
fn used_layers(text: &str, macros: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut found = first_segments(text, "crate");
    for (name, layer) in macros {
        if starts_of(text, &format!("{name}!")).next().is_some() {
            found.insert(layer.clone());
        }
    }
    found
}

/// Every file of the layers, with its layer and text.
fn layer_files() -> Vec<(&'static str, PathBuf, String)> {
    let mut all = Vec::new();
    for (layer, _) in LAYERS {
        let mut files = Vec::new();
        rust_files(&source().join(layer), &mut files);
        assert!(!files.is_empty(), "no file in src/{layer}");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            all.push((layer, file, text));
        }
    }
    all
}

fn shown(file: &Path) -> String {
    file.strip_prefix(source()).unwrap_or(file).display().to_string()
}

#[test]
fn source_holds_only_the_layers() {
    let layers: BTreeSet<&str> = LAYERS.iter().map(|&(name, _)| name).collect();
    let stray: Vec<String> = fs::read_dir(source())
        .unwrap()
        .flatten()
        .map(|extension| extension.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && !layers.contains(name.as_str()) && !ROOT_ENTRIES.contains(&name.as_str()))
        .collect();
    assert!(stray.is_empty(), "src/ holds entries outside the layers: {stray:?}");
}

#[test]
fn layers_only_use_lower_layers() {
    let layers: BTreeSet<&str> = LAYERS.iter().map(|&(name, _)| name).collect();
    let files = layer_files();
    let macros: BTreeMap<String, String> =
        files.iter().flat_map(|(layer, _, text)| exported_macros(text).into_iter().map(|name| (name, (*layer).to_owned()))).collect();
    assert!(macros.get("translate").is_some_and(|layer| layer == "core"), "translate! is not exported by core: {macros:?}");
    let mut faults = Vec::new();
    for (layer, file, text) in &files {
        let allowed = LAYERS.iter().find(|(name, _)| name == layer).map_or(&[][..], |&(_, allowed)| allowed);
        for used in used_layers(text, &macros) {
            if layers.contains(used.as_str()) && !allowed.contains(&used.as_str()) {
                faults.push(format!("{} uses {used}", shown(file)));
            }
        }
    }
    assert!(faults.is_empty(), "layer rule broken:\n{}", faults.join("\n"));
}

/// Paths the detector cannot follow: `super::super::…` (climbs out of a folder) and an alias of the crate.
#[test]
fn no_path_hides_a_layer() {
    let faults: Vec<String> = layer_files()
        .iter()
        .filter(|(_, _, text)| text.contains("super::super") || starts_of(text, "crate as ").next().is_some())
        .map(|(_, file, _)| shown(file))
        .collect();
    assert!(faults.is_empty(), "write crate::<layer>::… instead of super::super or a crate alias in: {faults:?}");
}

#[test]
fn model_has_no_outside_access() {
    let outside_std: BTreeSet<String> = OUTSIDE_STD.iter().map(|&module| module.to_owned()).collect();
    let mut faults = Vec::new();
    for (layer, file, text) in layer_files() {
        if layer != "model" {
            continue;
        }
        for module in first_segments(&text, "std").intersection(&outside_std) {
            faults.push(format!("{} uses std::{module}", shown(&file)));
        }
        for name in OUTSIDE_CRATES {
            if starts_of(&text, &format!("{name}::")).next().is_some() {
                faults.push(format!("{} uses {name}", shown(&file)));
            }
        }
    }
    assert!(faults.is_empty(), "outside access in model:\n{}", faults.join("\n"));
}

#[test]
fn detector_sees_plain_grouped_and_macro_paths() {
    let macros = BTreeMap::from([("translate".to_owned(), "core".to_owned()), ("up".to_owned(), "view".to_owned())]);
    let text = "use crate::model::sms::Sms;\nuse crate::{service::{ipc, map::MapClient}};\n\
                /// See [`crate::controller::engine`].\nmacro_rules! m { () => { $crate::view::x() } }\nother_crate::view::y();";
    assert_eq!(used_layers(text, &macros).into_iter().collect::<Vec<_>>(), ["controller", "model", "service"]);
    // An exported macro counts as the layer that defines it, called bare or by path; a longer name does not.
    assert_eq!(used_layers("let s = translate!(\"Hi\");", &macros).into_iter().collect::<Vec<_>>(), ["core"]);
    assert_eq!(used_layers("crate::up!();", &macros).into_iter().collect::<Vec<_>>(), ["up", "view"]);
    assert!(used_layers("format!(\"{x}\"); assert!(ok); print!(\"\");", &macros).is_empty());
    assert_eq!(exported_macros("#[macro_export]\nmacro_rules! translate {\n() => {}\n}\nmacro_rules! local {}"), ["translate"]);
    let std_paths = first_segments("use std::{fs, io::Write};\nstd::env::var(\"X\");", "std");
    assert_eq!(std_paths.into_iter().collect::<Vec<_>>(), ["env", "fs", "io"]);
}
