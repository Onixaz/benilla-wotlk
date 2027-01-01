//! A ratchet on how far the rest of `benilla-app` reaches into `windows/`: a window asks the game,
//! and the game raises an event or a message a window reads, never the window itself.
//!
//! Counted per folder: the distinct (file, window) pairs its code names as `crate::windows::…`.
//! Comments, `#[cfg(test)]` items and test files are not counted, nor are the instruments
//! (`dev/`, `addon_harness/`), which poke anything, and `game_loop/` with the files at the root of
//! `src/`, which wire the windows up.
//! `WOW_WINDOWS_DUMP=1` prints the pairs.

#[path = "common/source.rs"]
mod source;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The standing count per folder. It may only fall; a folder not named here stands at 0.
const CEILINGS: &[(&str, usize)] = &[
    ("host", 9),
    ("items", 4),
    ("net", 58),
    ("player", 33),
    ("sound", 11),
    ("spell", 69),
    ("target", 56),
    ("ui", 157),
    ("units", 105),
    ("world", 11),
];

/// How far under its ceiling a folder may sit before the test asks for the ceiling to follow it.
const SLACK: usize = 4;

const NOT_COUNTED: &[&str] = &["windows", "dev", "addon_harness", "game_loop"];

#[test]
fn no_folder_reaches_into_more_windows_than_its_ceiling_says() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pairs: BTreeMap<String, BTreeSet<(String, String)>> = CEILINGS
        .iter()
        .map(|(folder, _)| (folder.to_string(), BTreeSet::new()))
        .collect();
    for path in source::rs_files(&src) {
        let rel = path
            .strip_prefix(&src)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        let folder = rel.split(['/', '.']).next().unwrap_or("");
        let at_root = !src.join(folder).is_dir();
        if at_root || NOT_COUNTED.contains(&folder) || is_test_file(&rel) {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read a source file");
        for window in windows_named(&source::strip_test_modules(&text)) {
            pairs
                .entry(folder.to_string())
                .or_default()
                .insert((rel.clone(), window));
        }
    }
    if std::env::var_os("WOW_WINDOWS_DUMP").is_some() {
        for (folder, set) in &pairs {
            println!("{folder}: {}", set.len());
            for (file, window) in set {
                println!("  {file} -> {window}");
            }
        }
    }
    let mut problems = Vec::new();
    for (folder, set) in &pairs {
        let n = set.len();
        let ceiling = CEILINGS
            .iter()
            .find(|(f, _)| f == folder)
            .map_or(0, |(_, c)| *c);
        if n > ceiling {
            problems.push(format!(
                "{folder}/ reaches into {n} (file, window) pairs and its ceiling is {ceiling}. Raise \
                 an event or a message the window reads, or move what both need out of windows/."
            ));
        } else if n + SLACK < ceiling {
            problems.push(format!(
                "{folder}/ reaches into only {n} (file, window) pairs: lower its ceiling from \
                 {ceiling} to {n}."
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{}\nWOW_WINDOWS_DUMP=1 lists the pairs.",
        problems.join("\n")
    );
}

/// A test module in a file of its own, or a fixture only tests build.
fn is_test_file(rel: &str) -> bool {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    file == "tests.rs"
        || file.ends_with("_tests.rs")
        || file.starts_with("test_")
        || rel.contains("/tests/")
}

/// The windows `text` names: what follows each `crate::windows::`, every member of a brace group.
fn windows_named(text: &str) -> BTreeSet<String> {
    const ROOT: &str = "crate::windows::";
    let code: String = text
        .lines()
        .map(|l| l.split("//").next().unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    let ident = |s: &str| -> String {
        s.trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let mut out = BTreeSet::new();
    for (at, _) in code.match_indices(ROOT) {
        let rest = &code[at + ROOT.len()..];
        if !rest.starts_with('{') {
            out.insert(ident(rest));
            continue;
        }
        let group = source::brace_match(rest, 0).map_or(rest, |end| &rest[1..end - 1]);
        let mut depth = 0;
        for member in group.split(|c| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        }) {
            out.insert(ident(member));
        }
    }
    out.remove("");
    out
}

#[test]
fn a_path_a_group_and_a_comment_are_read_as_the_compiler_reads_them() {
    let named = |s: &str| windows_named(s).into_iter().collect::<Vec<_>>();
    assert_eq!(named("use crate::windows::action::show;"), ["action"]);
    assert_eq!(
        named("use crate::windows::{chat::{a, b}, loot, unit::Unit};"),
        ["chat", "loot", "unit"]
    );
    assert!(named("// crate::windows::action::show").is_empty());
}
