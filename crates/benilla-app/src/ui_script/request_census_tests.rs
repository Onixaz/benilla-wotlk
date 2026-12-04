//! The request queues' census (#1392): every `UiScript` accessor the engine drains, a `take_*` or
//! `drain_*` the player build keeps. A REQUEST is a Lua verb's request the engine applies a frame
//! later, where 12340 applies it inside the call; it leaves with its owner's batch, and only a row
//! citing a 12340 queue may stay (the unique signals, `0x615020`/`0x614760`). The rest are not a
//! verb's request, each with why. The lists only fall; `scripts/census-owners.sh` fails while a
//! request's owner is closed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::test_support::{rel_path, rust_files, src_dir};

/// The verbs' requests: (accessor, the reader's file, the reader, the owner issue), the reader
/// being the system or the helper it calls that empties the queue. Sorted. #1392's rows go with
/// its batches (#1368, step 4): targeting and input (2), sound, camera, video and CVars (3), PvP
/// (4), pets, companions, equipment sets and auras (5), quests (6), trade, guild bank, sockets,
/// summons and death (7), chat, glue, cinematics and model files (8); `apply_at_entry`, the calls
/// made where no `World` was lent applied as the next host step or Lua entry begins, goes with the teardown, once every Lua entry lends it, and
/// with it every `ScriptCall` variant, the sends that wait there among them: `ChatSend`,
/// `AddonSend`, `Send`, `Merchant`, `Mail`, `Auction` and `ActionWord`.
const REQUESTS: &[(&str, &str, &str, u32)] = &[
    (
        "apply_at_entry",
        "ui_script/safe_world.rs",
        "apply_waiting",
        1392,
    ),
    (
        "model_facts_wanted",
        "ui_models/mod.rs",
        "answer_facts",
        1392,
    ),
    (
        "take_arena_team_requests",
        "ui_arena_team.rs",
        "drain_arena_teams",
        1392,
    ),
    (
        "take_battlefield_closes",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_joins",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_leave_requests",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_list_requests",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_mgr_requests",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_port_requests",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_battlefield_score_requests",
        "ui_battlefield_score.rs",
        "drain_battlefield_score",
        1392,
    ),
    (
        "take_binding_input",
        "bindings.rs",
        "latch_and_dispatch",
        1392,
    ),
    (
        "take_camera_view_requests",
        "player/camera_view.rs",
        "drain_view_requests",
        1392,
    ),
    (
        "take_cancel_aura_requests",
        "ui_aura.rs",
        "drain_aura_cancels",
        1392,
    ),
    (
        "take_channel_commands",
        "ui_chat/input/mod.rs",
        "engine_verbs",
        1392,
    ),
    (
        "take_chat_input",
        "ui_chat/input/mod.rs",
        "take_chat_lines",
        1392,
    ),
    (
        "take_companion_intents",
        "ui_companion.rs",
        "drain_companions",
        1392,
    ),
    (
        "take_console_lines",
        "ui_chat/input/mod.rs",
        "engine_verbs",
        1392,
    ),
    (
        "take_cursor_write",
        "cursor.rs",
        "drive_displayed_cursor",
        1392,
    ),
    ("take_cvar_changes", "cvars/mod.rs", "sync_cvars", 1392),
    (
        "take_cvar_registrations",
        "cvars/mod.rs",
        "sync_cvars",
        1392,
    ),
    ("take_death_actions", "death/mod.rs", "drain_death", 1392),
    (
        "take_drop_item_on_unit",
        "ui_action/drop_item.rs",
        "press_dropped_tokens",
        1392,
    ),
    ("take_duel_requests", "ui_duel.rs", "drain_duel", 1392),
    (
        "take_emote_requests",
        "ui_chat/input/mod.rs",
        "engine_verbs",
        1392,
    ),
    (
        "take_enchant_confirms",
        "spell/targeting/item.rs",
        "commit_item_cast_on_pick",
        1392,
    ),
    (
        "take_equipment_set_requests",
        "ui_action/equipment_sets.rs",
        "drain_equipment_sets",
        1392,
    ),
    (
        "take_glue_requests",
        "ui_script/glue_mgr.rs",
        "drive_glue_mgr",
        1392,
    ),
    (
        "take_guild_bank_requests",
        "ui_guild_bank/mod.rs",
        "drain_guild_bank",
        1392,
    ),
    (
        "take_hearth_and_resurrect_requests",
        "ui_battlefield.rs",
        "drain_battlefield",
        1392,
    ),
    (
        "take_item_picks",
        "spell/targeting/item.rs",
        "commit_item_cast_on_pick",
        1392,
    ),
    (
        "take_keybind_requests",
        "bindings.rs",
        "drain_binding_requests",
        1392,
    ),
    (
        "take_message_sounds",
        "ui_action/feed.rs",
        "feed_actions",
        1369,
    ),
    (
        "take_mouselook_calls",
        "player/camera.rs",
        "latch_world_mouse",
        1392,
    ),
    ("take_music", "sound/zone.rs", "lua_music", 1392),
    ("take_nameplate_clicks", "vplates.rs", "drive_vplates", 1391),
    (
        "take_opening_cinematic_asks",
        "cinematic.rs",
        "send_opening_cinematic",
        1392,
    ),
    (
        "take_pet_gives_up",
        "ui_pet/menu.rs",
        "drain_pet_menu",
        1392,
    ),
    ("take_pet_renames", "ui_pet/menu.rs", "drain_pet_menu", 1392),
    (
        "take_quest_confirms",
        "ui_quest_share.rs",
        "drain_quest_share",
        1392,
    ),
    (
        "take_quest_log_abandons",
        "ui_quest_log.rs",
        "drain_quest_log_abandons",
        1392,
    ),
    (
        "take_quest_log_pushes",
        "ui_quest_log.rs",
        "drain_quest_log_pushes",
        1392,
    ),
    (
        "take_quests_completed_queries",
        "ui_quest_log/progress.rs",
        "drain_quest_progress_sends",
        1392,
    ),
    (
        "take_refund_sends",
        "ui_socket.rs",
        "drain_item_sends",
        1392,
    ),
    ("take_restart_gx_asks", "video.rs", "drain_restart_gx", 1392),
    (
        "take_roll_requests",
        "ui_chat/input/mod.rs",
        "engine_verbs",
        1392,
    ),
    (
        "take_socket_sends",
        "ui_socket.rs",
        "drain_item_sends",
        1392,
    ),
    (
        "take_sound_restart",
        "sound/ui.rs",
        "drain_restart_request",
        1392,
    ),
    ("take_sounds", "sound/ui.rs", "drain_ui_sounds", 1392),
    ("take_summon_answers", "ui_summon.rs", "drain_summon", 1392),
    (
        "take_temp_enchant_cancels",
        "ui_aura.rs",
        "drain_aura_cancels",
        1392,
    ),
    (
        "take_trade_accept_sends",
        "ui_trade/mod.rs",
        "drain_trade",
        1392,
    ),
    ("take_trade_begin", "ui_trade/mod.rs", "drain_trade", 1392),
    ("take_trade_cancel", "ui_trade/mod.rs", "drain_trade", 1392),
    ("take_trade_close", "ui_trade/mod.rs", "drain_trade", 1392),
    (
        "take_trade_enchant_targets",
        "spell/targeting/item.rs",
        "commit_item_cast_on_pick",
        1392,
    ),
    (
        "take_trade_initiates",
        "ui_trade/mod.rs",
        "drain_trade",
        1392,
    ),
    (
        "take_trade_item_sends",
        "ui_trade/mod.rs",
        "drain_trade",
        1392,
    ),
    (
        "take_trade_money_sends",
        "ui_trade/mod.rs",
        "drain_trade",
        1392,
    ),
];

/// Accessors the engine drains that hold no verb's request: (accessor, the reader's file, the
/// reader, why it is no queue between Lua and the engine). Sorted.
const NOT_REQUESTS: &[(&str, &str, &str, &str)] = &[
    (
        "dispatch_script_errors_to_handler",
        "ui_script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the script errors raised outside a protected call (a file that failed to compile or run at load), handed to the error handler",
    ),
    (
        "fontstrings_needing_measure",
        "ui_script/extract/mod.rs",
        "measure_fontstrings",
        "no request: the FontStrings whose cached size a text write left stale. A metric read measures inside its call through the installed measurer, as 12340's GetStringWidth (0x48de90) measures at 0x48debe once the string's cached width is unset (0x483e80, extent at 0x483f1b); the host pass sizes what no read asked for before the frame's resolve",
    ),
    (
        "run_glue_scan_tick",
        "ui_script/glue_mgr.rs",
        "drive_glue_mgr",
        "no request: the Scan.dll check's end, which 12340 polls from the glue idle's state-14 arm (0x4db994, finished at 0x4db9a8) once the verb started the scan's thread (0x4e5e5d)",
    ),
    (
        "take_addon_enable_rows",
        "ui_script/addons.rs",
        "save_enable_state",
        "the AddOns.txt rows a verb changed, read once at the UI shutdown, where 12340 writes the file (0x528f00)",
    ),
    (
        "take_calendar",
        "ui_script/lifecycle.rs",
        "run_pending_reload",
        "no request: the calendar state carried across the reload into the next VM",
    ),
    (
        "take_currency_folds",
        "ui_script/lifecycle.rs",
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
        "ui_script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the script errors, for the log",
    ),
    (
        "take_load_log_writes",
        "ui_script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the load log's lines, for its file",
    ),
    (
        "take_macros_dirty",
        "ui_macro/mod.rs",
        "save_to_account_data",
        "the macro cache's changed flag, read once at the UI shutdown's account data save (0x528f00)",
    ),
    (
        "take_player_login_armed",
        "ui_script/lifecycle.rs",
        "fire_armed_player_login",
        "no request: the UI load's own one-shot PLAYER_LOGIN latch (0x528193), read when the load ends",
    ),
    (
        "take_taint_log_events",
        "ui_script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the taint log's lines, for its file",
    ),
    (
        "take_warnings",
        "ui_script/extract/mod.rs",
        "tick_lent",
        "a diagnostic: the loader's warnings, for the log",
    ),
    (
        "tick_anchored",
        "ui_script/extract/mod.rs",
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
fn production_files(root: &Path) -> Vec<(PathBuf, String)> {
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
            let text = super::raise_census_tests::production(&text);
            (f, text)
        })
        .collect()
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
/// `mem::take`/`mem::replace` beside `model_mut()`); free, a `pub fn take_*` or
/// `drain_*`, and `apply_at_entry`, which applies the script calls left waiting.
fn drains_in(text: &str) -> BTreeSet<String> {
    let item = regex::Regex::new(r"(?m)^( *)pub(?:\([a-z]+\))? fn (\w+)").expect("a valid pattern");
    let free = regex::Regex::new(r"(?m)^pub fn (take_\w+|drain_\w+|apply_at_entry)\b")
        .expect("a valid pattern");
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
        let drains = ["drain_field!(", "drain_option!(", "drain_set!("]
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

pub fn apply_at_entry(lua: &Lua) {}

#[cfg(not(any(test, feature = \"fixtures\")))]
pub fn take_player_build(lua: &Lua) {}
";
    let found: Vec<String> = drains_in(text).into_iter().collect();
    assert_eq!(
        found,
        [
            "apply_at_entry",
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
    for &(name, file, reader, _) in REQUESTS {
        assert!(
            listed.insert(name, (file, reader)).is_none(),
            "{name} listed twice"
        );
    }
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
                "    (\"{name}\", \"{}\", \"{}\", <owner or why>),\n",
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
    let sorted = |names: Vec<&str>| names.windows(2).all(|w| w[0] < w[1]);
    assert!(
        sorted(REQUESTS.iter().map(|r| r.0).collect()),
        "REQUESTS is sorted"
    );
    assert!(
        sorted(NOT_REQUESTS.iter().map(|r| r.0).collect()),
        "NOT_REQUESTS is sorted"
    );
}
