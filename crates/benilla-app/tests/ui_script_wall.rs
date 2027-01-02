//! A ratchet on how many `benilla-app` files outside `ui_host/script/` name the Lua VM's
//! `UiScript`: only the feed layer should know the FrameXML VM exists, and everything else produces
//! model values.
//!
//! A file counts if it contains the identifier `UiScript` anywhere (a type, a `use`, a doc
//! comment). `CEILING` is the standing count of gameplay files and `SLACK` how far under it the
//! count may sit, as in `world_api_wall.rs`. `WOW_UISCRIPT_DUMP=1` prints the files.
//!
//! Frame feeds (`frames/`, `ui_host/`), `dev/capture/` probes and test modules are reported; only
//! gameplay files, the ones that can reach zero, are gated.

use std::path::{Path, PathBuf};

/// What kind of file names the VM.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Family {
    /// Gameplay code that knows the FrameXML VM exists: the one family this wall gates.
    Game,
    /// `frames/` and `ui_host/`, a frame's feed: the legitimate caller. Reported, never gated.
    Feed,
    /// `dev/capture/`, a live probe that asks the stock binding on purpose. Reported.
    Probe,
    /// A test module beside the code it tests. Reported.
    Test,
}

/// Modules under `frames/` and `ui_host/` that are no frame's feed: counted with the gameplay files.
const GATED: &[&str] = &[
    "ui_host/banned_addons",
    "ui_host/cursor",
    "ui_host/model_frame",
    "ui_host/npc_text",
    "ui_host/opaque2d",
    "ui_host/portrait",
    "ui_host/screen_fade",
    "ui_host/screen_layer",
    "ui_host/script_calls",
    "ui_host/smart_rect",
    "ui_host/text_filter",
    "ui_host/textinput",
    "ui_host/world_backdrop",
    "frames/minimap",
    "frames/tutorial",
    "frames/world_state",
];

fn is_feed(rel: &str) -> bool {
    let under = |m: &str| {
        rel.strip_prefix(m)
            .is_some_and(|rest| rest.starts_with(['/', '.']))
    };
    (under("frames") || under("ui_host")) && !GATED.iter().any(|m| under(m))
}

fn family(rel: &str) -> Family {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    if rel.starts_with("dev/capture/") {
        Family::Probe
    } else if file == "tests.rs" || file.ends_with("_tests.rs") || rel.contains("/tests/") {
        Family::Test
    } else if is_feed(rel) {
        Family::Feed
    } else {
        Family::Game
    }
}

/// The standing count of `Game` files; raise it only with the reason written down.
///
/// - The vehicle (#632) adds 3: `units/vehicle.rs`, `units/vehicle/aim.rs` and
///   `units/vehicle/control.rs` fire `VEHICLE_UPDATE`, `VEHICLE_ANGLE_SHOW`, `VEHICLE_POWER_SHOW`
///   and `VEHICLE_ANGLE_UPDATE` on the mover change and on each pitch step, the frame the reference
///   fires them (`0x747f40`, `0x5fa910`), where a model value would land them a feed pass later.
const CEILING: usize = 35;

/// How far under [`CEILING`] the count may sit before the test asks for the ceiling to follow it.
const SLACK: usize = 4;

/// Whether the ceiling fails or only warns. Off while #1245 moves the verbs onto the live view:
/// its pieces move this count in parallel and each edits [`CEILING`]. #1333 turns it back on once
/// the epic lands.
const ENFORCED: bool = false;

#[test]
fn the_vm_is_named_by_no_more_files_than_the_ceiling_says() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<(Family, String)> = rs_files(&src)
        .into_iter()
        .filter_map(|p| {
            let rel = p
                .strip_prefix(&src)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.starts_with("ui_host/script/") || rel == "ui_host/script.rs" {
                return None;
            }
            let text = std::fs::read_to_string(&p).ok()?;
            names_ident(&text, "UiScript").then(|| (family(&rel), rel))
        })
        .collect();
    files.sort();
    let count = |f: Family| files.iter().filter(|(fam, _)| *fam == f).count();
    let n = count(Family::Game);
    eprintln!(
        "files outside ui_host/script/ naming UiScript: {} — {n} game (ceiling {CEILING}, slack \
         {SLACK}), {} feeds, {} probes, {} tests",
        files.len(),
        count(Family::Feed),
        count(Family::Probe),
        count(Family::Test),
    );
    if std::env::var("WOW_UISCRIPT_DUMP").is_ok() {
        for (fam, rel) in &files {
            eprintln!("  {fam:?}\t{rel}");
        }
    }
    let mut problems = Vec::new();
    if n > CEILING {
        problems.push(format!(
            "{n} gameplay files outside ui_host/script/ and the feeds name UiScript; the \
         ceiling is {CEILING}.\nA new file learned that the FrameXML VM exists. The line is that \
         only the feed layer may know: feed a model value instead, or — if this file genuinely is \
         feed code — it belongs under `frames/`, and a probe under `dev/capture/`. Raise CEILING \
         here only with the reason, the way world_api_wall.rs requires.\nWOW_UISCRIPT_DUMP=1 lists \
         the files by family."
        ));
    }
    if n + SLACK < CEILING {
        problems.push(format!(
        "only {n} gameplay files name UiScript and the ceiling still says {CEILING}. Lower CEILING \
         to {n} in this file so the next coupling has to earn its place — the ratchet only holds \
         if the number follows the work down."
        ));
    }
    if ENFORCED {
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
    for message in problems {
        eprintln!("warning (not enforced, #1333): {message}");
    }
}

/// Does `text` contain `ident` as a whole identifier (not as part of a longer one)?
fn names_ident(text: &str, ident: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(i) = text[from..].find(ident) {
        let at = from + i;
        let end = at + ident.len();
        let before_ok = at == 0 || !text[..at].chars().next_back().is_some_and(is_ident);
        let after_ok = !text[end..].chars().next().is_some_and(is_ident);
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn the_identifier_match_is_whole_word() {
    assert!(names_ident("fn f(s: NonSendMut<UiScript>)", "UiScript"));
    assert!(names_ident("UiScript", "UiScript"));
    assert!(!names_ident("UiScriptPlugin only", "UiScript"));
    assert!(!names_ident("MyUiScript", "UiScript"));
    assert!(names_ident("MyUiScript and UiScript", "UiScript"));
}
