//! The loop's rule and slot census, the idle list, and the frame map `scripts/genmap.sh` prints.

use std::collections::{BTreeSet, HashMap};

use bevy::ecs::schedule::graph::Direction;
use bevy::ecs::schedule::{InternedSystemSet, NodeId, ScheduleLabel, SystemKey};

use super::*;

/// Every slot a system can sit in, in run order; `Idle` and `Paint` only through their steps.
fn slots() -> Vec<(&'static str, InternedSystemSet)> {
    vec![
        ("Timers", GameLoop::Timers.intern()),
        ("Input", GameLoop::Input.intern()),
        ("Net", GameLoop::Net.intern()),
        ("Posted", GameLoop::Posted.intern()),
        ("Idle/Movement", IdleStep::Movement.intern()),
        ("Idle/Handlers", IdleStep::Handlers.intern()),
        ("Paint/LayerUpdate", PaintStep::LayerUpdate.intern()),
        ("Paint/WorldUpdate", PaintStep::WorldUpdate.intern()),
        ("Paint/Render", PaintStep::Render.intern()),
        ("Paint/Present", PaintStep::Present.intern()),
    ]
}

/// The two slots that only hold steps.
fn parents() -> [InternedSystemSet; 2] {
    [GameLoop::Idle.intern(), GameLoop::Paint.intern()]
}

/// One schedule's graph, read for the rule: each node's slot, each declared order, and the names.
struct Frame {
    /// The slot of each node that has one: a system or set under a slot, a slot itself, or a
    /// system's type set, which stands for its system.
    slot: HashMap<NodeId, &'static str>,
    /// Nodes under a parent slot but in none of its steps, or under two slots.
    misplaced: Vec<String>,
    /// Every declared `a` before `b`, between graph nodes.
    edges: Vec<(NodeId, NodeId)>,
    /// The slot sets' own nodes.
    slot_nodes: BTreeSet<NodeId>,
    names: HashMap<NodeId, String>,
    /// The systems in run order, once built.
    order: Vec<SystemKey>,
}

/// Read `label`'s graph off `app`, then build it for the run order.
fn frame(app: &mut App, label: impl ScheduleLabel) -> Frame {
    let label = label.intern();
    app.world_mut().schedule_scope(label, |world, schedule| {
        let graph = schedule.graph();
        let slot_sets = slots();
        let mut slot_nodes = BTreeSet::new();
        let mut slot_of_set: HashMap<NodeId, &'static str> = HashMap::new();
        for (name, set) in &slot_sets {
            if let Some(key) = graph.system_sets.get_key(*set) {
                slot_nodes.insert(NodeId::Set(key));
                slot_of_set.insert(NodeId::Set(key), name);
            }
        }
        let parent_nodes: Vec<NodeId> = parents()
            .iter()
            .filter_map(|p| graph.system_sets.get_key(*p).map(NodeId::Set))
            .collect();
        slot_nodes.extend(parent_nodes.iter().copied());
        let mut names = HashMap::new();
        for (key, system, _) in graph.systems.iter() {
            names.insert(NodeId::System(key), system.name().to_string());
        }
        for (key, set, _) in graph.system_sets.iter() {
            names.insert(NodeId::Set(key), format!("{set:?}"));
        }
        let hierarchy = graph.hierarchy().graph();
        let mut nodes: Vec<NodeId> = graph
            .systems
            .iter()
            .map(|(k, _, _)| NodeId::System(k))
            .collect();
        nodes.extend(graph.system_sets.iter().map(|(k, _, _)| NodeId::Set(k)));
        let mut slot = HashMap::new();
        let mut misplaced = Vec::new();
        for &node in &nodes {
            let mut found = BTreeSet::new();
            let mut under_parent = false;
            let mut stack = vec![node];
            let mut seen = BTreeSet::new();
            while let Some(n) = stack.pop() {
                if !seen.insert(n) {
                    continue;
                }
                if let Some(s) = slot_of_set.get(&n) {
                    found.insert(*s);
                }
                if parent_nodes.contains(&n) {
                    under_parent = true;
                }
                stack.extend(hierarchy.neighbors_directed(n, Direction::Incoming));
            }
            match found.len() {
                0 if under_parent && !parent_nodes.contains(&node) => misplaced.push(format!(
                    "{}: in a parent slot but in none of its steps",
                    names[&node]
                )),
                0 => {}
                1 => {
                    slot.insert(node, *found.iter().next().unwrap());
                }
                _ => misplaced.push(format!(
                    "{}: in {} slots: {found:?}",
                    names[&node],
                    found.len()
                )),
            }
        }
        // A system's type set stands for its system.
        for (key, set, _) in graph.system_sets.iter() {
            let node = NodeId::Set(key);
            if slot.contains_key(&node) || !set.system_type().is_some() {
                continue;
            }
            let members: BTreeSet<&str> = hierarchy
                .neighbors_directed(node, Direction::Outgoing)
                .filter_map(|m| slot.get(&m).copied())
                .collect();
            if members.len() == 1 {
                slot.insert(node, members.into_iter().next().unwrap());
            }
        }
        let edges = graph.dependency().graph().all_edges().collect();
        let mut settings = schedule.get_build_settings();
        settings.auto_insert_apply_deferred = false;
        schedule.set_build_settings(settings);
        if let Err(e) = schedule.initialize(world) {
            panic!(
                "the schedule builds: {}",
                e.to_string(schedule.graph(), world)
            );
        }
        let order = schedule
            .systems()
            .expect("initialized")
            .map(|(k, _)| k)
            .collect();
        Frame {
            slot,
            misplaced,
            edges,
            slot_nodes,
            names,
            order,
        }
    })
}

/// The rule: every declared order between two slotted nodes stays inside one slot, but for the
/// slots' own chain, which only this file declares.
fn cross_slot_orders(f: &Frame) -> Vec<String> {
    let mut out: Vec<String> = f
        .edges
        .iter()
        .filter_map(|(a, b)| {
            let (sa, sb) = (f.slot.get(a)?, f.slot.get(b)?);
            if sa == sb || (f.slot_nodes.contains(a) && f.slot_nodes.contains(b)) {
                return None;
            }
            Some(format!(
                "{} [{sa}] before {} [{sb}]",
                f.names[a], f.names[b]
            ))
        })
        .collect();
    out.extend(f.misplaced.iter().cloned());
    out.sort();
    out.dedup();
    out
}

/// The slot census: systems placed by this file or moved into a slot, by a suffix of their name,
/// and the slot each must be in. Each later PR adds the systems it slots.
const SLOTTED: &[(&str, &str)] = &[
    ("::game_loop::run_timers", "Timers"),
    ("::ui_chat::idle::stamp_input", "Input"),
    ("::ui_chat::language::load_language_words", "Input"),
    ("::ui_script::input::feed_ui_input", "Input"),
    ("::bindings::latch_and_dispatch", "Input"),
    ("::player::camera::latch_world_mouse", "Input"),
    ("::pet_stop_on_old_target_clear", "Input"),
    ("::player::camera::send_world_right_press", "Input"),
    (
        "::spell::targeting::cancel_targeting_on_right_press",
        "Input",
    ),
    ("::ui_merchant::end_repair_mode_on_right_press", "Input"),
    ("::target::click::act_on_right_click", "Input"),
    ("::net::apply::apply_net_updates", "Net"),
    ("::char_select::publish_world_live", "Net"),
    ("::char_select::apply_roster_policy", "Net"),
    ("::swing_refusal::show_swing_refusal", "Net"),
    ("::ui_action::ranks::normalize_action_ranks", "Net"),
    ("::spell::mods::track_class_family", "Net"),
    ("::spell::mods::track_cost_inputs", "Net"),
    ("::swing_refusal::apply_swing_refusals", "Net"),
    ("::spell::group_relation::publish_group_roster", "Net"),
    ("::query_statuses", "Net"),
    ("::sound::engine::restart_on_lost_device", "Net"),
    ("::player::controller::control", "Idle/Movement"),
    ("::transport::tick_transports", "Idle/Movement"),
    ("::bindings::clear_binding_edges", "Idle/Movement"),
    ("::player::camera::end_world_mouse_edges", "Idle/Movement"),
    ("::game_loop::run_idle", "Idle/Handlers"),
    ("::ui_script::extract::tick_script", "Paint/LayerUpdate"),
    ("::ui_world_map::feed_world_map", "Paint/LayerUpdate"),
    ("::ui_world_map::dev_map_jump", "Paint/LayerUpdate"),
    ("::screenshot::ask_for_captures", "Paint/LayerUpdate"),
    ("::cvars::fire_cvar_changes", "Paint/LayerUpdate"),
    ("::queries::update_current_area", "Paint/WorldUpdate"),
    (
        "::player::camera_view::drain_view_requests",
        "Paint/WorldUpdate",
    ),
    ("::player::controller::seat", "Paint/WorldUpdate"),
    ("::camera_shake::apply_camera_shake", "Paint/WorldUpdate"),
    ("::cinematic::drive", "Paint/WorldUpdate"),
    ("::cinematic::drive_letterbox", "Paint/WorldUpdate"),
    ("::view::publish_camera_pose", "Paint/WorldUpdate"),
    ("::ui_script::record_frame_time", "Paint/WorldUpdate"),
    ("::ui_notices::world_state_ui_timers", "Paint/WorldUpdate"),
    (
        "::creature_anim::impact::route_swing_impacts",
        "Paint/WorldUpdate",
    ),
    (
        "::vehicle::shot::send_trajectory_casts",
        "Paint/WorldUpdate",
    ),
    ("::vplates::drive_vplates", "Paint/Render"),
    ("::ui_models::sync_tiles", "Paint/Render"),
    ("::ui_script::extract::paint_script", "Paint/Render"),
    ("::ui_pet_doll::sync_pet_booth", "Paint/Render"),
    ("::ui_companion::sync_companion_booth", "Paint/Render"),
    ("::ui_char::sync_char_booth", "Paint/Render"),
    ("::ui_tabard::sync_tabard_booth", "Paint/Render"),
    ("::ui_dressup::sync_dressup_booth", "Paint/Render"),
    ("::area::feed_zone_events", "Paint/Render"),
    ("::cinematic::feed_ui", "Paint/Render"),
    // The glue pane's scene, read behind the layer update's Lua (`0x495823`) for the render's draw (`0x495410`).
    (
        "::ui_script::glue_scene::feed_stock_glue_preview",
        "Paint/Render",
    ),
    (
        "::ui_chat::channels::end_session_channels_on_disconnect",
        "Paint/Render",
    ),
    ("::sound::zone::lua_music", "Paint/Render"),
    ("::sound::interior::resolve_interior", "Paint/Render"),
    ("::go_anim::close_go_lid", "Paint/Render"),
];

/// The idle handlers' work, by a suffix of each system's name.
const IDLE_WORK: &[(&str, IdleHandler)] = &[
    ("::ui_script::glue_mgr::drive_glue_mgr", IdleHandler::Glue),
    ("::ui_script::lifecycle::send_owed_login", IdleHandler::Glue),
    (
        "::ui_script::lifecycle::run_pending_entry_load",
        IdleHandler::Glue,
    ),
    ("::minimap::tick_game_clock", IdleHandler::Client),
    (
        "::ui_script::lifecycle::run_pending_reload",
        IdleHandler::Ui,
    ),
    ("::ui_rune::tick_runes", IdleHandler::Ui),
    ("::ui_macro::bind::update_dynamic", IdleHandler::Ui),
    ("::ui_script::live::flush_unique_signals", IdleHandler::Ui),
    ("::ui_chat::idle::idle_handler", IdleHandler::Ui),
];

/// The world frame's own update ([`WorldFrameWork`], run in its walk slot inside the tick), in its
/// order (`0x4fa0c8`, `0x4fa1e5`, `0x4fa13a`, `0x4fa314`, `0x4fa329`, `0x4fa34a`, `0x4fa34f`, `0x4fa354`,
/// `0x4fa360`), by a suffix of each system's name.
const WORLD_FRAME_WORK: &[&str] = &[
    "::spell::targeting::pick::publish_unit_pick",
    "::target::hover::pick_focus_frame_unit",
    "::target::hover::update_pick_occlusion",
    "::target::hover::update_hover",
    "::target::cursor_mode::classify_cursor",
    "::spell::targeting::cursor::drive_targeting_cursor",
    "::target::reticle::update_reticle",
    "::cursor::write_world_cursor",
    "::ui_tooltip::drive_mouseover_tooltip",
    "::ui_session::update_interact_target",
    "::death::resolve_corpse_position",
    "::death::update_corpse_distance",
    "::ui_dialog_verbs::poll_area_spirit_healer",
    "::ui_mail::update_pending_mail",
];

/// Each listed system's slot, or what is wrong with it.
fn census(f: &Frame, rows: &[(&str, &str)]) -> Vec<String> {
    rows.iter()
        .filter_map(|(suffix, want)| {
            let hits: Vec<&NodeId> = f
                .names
                .iter()
                .filter(|(n, name)| matches!(n, NodeId::System(_)) && name.ends_with(suffix))
                .map(|(n, _)| n)
                .collect();
            match hits.as_slice() {
                [one] => match f.slot.get(one) {
                    Some(got) if got == want => None,
                    got => Some(format!("{suffix}: in {got:?}, the census says {want}")),
                },
                _ => Some(format!("{suffix}: {} systems by that name", hits.len())),
            }
        })
        .collect()
}

/// Does the build carry type names (`bevy/debug`, with the `dev` feature)?
fn named(f: &Frame) -> bool {
    f.names.values().any(|n| n.contains("::"))
}

#[test]
fn no_order_crosses_a_slot_outside_the_loop_page() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let bad = cross_slot_orders(&f);
    assert!(
        bad.is_empty(),
        "{} orders cross a slot outside `game_loop.rs`; order inside the slot, or move the system \
         to the slot whose work it does:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

#[test]
fn every_listed_system_is_in_its_slot() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let bad = census(&f, SLOTTED);
    assert!(bad.is_empty(), "the slot census:\n  {}", bad.join("\n  "));
    let world_frame = frame(&mut app, WorldFrameWork);
    for suffix in WORLD_FRAME_WORK {
        assert!(
            world_frame
                .names
                .iter()
                .any(|(n, name)| matches!(n, NodeId::System(_)) && name.ends_with(suffix)),
            "{suffix} runs in the world frame's work"
        );
    }
    // A schedule's graph gives up its systems when it builds: read each handler's once.
    let mut work: HashMap<IdleHandler, Frame> = HashMap::new();
    for (suffix, handler) in IDLE_WORK {
        let f = work
            .entry(*handler)
            .or_insert_with(|| frame(&mut app, IdleWork(*handler)));
        assert!(
            f.names
                .iter()
                .any(|(n, name)| matches!(n, NodeId::System(_)) && name.ends_with(suffix)),
            "{suffix} runs in {handler:?}'s idle work"
        );
    }
}

/// The world frame's own update runs in its order inside [`WorldFrameWork`], and only there: no
/// system of it is left in `Update`, where it would run ahead of or behind the walk's slot.
#[test]
fn the_world_frames_work_runs_in_its_order_in_its_own_schedule() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let update = frame(&mut app, Update);
    if !named(&update) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    for suffix in WORLD_FRAME_WORK {
        assert!(
            !update.names.values().any(|n| n.ends_with(suffix)),
            "{suffix} runs in the world frame's walk slot, not in Update"
        );
    }
    let f = frame(&mut app, WorldFrameWork);
    let at = |suffix: &str| -> usize {
        let hits: Vec<usize> = f
            .order
            .iter()
            .enumerate()
            .filter(|(_, k)| f.names[&NodeId::System(**k)].ends_with(suffix))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "one `…{suffix}` in the world frame's work");
        hits[0]
    };
    let order: Vec<usize> = WORLD_FRAME_WORK.iter().map(|s| at(s)).collect();
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "the world frame's work runs in its order: {:?}",
        WORLD_FRAME_WORK.iter().zip(&order).collect::<Vec<_>>()
    );
}

/// A model pane draws in the frame's UI render (`0x495410` -> `0x960240` -> `0x95fc30`), the
/// model its `SetModel` made in that frame (`0x95f9c2`): the tile pass runs behind the paint's
/// walk, which publishes the panes' requests, and ahead of the composite of its cells.
#[test]
fn the_model_tiles_draw_behind_the_paints_walk() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |suffix: &str| -> usize {
        let hits: Vec<usize> = f
            .order
            .iter()
            .enumerate()
            .filter(|(_, k)| f.names[&NodeId::System(**k)].ends_with(suffix))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "one `…{suffix}` in Update");
        hits[0]
    };
    let (walk, tiles, composite) = (
        at("::ui_script::extract::paint_script"),
        at("::ui_models::sync_tiles"),
        at("::ui_models::compose_tiles"),
    );
    assert!(
        walk < tiles && tiles < composite,
        "paint_script {walk}, sync_tiles {tiles}, compose_tiles {composite}"
    );
}

/// The tick's walk runs the world frame's work in the world frame's slot, after its `OnUpdate`
/// (`0x4fa052` -> `0x490770`, then `0x4fa057` onward), with the `World` lent: a hooked
/// `WorldFrame` `OnUpdate` runs before the hit test, and a child of the world frame after it.
#[test]
fn the_world_frames_on_update_runs_before_its_work() {
    use benilla_ui::script::UiScript;
    let mut app = fixture_app(|app| {
        app.init_resource::<crate::player::CameraControl>();
        app.add_systems(WorldFrameWork, |world: &mut World| {
            crate::ui_script::safe_world::lend(world, |s| {
                s.run("table.insert(LOG, 'hit test')").unwrap();
            });
        });
    });
    let mut script = UiScript::new().unwrap();
    script.set_screen_size(1024.0, 768.0);
    script
        .run(
            r#"LOG = {}
            WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()
            WorldFrame:HookScript("OnUpdate", function() table.insert(LOG, "WorldFrame") end)
            local plate = CreateFrame("Frame", nil, WorldFrame)
            plate:SetScript("OnUpdate", function() table.insert(LOG, "child") end)"#,
        )
        .unwrap();
    script.resolve();
    app.world_mut().insert_non_send_resource(script);
    app.add_systems(
        Update,
        (|world: &mut World| {
            crate::ui_script::safe_world::lend(world, |s| s.tick(0.01));
        })
        .in_set(PaintStep::LayerUpdate),
    );
    app.update();
    let log = app
        .world()
        .non_send_resource::<UiScript>()
        .eval::<String>("return table.concat(LOG, ', ')")
        .unwrap();
    assert_eq!(log, "WorldFrame, hit test, child");
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Early;
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Late;

fn fixture_a() {}
fn fixture_b() {}

/// A bare app with the loop's slots, and `fixture` on top.
fn fixture_app(fixture: impl FnOnce(&mut App)) -> App {
    let mut app = App::new();
    app.add_plugins(GameLoopPlugin);
    fixture(&mut app);
    app
}

#[test]
fn the_rule_fails_an_order_across_slots_declared_by_a_plugin() {
    // A system order, consistent with the loop yet across it.
    let mut app = fixture_app(|app| {
        app.add_systems(
            Update,
            (
                fixture_a.in_set(GameLoop::Input),
                fixture_b.in_set(PaintStep::Render).after(fixture_a),
            ),
        );
    });
    let bad = cross_slot_orders(&frame(&mut app, Update));
    assert!(
        bad.iter()
            .any(|b| b.contains("fixture_a") && b.contains("[Input] before")),
        "{bad:?}"
    );
    // A top-level set order a plugin declares between two slotted sets.
    let mut app = fixture_app(|app| {
        app.configure_sets(
            Update,
            (Early.in_set(GameLoop::Net), Late.in_set(IdleStep::Movement)),
        )
        .configure_sets(Update, Early.before(Late))
        .add_systems(Update, (fixture_a.in_set(Early), fixture_b.in_set(Late)));
    });
    let bad = cross_slot_orders(&frame(&mut app, Update));
    assert!(
        bad.iter().any(|b| b.starts_with("Early [Net] before Late")),
        "{bad:?}"
    );
    // A system in a parent slot but in none of its steps.
    let mut app = fixture_app(|app| {
        app.add_systems(Update, fixture_a.in_set(GameLoop::Paint));
    });
    let bad = cross_slot_orders(&frame(&mut app, Update));
    assert_eq!(bad.len(), 1, "{bad:?}");
    // Inside one slot, any order is the plugin's own.
    let mut app = fixture_app(|app| {
        app.add_systems(
            Update,
            (fixture_a, fixture_b.after(fixture_a)).in_set(PaintStep::WorldUpdate),
        );
    });
    assert_eq!(
        cross_slot_orders(&frame(&mut app, Update)),
        Vec::<String>::new()
    );
}

#[test]
fn the_census_fails_a_listed_system_out_of_its_slot() {
    let mut app = fixture_app(|app| {
        app.add_systems(Update, fixture_a.in_set(GameLoop::Net));
    });
    let f = frame(&mut app, Update);
    assert!(census(&f, &[("::fixture_a", "Net")]).is_empty());
    assert_eq!(census(&f, &[("::fixture_a", "Input")]).len(), 1);
    assert_eq!(
        census(&f, &[("::fixture_b", "Input")]).len(),
        1,
        "an unscheduled row fails"
    );
}

/// Only this file puts a set into a slot or orders the slots: no other source names them in a
/// `configure_sets` call.
#[test]
fn only_the_loop_page_configures_the_slots() {
    let mut offenders = Vec::new();
    for file in crate::test_support::rust_files(&crate::test_support::src_dir()) {
        let rel = crate::test_support::rel_path(&file);
        if rel.starts_with("game_loop") {
            continue;
        }
        let text = std::fs::read_to_string(&file).expect("readable source");
        if configures_a_slot(&text) {
            offenders.push(rel);
        }
    }
    assert!(
        offenders.is_empty(),
        "slots configured outside `game_loop.rs`: {offenders:?}"
    );
    assert!(configures_a_slot(
        "app.configure_sets(Update, Foo.in_set(GameLoop::Net));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(\n    Update,\n    (A, B).chain().in_set(crate::game_loop::PaintStep::Render),\n);"
    ));
    assert!(!configures_a_slot(
        "app.add_systems(Update, x.in_set(GameLoop::Net));"
    ));
}

/// Whether a `configure_sets(...)` call in `text` names a slot.
fn configures_a_slot(text: &str) -> bool {
    text.match_indices("configure_sets(").any(|(at, _)| {
        let mut depth = 0usize;
        let call: String = text[at + "configure_sets".len()..]
            .chars()
            .take_while(|c| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                depth > 0
            })
            .collect();
        ["GameLoop::", "IdleStep::", "PaintStep::"]
            .iter()
            .any(|s| call.contains(s))
    })
}

#[test]
fn a_new_entry_runs_ahead_of_equal_priorities() {
    use IdleHandler::{AutoCombat, Client, Glue, Ui};
    let mut list = IdleList::default();
    // The glue init at process start (`0x4dbb27`).
    list.register(Glue);
    // A fresh login: the UI init registers the UI idle, then the world entry the client idle
    // (`0x4055f6` before `0x40566e`), both in front of the glue idle.
    list.register(Ui);
    list.register(Client);
    assert_eq!(list.order(), [Client, Ui, Glue]);
    // A `/reload`: the UI shutdown and init inside the UI idle (`0x52b03e`, `0x52b043`).
    list.unregister(Ui);
    list.register(Ui);
    assert_eq!(list.order(), [Ui, Client, Glue]);
    // The auto-ranged combat-mode enter: auto-combat runs first while it exists (`0x6e4b3a`,
    // `0x6e16e5`).
    list.register(AutoCombat);
    assert_eq!(list.order(), [AutoCombat, Ui, Client, Glue]);
    list.unregister(AutoCombat);
    assert_eq!(list.order(), [Ui, Client, Glue]);
}

#[derive(Resource, Default)]
struct Ran(Vec<&'static str>, bool);

#[test]
fn the_walk_runs_an_entry_registered_ahead_of_it_and_skips_one_removed() {
    let mut app = fixture_app(|app| {
        app.init_resource::<Ran>();
        // The UI idle reloads once: its shutdown and init re-register it ahead of the walk, and
        // auto-combat leaves while the walk has not reached it.
        app.add_systems(IdleWork(IdleHandler::Ui), |world: &mut World| {
            world.resource_mut::<Ran>().0.push("ui");
            if !std::mem::replace(&mut world.resource_mut::<Ran>().1, true) {
                unregister_idle(world, IdleHandler::Ui);
                register_idle(world, IdleHandler::Ui);
                unregister_idle(world, IdleHandler::AutoCombat);
            }
        });
        app.add_systems(IdleWork(IdleHandler::Client), |mut ran: ResMut<Ran>| {
            ran.0.push("client");
        });
        app.add_systems(IdleWork(IdleHandler::AutoCombat), |mut ran: ResMut<Ran>| {
            ran.0.push("combat");
        });
    });
    {
        let mut list = app.world_mut().resource_mut::<IdleList>();
        list.register(IdleHandler::AutoCombat);
        list.register(IdleHandler::Client);
        list.register(IdleHandler::Ui);
    }
    // Ui, Client, AutoCombat, Glue: the re-registered UI idle runs again behind the marker
    // (`0x480ad0`).
    app.update();
    assert_eq!(app.world().resource::<Ran>().0, ["ui", "ui", "client"]);
    assert_eq!(
        app.world().resource::<IdleList>().order(),
        [IdleHandler::Ui, IdleHandler::Client, IdleHandler::Glue]
    );
    app.update();
    assert_eq!(app.world().resource::<Ran>().0[3..], ["ui", "client"]);
}

/// The UI idle's reload ends its call (`0x52b052`): the rest of it runs once, from the entry the
/// reload re-registers, never in the call that reloaded; a call that does not reload runs it.
#[test]
fn a_reload_ends_the_ui_idles_call() {
    #[derive(Resource, Default)]
    struct Calls {
        pending: bool,
        log: Vec<&'static str>,
    }
    let mut app = fixture_app(|app| {
        app.init_resource::<Calls>();
        app.add_systems(
            IdleWork(IdleHandler::Ui),
            (
                (|world: &mut World| {
                    world.resource_mut::<UiIdleReloaded>().0 = false;
                    if std::mem::take(&mut world.resource_mut::<Calls>().pending) {
                        world.resource_mut::<Calls>().log.push("reload");
                        unregister_idle(world, IdleHandler::Ui);
                        register_idle(world, IdleHandler::Ui);
                        world.resource_mut::<UiIdleReloaded>().0 = true;
                    }
                })
                .in_set(UiIdleStep::Reload),
                (|mut calls: ResMut<Calls>| calls.log.push("rest")).in_set(UiIdleStep::Rest),
            ),
        );
    });
    // A second reload: the UI idle runs first, so its re-registered entry lands behind the marker.
    {
        let mut list = app.world_mut().resource_mut::<IdleList>();
        list.register(IdleHandler::Ui);
    }
    app.world_mut().resource_mut::<Calls>().pending = true;
    app.update();
    assert_eq!(app.world().resource::<Calls>().log, ["reload", "rest"]);
    app.update();
    assert_eq!(app.world().resource::<Calls>().log[2..], ["rest"]);
    // A first reload after a login: the entry lands ahead of the marker, so the frame runs no rest.
    {
        let mut list = app.world_mut().resource_mut::<IdleList>();
        list.register(IdleHandler::Client);
    }
    let len = app.world().resource::<Calls>().log.len();
    app.world_mut().resource_mut::<Calls>().pending = true;
    app.update();
    assert_eq!(app.world().resource::<Calls>().log[len..], ["reload"]);
}

/// The frame map `scripts/genmap.sh` puts in `docs/MAP.md`: every slot with its systems in run
/// order, the idle handlers' work, and the list's order after a fresh login and a `/reload`.
/// Written when `BENILLA_FRAME_MAP` names a file.
#[test]
fn frame_map() {
    let Some(path) = std::env::var_os("BENILLA_FRAME_MAP") else {
        return;
    };
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let f = frame(&mut app, Update);
    let short = |name: &str| {
        name.strip_prefix("benilla_app::")
            .or_else(|| name.strip_prefix("benilla_world::"))
            .unwrap_or(name)
            .to_string()
    };
    let world_frame = {
        let w = frame(&mut app, WorldFrameWork);
        let work: Vec<String> = w
            .order
            .iter()
            .map(|k| format!("`{}`", short(&w.names[&NodeId::System(*k)])))
            .collect();
        format!(
            "  - the world frame's work, in the walk's world frame slot after its `OnUpdate`: {}\n",
            work.join(", ")
        )
    };
    let mut out = String::new();
    let mut unslotted = Vec::new();
    for (slot, _) in slots() {
        out.push_str(&format!("### {slot}\n\n"));
        let mut any = false;
        for key in &f.order {
            let node = NodeId::System(*key);
            if f.slot.get(&node) == Some(&slot) {
                out.push_str(&format!("- `{}`\n", short(&f.names[&node])));
                if f.names[&node].ends_with("::extract::tick_script") {
                    out.push_str(&world_frame);
                }
                any = true;
            }
        }
        if !any {
            out.push_str("- (no system)\n");
        }
        if slot == "Idle/Handlers" {
            for handler in IdleHandler::ALL {
                let w = frame(&mut app, IdleWork(handler));
                let work: Vec<String> = w
                    .order
                    .iter()
                    .map(|k| format!("`{}`", short(&w.names[&NodeId::System(*k)])))
                    .collect();
                out.push_str(&format!(
                    "  - {handler:?}: {}\n",
                    if work.is_empty() {
                        "(no system)".to_string()
                    } else {
                        work.join(", ")
                    }
                ));
            }
            let mut list = IdleList::default();
            list.register(IdleHandler::Glue);
            out.push_str(&format!("  - at process start: {:?}\n", list.order()));
            list.register(IdleHandler::Ui);
            list.register(IdleHandler::Client);
            out.push_str(&format!("  - after a fresh login: {:?}\n", list.order()));
            list.unregister(IdleHandler::Ui);
            list.register(IdleHandler::Ui);
            out.push_str(&format!("  - after a `/reload`: {:?}\n", list.order()));
            list.register(IdleHandler::AutoCombat);
            out.push_str(&format!(
                "  - with auto-combat registered (the auto-ranged enter, #671): {:?}\n",
                list.order()
            ));
        }
        out.push('\n');
    }
    for key in &f.order {
        let node = NodeId::System(*key);
        if !f.slot.contains_key(&node) {
            unslotted.push(short(&f.names[&node]));
        }
    }
    unslotted.sort();
    out.push_str(&format!(
        "### Not slotted yet ({}, #1368's bulk slotting)\n\n{}\n",
        unslotted.len(),
        unslotted
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    std::fs::write(path, out).expect("the frame map is written");
}
