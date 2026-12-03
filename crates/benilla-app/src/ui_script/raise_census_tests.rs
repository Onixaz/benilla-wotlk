//! The raise queue's census: every system that raises in turn ([`super::raises::InTurn`]) and every
//! raise step that fires what they queued. The lists only fall; at zero the queue, its steps and
//! the VM's turn state are deleted, and only 12340's unique signals (`0x615020`/`0x614760`) remain.

use crate::test_support::{fn_items, rel_path, rust_files, src_dir};

/// The holders that raise in turn: (file, item, the issue that takes it off the queue). A new one
/// fails; one gone is struck from here. `scripts/census-owners.sh` fails while an owner is closed.
const ON_THE_QUEUE: &[(&str, &str, u32)] = &[
    ("area.rs", "feed_zone_events", 1392),
    ("bindings.rs", "drain_binding_requests", 1392),
    ("bindings.rs", "sync_dispatch", 1392),
    ("cinematic.rs", "feed_ui", 1392),
    ("cinematic.rs", "send_opening_cinematic", 1392),
    ("cvars/mod.rs", "sync_cvars", 1392),
    ("death/mod.rs", "update_corpse_distance", 1392),
    ("hover_log.rs", "record", 1392),
    ("player/camera.rs", "latch_world_mouse", 1392),
    ("player/camera_view.rs", "drain_view_requests", 1392),
    ("probe_shield.rs", "drive_shield", 1392),
    ("sound/ui.rs", "drain_restart_request", 1392),
    ("sound/ui.rs", "drain_ui_sounds", 1392),
    ("sound/ui.rs", "feed_drivers", 1392),
    ("sound/ui.rs", "play_item_gesture_sounds", 1392),
    ("sound/zone.rs", "lua_music", 1392),
    ("target/click.rs", "world_right_click_payload", 1392),
    ("target/script.rs", "assist_requests", 1392),
    ("target/script.rs", "target_by_name_requests", 1392),
    ("ui_action/cast_refusal.rs", "show_refusal_now", 1392),
    ("ui_action/equipment_sets.rs", "drain_equipment_sets", 1392),
    ("ui_action/errors.rs", "show_line_now", 1392),
    ("ui_action/feed.rs", "feed_actions", 1369),
    ("ui_arena_team.rs", "drain_arena_teams", 1392),
    ("ui_aura.rs", "drain_aura_cancels", 1392),
    ("ui_battlefield.rs", "drain_battlefield", 1392),
    ("ui_companion.rs", "drain_companions", 1392),
    ("ui_companion.rs", "feed_companion_booth", 1392),
    ("ui_duel.rs", "drain_duel", 1392),
    ("ui_guild_bank/mod.rs", "drain_guild_bank", 1392),
    ("ui_honor.rs", "feed_pvp_name_strings", 1392),
    ("ui_models/mod.rs", "sync_tiles", 1392),
    ("ui_pet/menu.rs", "drain_pet_menu", 1392),
    ("ui_pet/unit.rs", "feed_pet_unit", 1289),
    ("ui_pet/unit.rs", "push_pet_token_system", 1289),
    ("ui_pet_doll.rs", "feed_pet_doll", 1289),
    ("ui_pet_doll.rs", "sync_pet_booth", 1392),
    ("ui_quest/lines.rs", "accept_line", 1392),
    ("ui_quest/lines.rs", "turn_in_lines", 1392),
    ("ui_quest/mod.rs", "read_trivial_tracking", 1392),
    ("ui_quest_log.rs", "drain_quest_log_abandons", 1392),
    ("ui_quest_log.rs", "drain_quest_log_pushes", 1392),
    ("ui_quest_log/progress.rs", "announce_notices", 1392),
    (
        "ui_quest_log/progress.rs",
        "drain_quest_progress_sends",
        1392,
    ),
    ("ui_script/glue_mgr.rs", "drive_glue_mgr", 1392),
    ("ui_script/glue_scene.rs", "feed_stock_glue_preview", 1392),
    ("ui_tooltip/mod.rs", "drive_mouseover_tooltip", 1289),
    ("ui_trade/mod.rs", "drain_trade", 1392),
    ("ui_unit.rs", "drain_action_bar_toggles", 1392),
    ("ui_unit.rs", "drain_pvp_toggles", 1392),
    ("ui_unit.rs", "drain_worn_display_toggles", 1392),
    ("ui_unit.rs", "feed_unit_reach", 1289),
    ("ui_unit.rs", "feed_units", 1289),
    ("ui_unit.rs", "push_arena_units", 1289),
    ("ui_unit.rs", "push_npc_unit", 1289),
    ("ui_unit/held.rs", "feed_chain_units", 1289),
    ("ui_world_map.rs", "dev_map_jump", 1392),
    ("ui_world_map.rs", "feed_world_map", 1392),
    ("video.rs", "drain_restart_gx", 1392),
    ("vplates.rs", "drive_vplates", 1391),
];

/// The raise steps: the five between the UI phases and each `then_fire` chain.
const RAISE_STEPS: usize = 38;

/// `source` with every inline test module cut out, to its closing brace.
pub(super) fn production(source: &str) -> String {
    let test_module =
        regex::Regex::new(r"\r?\n#\[cfg\(test\)\]\r?\n(?:#\[[^\n]*\]\r?\n)*mod \w+ \{")
            .expect("a valid pattern");
    let mut text = String::new();
    let mut from = 0;
    while let Some(m) = test_module.find_at(source, from) {
        text.push_str(&source[from..m.start()]);
        let mut depth = 0usize;
        from = source.len();
        for (i, c) in source[m.end() - 1..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => continue,
            }
            if depth == 0 {
                from = m.end() + i;
                break;
            }
        }
    }
    text.push_str(&source[from..]);
    text
}

/// Whether `params` hold the raise queue's [`super::raises::InTurn`] by value: a reference is a
/// helper's, and the script appliers' sink of the same name is another type.
fn takes_in_turn(params: &str) -> bool {
    let flat: String = params.split_whitespace().collect();
    let bytes = flat.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    flat.match_indices("InTurn").any(|(at, _)| {
        let tail = &bytes[at + "InTurn".len()..];
        if (at > 0 && word(bytes[at - 1])) || tail.first().is_some_and(|&b| word(b) || b == b'(') {
            return false;
        }
        // Back over the type's path, `a::b::`, to what precedes it.
        let mut start = at;
        while start >= 2 && &flat[start - 2..start] == "::" {
            start -= 2;
            while start > 0 && word(bytes[start - 1]) {
                start -= 1;
            }
        }
        let before = if start == 0 { b',' } else { bytes[start - 1] };
        !flat[start..at].contains("script_calls") && matches!(before, b':' | b',' | b'(' | b'<')
    })
}

/// Every system that raises in turn and every raise step is listed, and nothing listed is gone.
#[test]
fn the_raise_queue_only_shrinks() {
    let mut found = std::collections::BTreeSet::new();
    let mut steps = 0;
    for file in rust_files(&src_dir()) {
        let rel = rel_path(&file);
        if rel.ends_with("tests.rs") {
            continue;
        }
        let text = production(&std::fs::read_to_string(&file).expect("readable source"));
        if rel == "ui_script/raises.rs" {
            steps += text.matches("fire_raises.after(").count();
            continue;
        }
        steps += text.matches("raises::then_fire(").count();
        if !text.contains("InTurn") {
            continue;
        }
        for f in fn_items(&text) {
            if takes_in_turn(f.params) {
                found.insert((rel.clone(), f.name.to_string()));
            }
        }
        for (at, _) in text.match_indices("#[derive(SystemParam)]") {
            let rest = &text[at..];
            let (Some(open), Some(close)) = (rest.find('{'), rest.find("\n}")) else {
                continue;
            };
            let name = rest[..open].trim();
            let name = name.rsplit(' ').next().unwrap_or(name);
            let name = name.split('<').next().unwrap_or(name);
            if takes_in_turn(&rest[open..close]) {
                found.insert((rel.clone(), name.to_string()));
            }
        }
    }
    let listed: std::collections::BTreeSet<(String, String)> = ON_THE_QUEUE
        .iter()
        .map(|&(f, i, _)| (f.to_string(), i.to_string()))
        .collect();
    let rows: String = found
        .iter()
        .map(|(f, i)| {
            let owner = ON_THE_QUEUE
                .iter()
                .find(|&&(lf, li, _)| lf == f && li == i)
                .map_or(String::from("<owner issue>"), |&(_, _, o)| o.to_string());
            format!("    (\"{f}\", \"{i}\", {owner}),\n")
        })
        .collect();
    let new: Vec<_> = found.difference(&listed).collect();
    assert!(
        new.is_empty(),
        "new systems raise in turn; a system that raises is exclusive and fires at its step \
         (#1245): {new:?}. The tree's rows ({}):\n{rows}",
        found.len()
    );
    assert!(
        found == listed,
        "systems left the raise queue: strike them. The tree's rows ({}):\n{rows}",
        found.len()
    );
    assert!(
        steps <= RAISE_STEPS,
        "a new raise step ({steps} > {RAISE_STEPS}): a system that raises is exclusive"
    );
    assert_eq!(steps, RAISE_STEPS, "raise steps went away: lower the count");
}
