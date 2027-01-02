//! The request queues' census (#1392): every `UiScript` accessor the engine drains, a `take_*` or
//! `drain_*` the player build keeps. 12340 applies a Lua verb's request inside the call, so no
//! accessor here holds one: each is listed in [`NOT_REQUESTS`] with why it is no queue between Lua
//! and the engine, and a new one fails [`the_request_queues_only_shrink`] until it is argued the
//! same way or cites the 12340 queue it matches (the unique signals, `0x615020`/`0x614760`); a
//! model field a borrow's end empties is held to [`DROP_HANDS_ON`] the same way. A Bevy message can
//! carry a request as well, so each message type of this crate is either a request's, listed in
//! [`MESSAGE_REQUESTS`] with the issue that runs it in its call, or argued in
//! [`MESSAGES_OF_NO_REQUEST`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::game_test_support::{rel_path, rust_files, src_dir};

/// Accessors the engine drains that hold no verb's request: (accessor, the reader's file, the
/// reader, why it is no queue between Lua and the engine). Sorted.
const NOT_REQUESTS: &[(&str, &str, &str, &str)] = &[
    (
        "dispatch_script_errors_to_handler",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the script errors raised outside a protected call (a file that failed to compile or run at load), handed to the error handler",
    ),
    (
        "fontstrings_needing_measure",
        "ui_host/script/extract/mod.rs",
        "measure_fontstrings",
        "no request: the FontStrings whose cached size a text write left stale. A metric read measures inside its call through the installed measurer, as 12340's GetStringWidth (0x48de90) measures at 0x48debe once the string's cached width is unset (0x483e80, extent at 0x483f1b); the host pass sizes what no read asked for before the frame's resolve",
    ),
    (
        "run_glue_scan_tick",
        "ui_host/script/glue_mgr.rs",
        "drive_glue_mgr",
        "no request: the Scan.dll check's end, which 12340 polls from the glue idle's state-14 arm (0x4db994, finished at 0x4db9a8) once the verb started the scan's thread (0x4e5e5d)",
    ),
    (
        "take_addon_enable_rows",
        "ui_host/script/addons.rs",
        "save_enable_state",
        "the AddOns.txt rows a verb changed, read once at the UI shutdown, where 12340 writes the file (0x528f00)",
    ),
    (
        "take_calendar",
        "ui_host/script/lifecycle.rs",
        "run_pending_reload",
        "no request: the calendar state carried across the reload into the next VM",
    ),
    (
        "take_currency_folds",
        "ui_host/script/lifecycle.rs",
        "run_pending_reload",
        "no request: the currency list's folds carried across the reload into the next VM",
    ),
    (
        "take_cursor_item_for_sale",
        "target/click.rs",
        "talk_past_the_form",
        "no request: the engine's own sale of the held item at a vendor's right click, no Lua verb",
    ),
    (
        "take_errors",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the script errors, for the log",
    ),
    (
        "take_load_log_writes",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the load log's lines, for its file",
    ),
    (
        "take_macros_dirty",
        "frames/macros/mod.rs",
        "save_to_account_data",
        "the macro cache's changed flag, read once at the UI shutdown's account data save (0x528f00)",
    ),
    (
        "take_player_login_armed",
        "ui_host/script/lifecycle.rs",
        "fire_armed_player_login",
        "no request: the UI load's own one-shot PLAYER_LOGIN latch (0x528193), read when the load ends",
    ),
    (
        "take_taint_log_events",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the taint log's lines, for its file",
    ),
    (
        "take_warnings",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the loader's warnings, for the log",
    ),
    (
        "tick_layer",
        "ui_host/script/extract/mod.rs",
        "tick_lent",
        "the deferred events, which their own census holds (`pending_census_tests`): the unique signals 12340 queues (0x615020) and sends after the frame's packets (0x614760)",
    ),
];

/// Whether an item's attributes keep it out of the player build: a test's or a fixture's.
fn gated(attrs: &str) -> bool {
    attrs.lines().any(|l| {
        let l = l.trim();
        l.starts_with("#[cfg(")
            && !l.starts_with("#[cfg(not(")
            && (l.contains("test") || l.contains("feature = \"fixtures\""))
    })
}

/// The attribute and doc lines right above byte `at`'s line.
fn attrs_above(text: &str, at: usize) -> String {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut out = Vec::new();
    for line in text[..line_start].lines().rev() {
        let t = line.trim();
        if t.starts_with("#[") || t.starts_with("//") {
            out.push(t);
        } else {
            break;
        }
    }
    out.join("\n")
}

/// The byte span of the block opening at the first `{` from `from`.
fn block(text: &str, from: usize) -> Option<(usize, usize)> {
    let open = from + text[from..].find('{')?;
    let mut depth = 0usize;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, open + i));
                }
            }
            _ => {}
        }
    }
    None
}

/// `rel`'s files that only tests compile: `#[cfg(test)] mod name;` declarations, under `root`.
fn test_only_modules(root: &Path) -> BTreeSet<PathBuf> {
    let decl = regex::Regex::new(r"#\[cfg\(test\)\]\s*(?:pub(?:\([a-z]+\))? )?mod (\w+);")
        .expect("a valid pattern");
    let mut out = BTreeSet::new();
    for file in rust_files(root) {
        let text = std::fs::read_to_string(&file).expect("readable source");
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let dir = if matches!(stem, "mod" | "lib" | "main") {
            file.parent().expect("a parent").to_path_buf()
        } else {
            file.with_extension("")
        };
        for c in decl.captures_iter(&text) {
            out.insert(dir.join(format!("{}.rs", &c[1])));
            out.insert(dir.join(&c[1]));
        }
    }
    out
}

/// The production text of every file under `root` the player build compiles, by path.
pub(crate) fn production_files(root: &Path) -> Vec<(PathBuf, String)> {
    let tests = test_only_modules(root);
    rust_files(root)
        .into_iter()
        .filter(|f| {
            let rel = f.to_string_lossy().replace('\\', "/");
            !rel.ends_with("tests.rs")
                && !rel.contains("/tests/")
                && !tests.iter().any(|t| f.starts_with(t))
        })
        .map(|f| {
            let text = std::fs::read_to_string(&f).expect("readable source");
            let text = crate::game_test_support::production(&text);
            (f, text)
        })
        .collect()
}

/// The session crate's sources, which declare the packets' messages.
pub(crate) fn session_src_dir() -> PathBuf {
    src_dir().join("../../benilla-session/src")
}

/// Every accessor in benilla-ui's production files, as [`drains_in`] finds them.
fn accessors() -> BTreeSet<String> {
    let root = src_dir().join("../../benilla-ui/src");
    production_files(&root)
        .iter()
        .flat_map(|(_, text)| drains_in(text))
        .collect()
}

/// The accessors in `text` the player build keeps that empty a queue: on `UiScript`, a `pub fn
/// take_*` or `drain_*`, or one whose body drains a model field (a drain macro, or a
/// `mem::take`/`mem::replace` beside `model_mut()`); free, a `pub fn take_*` or `drain_*`.
fn drains_in(text: &str) -> BTreeSet<String> {
    let item = regex::Regex::new(r"(?m)^( *)pub(?:\([a-z]+\))? fn (\w+)").expect("a valid pattern");
    let free = regex::Regex::new(r"(?m)^pub fn (take_\w+|drain_\w+)\b").expect("a valid pattern");
    let mut out = BTreeSet::new();
    for c in item.captures_iter(text) {
        let at = c.get(0).expect("the match").start();
        let (indent, name) = (c[1].len(), &c[2]);
        if indent < 4 || gated(&attrs_above(text, at)) {
            continue;
        }
        // The enclosing item: the nearest line above at one indent less.
        let outer = " ".repeat(indent - 4);
        let owner = text[..at]
            .lines()
            .rev()
            .find(|l| {
                l.strip_prefix(outer.as_str())
                    .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(' '))
            })
            .unwrap_or("");
        let owner_at = text[..at].rfind(owner).unwrap_or(0);
        if !owner.trim_start().starts_with("impl")
            || !owner
                .trim_end()
                .trim_end_matches('{')
                .trim_end()
                .ends_with("UiScript")
            || gated(&attrs_above(text, owner_at))
        {
            continue;
        }
        let Some((open, close)) = block(text, at) else {
            continue;
        };
        let body = &text[open..close];
        let drains = ["drain_field!(", "drain_set!("]
            .iter()
            .any(|m| body.contains(m))
            || (body.contains("model_mut()")
                && (body.contains("mem::take(")
                    || body.contains("mem::replace(")
                    || takes_a_field(body)));
        if name.starts_with("take_") || name.starts_with("drain_") || drains {
            out.insert(name.to_string());
        }
    }
    for c in free.captures_iter(text) {
        if !gated(&attrs_above(text, c.get(0).expect("the match").start())) {
            out.insert(c[1].to_string());
        }
    }
    out
}

/// Whether `body` empties a field with `Option::take` (`x.field.take()`) and hands its content on:
/// bound by `let` and not put back whole (`x.field = Some(bound)`, a lend), or returned or passed;
/// not a clear that drops (`.take();`) or only tests (`.take().is_some()`) what it cleared.
fn takes_a_field(body: &str) -> bool {
    let take = regex::Regex::new(
        r"(?:let (?:mut )?(\w+)\s*=\s*)?\b\w+\.(\w+)\.take\(\)(\.is_(?:some|none)\(\)|\s*;)?",
    )
    .expect("a valid pattern");
    let drained = take.captures_iter(body).any(|c| {
        let (field, tail) = (&c[2], c.get(3).map(|m| m.as_str().trim()));
        match c.get(1) {
            _ if tail.is_some_and(|t| t != ";") => false,
            Some(bound) => !body.contains(&format!(".{field} = Some({})", bound.as_str())),
            None => tail.is_none(),
        }
    });
    drained
}

/// The scanner takes a new queue on `UiScript` (by name, drain macro, or a hand `mem::take` or
/// `Option::take` of a model field) and a free drain, and passes over a fixture's record, another
/// type's drain, a lend put back and a helper that drains nothing.
#[test]
fn the_scanner_finds_a_new_queue_and_skips_a_fixtures_record() {
    let text = "\
impl UiScript {
    /// A new verb's queue.
    pub fn take_new_requests(&mut self) -> Vec<u32> {
        drain_field!(self, new_requests)
    }

    /// Named otherwise, draining all the same.
    pub fn wanted(&mut self) -> Vec<u32> {
        drain_set!(self, wanted)
    }

    /// A field emptied by hand.
    pub fn pending(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.model_mut().pending)
    }

    /// A flag swapped back by hand.
    pub fn run_tick(&mut self) {
        let due = std::mem::replace(&mut self.model_mut().due, false);
    }

    /// A ledger emptied with `Option::take` and re-armed.
    pub fn needing(&mut self) -> Vec<u32> {
        let mut model = self.model_mut();
        let ledger = model.dirty.take();
        model.dirty = Some(Vec::new());
        ledger.unwrap_or_default()
    }

    /// A tool lent out and put back, no drain.
    pub fn lends(&mut self) {
        let mut model = self.model_mut();
        let mut engine = model.engine.take().expect(\"installed\");
        engine.run();
        model.engine = Some(engine);
    }

    /// A state cleared and tested, nothing handed on.
    pub fn closed(&mut self) {
        let mut model = self.model_mut();
        if model.partner.take().is_some() {
            model.raise(\"CLOSED\", Vec::new());
        }
    }

    /// A cache dropped, nothing handed on.
    pub fn set_catalog(&mut self) {
        let mut model = self.model_mut();
        model.chunk_cache.take();
    }

    /// A local swap, no model field.
    pub fn swaps(&mut self, a: &mut u32) -> u32 {
        std::mem::take(a)
    }

    pub fn reads(&self) -> u32 {
        self.model_ref().count
    }

    /// A fixture's record.
    #[cfg(any(test, feature = \"fixtures\"))]
    pub fn take_recorded(&mut self) -> Vec<u32> {
        drain_field!(self, recorded)
    }
}

#[cfg(any(test, feature = \"fixtures\"))]
impl super::UiScript {
    pub fn take_gated_block(&mut self) -> Vec<u32> {
        drain_field!(self, gated_block)
    }
}

impl Other {
    pub fn take_other(&mut self) -> Vec<u32> {
        drain_field!(self, other)
    }
}

pub fn drain_free(lua: &Lua) {}

#[cfg(not(any(test, feature = \"fixtures\")))]
pub fn take_player_build(lua: &Lua) {}
";
    let found: Vec<String> = drains_in(text).into_iter().collect();
    assert_eq!(
        found,
        [
            "drain_free",
            "needing",
            "pending",
            "run_tick",
            "take_new_requests",
            "take_player_build",
            "wanted"
        ]
    );
}

/// Each accessor's production readers in this crate, as (file, the `fn` the call sits in).
fn readers(names: &BTreeSet<String>) -> BTreeMap<String, BTreeSet<(String, String)>> {
    let item = regex::Regex::new(r"\bfn (\w+)").expect("a valid pattern");
    let mut out: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    for (file, text) in production_files(&src_dir()) {
        let rel = rel_path(&file);
        for name in names {
            let call = regex::Regex::new(&format!(r"[.:]{name}\(")).expect("a valid pattern");
            for at in call.find_iter(&text).map(|m| m.start()) {
                let Some(f) = item.captures_iter(&text[..at]).last() else {
                    continue;
                };
                let f_at = f.get(0).expect("the match").start();
                if gated(&attrs_above(&text, f_at)) {
                    continue;
                }
                out.entry(name.clone())
                    .or_default()
                    .insert((rel.clone(), f[1].to_string()));
            }
        }
    }
    out
}

/// Every drained accessor is listed once with a reader that reads it, nothing listed is gone, and
/// none is left with no reader: a dead accessor is deleted, or kept as a fixture's record.
#[test]
fn the_request_queues_only_shrink() {
    let found = accessors();
    let read = readers(&found);
    let mut listed = BTreeMap::new();
    for &(name, file, reader, _) in NOT_REQUESTS {
        assert!(
            listed.insert(name, (file, reader)).is_none(),
            "{name} listed twice"
        );
    }
    let rows: String = found
        .iter()
        .map(|name| {
            let at = read
                .get(name)
                .and_then(|r| r.iter().next())
                .map_or(("<no reader>".to_string(), String::new()), |r| r.clone());
            format!(
                "    (\"{name}\", \"{}\", \"{}\", <why it is no queue>),\n",
                at.0, at.1
            )
        })
        .collect();
    let dead: Vec<_> = found.iter().filter(|n| !read.contains_key(*n)).collect();
    assert!(
        dead.is_empty(),
        "accessors no production code reads: delete each with its field, or gate it as a \
         fixture's record (`cfg(any(test, feature = \"fixtures\"))`): {dead:?}"
    );
    let new: Vec<_> = found
        .iter()
        .filter(|n| !listed.contains_key(n.as_str()))
        .collect();
    assert!(
        new.is_empty(),
        "new request queues: a verb applies its request inside its call (#1392): {new:?}. The \
         tree's rows ({}):\n{rows}",
        found.len()
    );
    let gone: Vec<_> = listed.keys().filter(|n| !found.contains(**n)).collect();
    assert!(
        gone.is_empty(),
        "accessors left the tree: strike them: {gone:?}"
    );
    for (name, (file, reader)) in &listed {
        let reads = read.get(*name).cloned().unwrap_or_default();
        assert!(
            reads.contains(&(file.to_string(), reader.to_string())),
            "{name}'s row names {file}::{reader}, which does not read it; its readers: {reads:?}"
        );
    }
    assert!(
        NOT_REQUESTS.windows(2).all(|w| w[0].0 < w[1].0),
        "NOT_REQUESTS is sorted"
    );
}

/// Model fields a borrow's end hands on (an `impl Drop` that empties one): (the field, why it is no
/// queue between Lua and the engine). Sorted.
const DROP_HANDS_ON: &[(&str, &str)] = &[(
    "cvar_writes",
    "the CVar rows written under the borrow now ending, handed to the host inside the same call as 12340's one table takes a set (0x7668c0); with no World lent no host takes them, and the field is empty between borrows (an_unlent_host_cvar_write_waits_for_no_later_borrow)",
)];

/// The model fields `text`'s production `impl Drop` blocks empty with `mem::take`/`mem::replace`.
fn drop_drains_in(text: &str) -> BTreeSet<String> {
    let head = regex::Regex::new(r"(?m)^impl(?:<[^>]*>)? Drop for ").expect("a valid pattern");
    let take =
        regex::Regex::new(r"mem::(?:take|replace)\(&mut [\w.()]*model[\w.()]*?\.(\w+)\s*[,)]")
            .expect("a valid pattern");
    let mut out = BTreeSet::new();
    for m in head.find_iter(text) {
        if gated(&attrs_above(text, m.start())) {
            continue;
        }
        let Some((open, close)) = block(text, m.start()) else {
            continue;
        };
        out.extend(
            take.captures_iter(&text[open..close])
                .map(|c| c[1].to_string()),
        );
    }
    out
}

/// The scanner takes a model field a `Drop` empties and passes over a fixture's `Drop` and a lent
/// value put back.
#[test]
fn the_drop_scanner_finds_a_field_a_borrow_end_hands_on() {
    let text = "\
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let writes = std::mem::take(&mut model.waiting);
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        let pane = std::mem::take(&mut self.pane);
        model_mut_of(lua).pane = pane;
    }
}

#[cfg(any(test, feature = \"fixtures\"))]
impl Drop for Recorder {
    fn drop(&mut self) {
        let calls = std::mem::take(&mut model.recorded);
    }
}
";
    assert_eq!(
        drop_drains_in(text),
        BTreeSet::from(["waiting".to_string()])
    );
}

/// A borrow's end hands no new model field on: a request queue built as a drain at a borrow's end
/// fails here as a `take_*` fails [`the_request_queues_only_shrink`] (#1392).
#[test]
fn no_borrow_end_hands_on_a_new_field() {
    let root = src_dir().join("../../benilla-ui/src");
    let found: BTreeSet<String> = production_files(&root)
        .iter()
        .flat_map(|(_, text)| drop_drains_in(text))
        .collect();
    let listed: BTreeSet<String> = DROP_HANDS_ON.iter().map(|r| r.0.to_string()).collect();
    assert_eq!(
        found, listed,
        "a field a borrow's end hands on: a verb applies its request inside its call (#1392)"
    );
    assert!(
        DROP_HANDS_ON.windows(2).all(|w| w[0].0 < w[1].0),
        "DROP_HANDS_ON is sorted"
    );
}

/// The messages that carry a request 12340 runs where it is made: (the message, its file, the
/// issue that runs it there). Sorted; it only shrinks. `scripts/census-owners.sh` fails while an
/// owner is closed.
const MESSAGE_REQUESTS: &[(&str, &str, u32)] = &[
    ("GlueLogin", "glue/login/mod.rs", 1752),
    ("SheathRequest", "units/creature_anim/sheath.rs", 2437),
    ("StandStateRequest", "player/mod.rs", 1712),
];

/// The messages that carry none, under the reason each group has: (why, the messages). Each group
/// is sorted.
const MESSAGES_OF_NO_REQUEST: &[(&str, &[&str])] = &[
    (
        "a packet's fact, written by its handler for the engine's own state; the Lua side reads live state and takes its events from the handler",
        &[
            "AiReactionMessage",
            "ChannelChanged",
            "CharActionResultMessage",
            "CharListMessage",
            "DestLocCast",
            "DisconnectedMessage",
            "DrivenCreate",
            "DrivenMove",
            "EmoteMessage",
            "EnteredWorldMessage",
            "FieldChanged",
            "KnockBackMessage",
            "LoginFailedMessage",
            "LoginQueuedMessage",
            "LoginStageMessage",
            "MoveModeMessage",
            "PetDismissSoundMessage",
            "PetTalkMessage",
            "RealmListMessage",
            "RosterFailedMessage",
            "SelfCreateMover",
            "SelfMoveMessage",
            "ServerSaidMessage",
            "ServerSoundMessage",
            "ServerStandState",
            "SpeedChangeMessage",
            "SwingMessage",
            "TeleportMessage",
            "WorldAuthMessage",
            "WorldportMessage",
        ],
    ),
    (
        "the clip, sound or effect of what its writer has already done, for the one system that plays them; no Lua reads it",
        &[
            "AnimKitEffectAdd",
            "AnimSoundEvent",
            "AuraProc",
            "BaseAnimRecompute",
            "BodyProcPlay",
            "CastEvent",
            "CeilingBump",
            "ChainProcPlay",
            "ChannelSpellLeft",
            "CombatTextSpawn",
            "DeathSound",
            "DefenseAnim",
            "DelayedAreaKit",
            "DisplaySwapped",
            "EmoteAnim",
            "GoStateDispatch",
            "GroundBurst",
            "HardLanding",
            "KeyBurst",
            "KeyKitFx",
            "KeyPlay",
            "KeyWound",
            "KitEffectClear",
            "KitPush",
            "MissileMiss",
            "MissileRelease",
            "MissileSound",
            "MissileSpawn",
            "MountDropped",
            "MountFlourish",
            "NpcGreetingRequest",
            "PrecastAnim",
            "QueueNpcEmotes",
            "SheathSwapMessage",
            "SpellClang",
            "SpellEffectClear",
            "SpellGoTargets",
            "SpellKitFx",
            "SpellKitShake",
            "SpellKitSound",
            "StateDoneKit",
            "SwingImpact",
            "TextEmoteSound",
            "TrailArm",
            "UnansweredHit",
            "UnitEffectClear",
            "UnitVoicesEnd",
            "VisionMoved",
            "WoundAnim",
        ],
    ),
    (
        "the engine's own step to the engine: a click on the world, the barber's camera at SMSG_ENABLE_BARBER_SHOP, the world leave",
        &[
            "BarberView",
            "WorldDropClick",
            "WorldLeaveSweepMessage",
        ],
    ),
    (
        "the glue world entry's own deferral: the verb leaves the glue in state 10 (0x4d9bd0) and the glue idle's arm enters the world",
        &["WorldEntryCommitted"],
    ),
    (
        "a crate on top's, or a probe's, from a system of its own; the client runs an object's dispatcher in the call that asks (0x58ceb2)",
        &["Interact"],
    ),
    (
        "an instrument's: a probe, the debug panel, or benilla's own chat line, none of them a 12340 verb",
        &[
            "AssistRequest",
            "AttackNearestRequest",
            "LandHere",
            "TargetByNameRequest",
        ],
    ),
];

/// The message types `text` declares for the player build: a `struct` or `enum` that derives
/// `Message`.
fn messages_in(text: &str) -> BTreeSet<String> {
    let item = regex::Regex::new(
        r"#\[derive\(([^)]*)\)\]\s*(?:(?://[^\n]*|#\[[^\n]*\])\s*)*(?:pub(?:\([a-z ]+\))? )?(?:struct|enum) (\w+)",
    )
    .expect("a valid pattern");
    item.captures_iter(text)
        .filter(|c| {
            c[1].split(',')
                .any(|d| d.trim().rsplit("::").next() == Some("Message"))
                && !gated(&attrs_above(text, c.get(2).expect("the name").start()))
        })
        .map(|c| c[2].to_string())
        .collect()
}

/// The scanner takes a message by its derive, by path or by name, and passes over another derive
/// and a fixture's message.
#[test]
fn the_message_scanner_finds_a_new_message() {
    let text = "\
/// A request.
#[derive(Message, Clone, Copy)]
pub(crate) struct Asked(u64);

#[derive(bevy::ecs::message::Message)]
#[allow(dead_code)]
/// Documented below its derive.
enum Step {
    One,
}

#[derive(Resource, Clone)]
pub struct NoMessage;

#[cfg(test)]
#[derive(Message)]
struct Fixture;
";
    assert_eq!(
        messages_in(text),
        BTreeSet::from(["Asked".to_string(), "Step".to_string()])
    );
}

/// Every message this crate and the session's declare is listed once, as a request left to run in
/// its call or as none; a migrated one leaves the list with its type.
#[test]
fn the_message_requests_only_shrink() {
    let mut found = BTreeMap::new();
    for root in [src_dir(), session_src_dir()] {
        for (file, text) in production_files(&root) {
            for name in messages_in(&text) {
                let old = found.insert(name.clone(), rel_path(&file));
                assert!(old.is_none(), "two messages named {name}");
            }
        }
    }
    let mut listed = BTreeMap::new();
    for &(name, file, _) in MESSAGE_REQUESTS {
        assert!(
            listed.insert(name, Some(file)).is_none(),
            "{name} listed twice"
        );
    }
    for name in MESSAGES_OF_NO_REQUEST.iter().flat_map(|(_, names)| *names) {
        assert!(listed.insert(name, None).is_none(), "{name} listed twice");
    }
    let new: Vec<_> = found
        .iter()
        .filter(|(n, _)| !listed.contains_key(n.as_str()))
        .collect();
    assert!(
        new.is_empty(),
        "new messages: one that carries a verb's request runs inside its call instead (#1392); \
         list any other under its reason: {new:?}"
    );
    let gone: Vec<_> = listed
        .iter()
        .filter(|(n, file)| {
            found
                .get(**n)
                .is_none_or(|at| file.is_some_and(|file| file != at))
        })
        .collect();
    assert!(
        gone.is_empty(),
        "messages that left the tree or their file: strike or move them: {gone:?}"
    );
    assert!(
        MESSAGE_REQUESTS.windows(2).all(|w| w[0].0 < w[1].0),
        "MESSAGE_REQUESTS is sorted"
    );
    assert!(
        MESSAGES_OF_NO_REQUEST
            .iter()
            .all(|(why, names)| !why.is_empty() && names.windows(2).all(|w| w[0] < w[1])),
        "each group is sorted and has its reason"
    );
}
