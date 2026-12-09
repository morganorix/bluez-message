//! Layers of the library: each folder of `src/` may only use itself and the folders below it.
//!
//! `core` (no business logic) ← `model` (shared types and rules) ← `service` (outside access) ←
//! `controller` (orchestration). `view` (egui) uses `core`, `model` and `service`, never `controller`.
//! A file breaking the rule fails this test with its path and the offending path.

use std::collections::BTreeSet;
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

/// What `src/` may hold besides the layer folders.
const ROOT_ENTRIES: [&str; 3] = ["bin", "lib.rs", "main.rs"];

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// First path segment of every `crate::…` path in `text`, grouped imports included
/// (`crate::{core::config, service::ipc}` gives `core` and `service`). The `t!` macro counts as `core`.
fn used_modules(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("crate::") {
        let before = rest.get(..at).and_then(|b| b.chars().next_back());
        rest = rest.get(at + "crate::".len()..).unwrap_or_default();
        // `$crate::` (macros) and `other_crate::` are not paths of this crate.
        if before.is_some_and(|c| c == '$' || c == '_' || c.is_alphanumeric()) {
            continue;
        }
        if let Some(group) = rest.strip_prefix('{') {
            let mut depth = 1_usize;
            let end = group
                .char_indices()
                .find(|&(_, c)| {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map_or(group.len(), |(i, _)| i);
            for item in split_top_level(group.get(..end).unwrap_or_default()) {
                if let Some(first) = item.split("::").next().map(str::trim).filter(|s| !s.is_empty()) {
                    found.insert(first.to_owned());
                }
            }
        } else {
            let name: String = rest.chars().take_while(|&c| c.is_alphanumeric() || c == '_').collect();
            if !name.is_empty() {
                found.insert(name);
            }
        }
    }
    if text.contains("t!(") {
        found.insert("core".to_owned());
    }
    found
}

/// Items of a `{…}` import list, split on the commas that are not inside a nested list.
fn split_top_level(list: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    for (i, c) in list.char_indices() {
        match c {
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

#[test]
fn src_holds_only_the_layers() {
    let layers: BTreeSet<&str> = LAYERS.iter().map(|&(name, _)| name).collect();
    let stray: Vec<String> = fs::read_dir(src())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !layers.contains(name.as_str()) && !ROOT_ENTRIES.contains(&name.as_str()))
        .collect();
    assert!(stray.is_empty(), "src/ holds entries outside the layers: {stray:?}");
}

#[test]
fn layers_only_use_lower_layers() {
    let layers: BTreeSet<&str> = LAYERS.iter().map(|&(name, _)| name).collect();
    let mut faults = Vec::new();
    for (layer, allowed) in LAYERS {
        let mut files = Vec::new();
        rust_files(&src().join(layer), &mut files);
        assert!(!files.is_empty(), "no file in src/{layer}");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            for used in used_modules(&text) {
                if layers.contains(used.as_str()) && !allowed.contains(&used.as_str()) {
                    faults.push(format!("{} uses {used}", file.strip_prefix(src()).unwrap_or(&file).display()));
                }
            }
        }
    }
    assert!(faults.is_empty(), "layer rule broken:\n{}", faults.join("\n"));
}

#[test]
fn detector_sees_plain_grouped_and_macro_paths() {
    let text = "use crate::model::sms::Sms;\nuse crate::{core::config, service::{ipc, map::MapClient}};\n\
                /// See [`crate::controller::engine`].\nmacro_rules! m { () => { $crate::view::x() } }\nlet s = t!(\"Hi\");";
    let found: Vec<String> = used_modules(text).into_iter().collect();
    assert_eq!(found, ["controller", "core", "model", "service"]);
}
