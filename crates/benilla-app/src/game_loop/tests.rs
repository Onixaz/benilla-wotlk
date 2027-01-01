//! The loop's rule and slot census, the idle list, and the frame map `scripts/genmap.sh` prints.

use std::collections::{BTreeSet, HashMap, HashSet};

use bevy::ecs::query::Access;
use bevy::ecs::schedule::graph::Direction;
use bevy::ecs::schedule::{InternedSystemSet, NodeId, ScheduleLabel, SystemKey};

use super::*;

/// The schedules around the loop's pass, and the messages that cross into its next one.
mod edges;

/// Every slot a system can sit in, in run order; `Paint`, its world update and its render only
/// through their steps.
pub(crate) fn slots() -> Vec<(&'static str, InternedSystemSet)> {
    vec![
        ("Timers", GameLoop::Timers.intern()),
        ("Input", GameLoop::Input.intern()),
        ("Net", GameLoop::Net.intern()),
        ("Posted", GameLoop::Posted.intern()),
        ("Idle", GameLoop::Idle.intern()),
        ("Paint/LayerUpdate", PaintStep::LayerUpdate.intern()),
        ("World/Passengers", WorldStep::Passengers.intern()),
        ("World/Camera", WorldStep::Camera.intern()),
        ("World/Listener", WorldStep::Listener.intern()),
        ("World/Objects", WorldStep::Objects.intern()),
        ("World/Lists", WorldStep::Lists.intern()),
        ("World/Stream", WorldStep::Stream.intern()),
        ("World/DayNight", WorldStep::DayNight.intern()),
        ("World/Weather", WorldStep::Weather.intern()),
        ("World/World", WorldStep::World.intern()),
        ("World/Tail", WorldStep::Tail.intern()),
        ("World/Facing", WorldStep::Facing.intern()),
        ("World/StateTimers", WorldStep::StateTimers.intern()),
        ("Render/Ahead", RenderStep::Ahead.intern()),
        ("Render/World", RenderStep::World.intern()),
        ("Render/UiBatches", RenderStep::UiBatches.intern()),
        ("Render/UiRender", RenderStep::UiRender.intern()),
        ("Render/Layers", RenderStep::Layers.intern()),
        (
            "Render/LayerFill",
            benilla_world::scene_draw::LayerFill.intern(),
        ),
        ("Render/Read", RenderStep::Read.intern()),
        ("Post/WorldUpdate", PostPaint::WorldUpdate.intern()),
        ("Post/Scene", PostPaint::Scene.intern()),
        ("Post/Present", PostPaint::Present.intern()),
    ]
}

/// The slots that only hold steps: the paint, its world update and its render.
fn parents() -> [InternedSystemSet; 3] {
    [
        GameLoop::Paint.intern(),
        PaintStep::WorldUpdate.intern(),
        PostPaint::Render.intern(),
    ]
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

/// The loop slot a step's census name belongs to: the world update's steps are one slot, and the
/// render's.
fn loop_slot(step: &str) -> &str {
    if step.starts_with("World/") {
        "Paint/WorldUpdate"
    } else if step.starts_with("Render/") {
        "Post/Render"
    } else {
        step
    }
}

/// The rule: every declared order between two slotted nodes stays inside one loop slot, but for
/// the slots' own chain, which only this file declares. Inside the world update a plugin may keep
/// an order across its steps, which the steps' chain already holds or the build fails as a cycle:
/// the world crate's, for a program with no game.
fn cross_slot_orders(f: &Frame) -> Vec<String> {
    let mut out: Vec<String> = f
        .edges
        .iter()
        .filter_map(|(a, b)| {
            let (sa, sb) = (f.slot.get(a)?, f.slot.get(b)?);
            if loop_slot(sa) == loop_slot(sb)
                || (f.slot_nodes.contains(a) && f.slot_nodes.contains(b))
            {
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

/// The slot census: every `Update` system by its path, and the slot it must be in. A row ending
/// in `::` covers a module, any other names one system; the longest row that matches a name, its
/// generics cut, wins. `Engine` rows name the foreign systems that run in no slot, `Between` the
/// instruments that sit at a slot boundary, each with its reason.
const CENSUS: &[(&str, &str)] = &[
    // The event timers (`0x481100`).
    ("benilla_app::game_loop::", "Timers"),
    // The input pass (`0x480410`): every key and click, in arrival order, its UI handlers then its
    // binding (`bindings::run_input_pass`).
    ("benilla_app::host::bindings::", "Input"),
    ("benilla_app::sound::toggle_mute", "Input"),
    ("benilla_app::dev::debug_panel::", "Input"),
    ("benilla_app::windows::chat::", "Input"),
    ("benilla_app::windows::tradeskill::", "Input"),
    // The window's minimize and restore, its own message there (`0x690319`).
    ("benilla_app::host::video::watch_minimized", "Input"),
    // The dev instruments that drive the client as a player does ([`Probe::Act`]).
    ("benilla_app::dev::capture::", "Input"),
    ("benilla_app::dev::train::", "Input"),
    // The network poll (`0x47dc20`): each packet's handler, and what the world drops on a leave.
    ("benilla_app::glue::char_select::", "Net"),
    // The ghost bit's and the auras' handlers pick the screen effect's row (`0x6df769`, `0x71ea17`).
    ("benilla_app::player::death::screen_effect::", "Net"),
    ("benilla_app::units::entities::model_scale::", "Net"),
    ("benilla_app::units::entities::collision_height::", "Net"),
    ("benilla_app::units::entities::stamp_arrivals", "Net"),
    ("benilla_app::units::entities::publish_world_units", "Net"),
    // A game object's state, sequence and door collision change in the values update's field
    // handler (`0x711050` -> `0x70d690` at `0x7110a4`) and the GameObject packets' handlers.
    ("benilla_app::game_world::go_anim::", "Net"),
    (
        "benilla_app::game_world::facet_objects::set_door_solid_bits",
        "Net",
    ),
    ("benilla_app::units::nameplates::", "Net"),
    ("benilla_app::net::", "Net"),
    ("benilla_app::game_world::poi_marker::", "Net"),
    ("benilla_app::dev::probe_shield::", "Net"),
    ("benilla_app::units::quest_markers::query::", "Net"),
    ("benilla_app::host::screenshot::", "Net"),
    ("benilla_app::sound::engine::", "Net"),
    // The sound engine's heartbeat on the poll (`0x87c9be` registers `0x87c4b0`): the device, the
    // glue music, the voice budget, the kit cache and the instruments that play through it.
    ("benilla_app::sound::apply_focus_gate", "Net"),
    ("benilla_app::sound::apply_master_volume", "Net"),
    ("benilla_app::sound::poll_mix_health", "Net"),
    ("benilla_app::sound::glue::", "Net"),
    ("benilla_app::sound::kit::apply_kit_debug", "Net"),
    ("benilla_app::sound::kit::evict_kit_cache", "Net"),
    ("benilla_app::sound::probe::", "Net"),
    ("benilla_app::sound::zone::report_stream_voices", "Net"),
    ("benilla_app::spell::group_relation::", "Net"),
    ("benilla_app::spell::mods::", "Net"),
    ("benilla_app::windows::tutorial::", "Net"),
    ("benilla_app::windows::action::ranks::", "Net"),
    (
        "benilla_app::windows::action::track_learned_abilities",
        "Net",
    ),
    ("benilla_app::windows::items::", "Net"),
    ("benilla_app::windows::loot::", "Net"),
    ("benilla_app::ui_host::script::lifecycle::", "Net"),
    ("benilla_app::units::vehicle::passenger::", "Net"),
    // The mover's vehicle rig facts after the packet stream: the legal facing range (`0x6eaa50`,
    // read by the key turn clamp `0x6f0f70` and the free-look sync `0x6023d0` through `0x71c1e0`)
    // and the fixed rendered facing (`0x73dab0`), for the movement idle and the gait.
    ("benilla_app::units::vehicle::refresh_vehicle_rig", "Net"),
    ("benilla_session::", "Net"),
    ("benilla_world::view::", "Net"),
    ("benilla_world::world_map::", "Net"),
    // The idle's handler list (`0x47dbc0` -> `0x480ad0`), then the binding and world-mouse edges'
    // end, once every handler that reads them ran.
    ("benilla_app::game_loop::run_idle", "Idle"),
    // A held `/reload`'s next slice, in the walk's place (`0x52b043`, inside the UI idle).
    (
        "benilla_app::ui_host::script::lifecycle::continue_reload_load",
        "Idle",
    ),
    // The UI's layer update (`0x495810`): the frames' updates and the Lua they run.
    ("benilla_app::ui_host::cursor::", "Paint/LayerUpdate"),
    ("benilla_app::host::cvars::", "Paint/LayerUpdate"),
    (
        "benilla_app::dev::debug_panel::inspect::",
        "Paint/LayerUpdate",
    ),
    (
        "benilla_app::host::screenshot::ask_for_captures",
        "Paint/LayerUpdate",
    ),
    ("benilla_app::target::", "Paint/LayerUpdate"),
    (
        "benilla_app::windows::action::drain::attack_nearest_probe",
        "Paint/LayerUpdate",
    ),
    ("benilla_app::windows::barber::", "Paint/LayerUpdate"),
    (
        "benilla_app::ui_host::script::extract::",
        "Paint/LayerUpdate",
    ),
    ("benilla_app::windows::world_map::", "Paint/LayerUpdate"),
    // The world update (`0x4fa5f0`), by its steps ([`WorldStep`]).
    // The far sight's leg (`0x4fa70d`-`0x4fa76c`), ahead of the passengers' walk.
    (
        "benilla_app::player::far_sight::world_update_leg",
        "World/Passengers",
    ),
    // The passengers' walk (`0x74b130`).
    (
        "benilla_app::units::vehicle::passenger::walk_passengers",
        "World/Passengers",
    ),
    // Each passenger's own frame through its vehicle's, which the camera reads.
    (
        "benilla_app::units::vehicle::ride::follow_vehicles",
        "World/Passengers",
    ),
    // The camera (`0x607b00`) and its projection.
    (
        "benilla_app::player::camera_shake::apply_camera_shake",
        "World/Camera",
    ),
    ("benilla_app::game_world::cinematic::", "World/Camera"),
    ("benilla_app::player::controller::seat", "World/Camera"),
    ("benilla_app::player::camera_view::", "World/Camera"),
    ("benilla_app::units::vehicle::camera::", "World/Camera"),
    (
        "benilla_world::camera_step::set_world_camera",
        "World/Camera",
    ),
    (
        "benilla_app::ui_host::world_backdrop::world_frame::size_world_view",
        "World/Camera",
    ),
    // The sound listener (`0x4c5b20`).
    (
        "benilla_app::sound::feed_music_suppression",
        "World/Listener",
    ),
    (
        "benilla_app::sound::update_audio_listener",
        "World/Listener",
    ),
    // Every visible object's display (`0x4d4b30`), then the effect and missile lists.
    ("benilla_app::units::blob_shadow::", "World/Objects"),
    ("benilla_app::dev::capture::fxview::", "World/Objects"),
    ("benilla_app::units::creature_anim::", "World/Objects"),
    ("benilla_app::units::entities::", "World/Objects"),
    // The missiles placed at their flight step (`0x701cdb`).
    (
        "benilla_world::rig_anim::place::place_movers",
        "World/Objects",
    ),
    // A game object's model-loaded arm (`0x713f50`): its state at `0x714015`, its deferred one-shot
    // at `0x71407a`, where its model attaches.
    (
        "benilla_app::game_world::go_anim::drive_go_anim",
        "World/Objects",
    ),
    (
        "benilla_app::game_world::go_anim::arm_spawn_anim",
        "World/Objects",
    ),
    (
        "benilla_app::game_world::go_anim::seed_go_state",
        "World/Objects",
    ),
    // A game object's display update (`0x70d040` at `0x4f69ca`): its type's leg at `0x70d058`.
    ("benilla_app::game_world::go_difficulty::", "World/Objects"),
    ("benilla_app::units::quest_markers::", "World/Objects"),
    (
        "benilla_app::windows::loot::resolve_loot_kneel",
        "World/Objects",
    ),
    ("benilla_app::units::vehicle::", "World/Objects"),
    ("benilla_app::units::weapon_trail::", "World/Objects"),
    // The effect and missile lists (`0x6fa450`, `0x703b00`): the missed arrivals' log.
    ("benilla_app::spell::combat_log::", "World/Lists"),
    // The world's update at the camera (`0x7831a0`), its head: the frame time, the area of
    // interest, the map's prepare and the viewer's locate.
    ("benilla_app::game_world::facet_objects::", "World/Stream"),
    (
        "benilla_app::units::entities::scope_entity_art",
        "World/Stream",
    ),
    ("benilla_app::player::world_focus::", "World/Stream"),
    ("benilla_app::sound::vocal::", "World/Stream"),
    (
        "benilla_app::ui_host::script::record_frame_time",
        "World/Stream",
    ),
    ("benilla_world::model_forms::", "World/Stream"),
    // The art scope follows the focus the stream publishes, ahead of every cache it sweeps.
    ("benilla_world::art_scope::", "World/Stream"),
    ("benilla_world::terrain_stream::", "World/Stream"),
    ("benilla_world::wmo_portal::", "World/Stream"),
    ("benilla_scene::portal_walk::", "World/Stream"),
    // Its day and night (`0x7816f0`).
    ("benilla_world::clouds::", "World/DayNight"),
    ("benilla_world::ffx_glow::sync_gain", "World/DayNight"),
    ("benilla_world::interior::", "World/DayNight"),
    ("benilla_world::lighting::", "World/DayNight"),
    ("benilla_world::sky::", "World/DayNight"),
    ("benilla_world::skybox::", "World/DayNight"),
    ("benilla_world::sun::", "World/DayNight"),
    // Its weather (`0x78d170`).
    ("benilla_world::weather::", "World/Weather"),
    // The rest of it: the characters' ambient (`0x782560`), the scene the render draws.
    ("benilla_app::game_world::area::", "World/World"),
    ("benilla_app::spell::aura_visual::", "World/World"),
    ("benilla_world::assets::", "World/World"),
    ("benilla_world::card_store::", "World/World"),
    ("benilla_world::clutter::", "World/World"),
    ("benilla_world::doodad_anim::", "World/World"),
    ("benilla_world::entity_shade::", "World/World"),
    // The objects' light step (`0x7a1e90` at `0x4faa74`), on the classifier's target and the
    // shade's intensity target.
    ("benilla_world::interior::fold_node_light", "World/World"),
    ("benilla_world::ffx_glow::", "World/World"),
    // The viewer's liquid, at the scene render's head (`0x790920` at `0x79a888`).
    ("benilla_world::liquid::", "World/World"),
    ("benilla_world::liquid::drift::", "World/World"),
    ("benilla_world::model_fade::", "World/World"),
    ("benilla_world::model_render::", "World/World"),
    ("benilla_world::straddle::", "World/World"),
    (
        "benilla_world::terrain_stream::scope_placement_art",
        "World/World",
    ),
    ("benilla_world::wdl::stream_wdl", "World/World"),
    ("benilla_world::weather::precip::", "World/World"),
    // The taxi mount's call (`0x4d0110` at `0x4fab78`), ahead of the tail's trajectory.
    ("benilla_app::sound::creature::taxi_calls", "World/Tail"),
    // The tail's trajectory update (`0x6fe7e0`), and the world state UI timers (`0x5488f0`).
    ("benilla_app::units::vehicle::shot::", "World/Tail"),
    ("benilla_app::units::vehicle::targeting::", "World/Tail"),
    // The units' display facing (`0x739630` at `0x4fabb7`).
    (
        "benilla_app::net::motion::facing::drive_display_facing",
        "World/Facing",
    ),
    ("benilla_app::windows::notices::", "World/StateTimers"),
    // The phase stamps close a span at each slot boundary, between slots, not in one.
    ("benilla_app::host::perf::phases::", "Between"),
    (
        "benilla_app::dev::capture::probes::act::fire_probe_glue_lua",
        "Paint/LayerUpdate",
    ),
    // The capture's stand-ins for the server, in the poll.
    ("benilla_app::dev::capture::glue_create::", "Net"),
    ("benilla_app::dev::capture::realm_list::", "Net"),
    ("benilla_app::dev::capture::subject::", "Net"),
    ("benilla_app::dev::capture::waterfx::", "Net"),
    // Engine systems: another crate's system takes no set from outside its plugin, so these run
    // in `Update` unslotted. None is 12340 work.
    // the terminal's Ctrl-C exit flag.
    ("bevy_app::", "Engine"),
    // the order-independent transparency's MSAA check.
    ("bevy_core_pipeline::", "Engine"),
    // the atmosphere probes' components.
    ("bevy_pbr::", "Engine"),
    // the screenshot triggers, which the render world takes.
    ("bevy_render::", "Engine"),
    // the tilemap chunks' indices.
    ("bevy_sprite_render::", "Engine"),
    // the window's close request.
    ("bevy_window::", "Engine"),
];

/// The `PostUpdate` census, read as [`CENSUS`] is: the paint's engine half ([`PostPaint`]), after
/// every `Update` step, its world update and render.
const POST_CENSUS: &[(&str, &str)] = &[
    // The world's target, where the world render sets its viewport ahead of its scene (`0x681f60` at
    // `0x4f905a`), and the UI layer's projection (`0x4bee60` at `0x495431`).
    ("benilla_app::ui_host::world_backdrop::", "Post/Scene"),
    ("benilla_world::camera_step::set_window_views", "Post/Scene"),
    // The test harnesses' frame-end check's marker, after the scene and before the render.
    (
        "benilla_app::dev::drawn_frame::frame_check::mark_passes",
        "Between",
    ),
    // The doodads' animate gate, whose culls the scene render's cull half links ahead of the time
    // advance (`0x823f10` at `0x799aab`, `0x81c9c0` at `0x79ac08`).
    ("benilla_world::doodad_anim::", "Post/Scene"),
    // The scene render's animate: the bound material realization, after the batch-alpha writers
    // swap a part onto its blend twin and before the store publishes its `Added`.
    (
        "benilla_world::model_render::lazy::realize_bound",
        "Post/Scene",
    ),
    // The world render's scene (`0x79a870` at `0x77effe`): the sorted models' update (`0x793450` at
    // `0x79ab2f`), which models animate, their fade and tilt, then the time advance and the animate
    // (`0x81c9c0` at `0x79ac08`, `0x821a20` at `0x79ac13`), the batch alpha's sample, composition
    // and cull, the joints, the cards and effects on them, the camera-anchored sky, then the
    // models' draw callbacks and the visuals' lines (`0x823cb0` at `0x4f911d`, `0x7f9ec0` at
    // `0x4f91d9`).
    ("benilla_app::units::entities::", "Post/Scene"),
    (
        "benilla_app::player::camera::apply_self_model_fade",
        "Post/Scene",
    ),
    ("benilla_world::model_fade::", "Post/Scene"),
    (
        "benilla_world::entity_shade::shade_kept_again",
        "Post/Scene",
    ),
    ("benilla_world::model_render::", "Post/Scene"),
    (
        "benilla_world::terrain_stream::rescatter_clutter",
        "Post/Scene",
    ),
    ("benilla_app::spell::aura_visual::", "Post/Scene"),
    ("benilla_app::units::creature_anim::", "Post/Scene"),
    ("benilla_app::spell::swing_refusal::", "Post/Scene"),
    (
        "benilla_app::units::vehicle::passenger::answer_vehicle_keys",
        "Post/Scene",
    ),
    ("benilla_app::units::footstep_spray::", "Post/Scene"),
    ("benilla_app::units::quest_markers::", "Post/Scene"),
    ("benilla_scene::liquid_cull::", "Post/Scene"),
    ("benilla_scene::wdl_cull::cull_horizon_areas", "Post/Scene"),
    ("benilla_scene::model_visibility::", "Post/Scene"),
    ("benilla_world::rig_anim::", "Post/Scene"),
    ("benilla_app::units::bowstring::", "Post/Scene"),
    ("benilla_app::units::fishing_line::", "Post/Scene"),
    ("benilla_app::target::highlight::", "Post/Scene"),
    ("benilla_app::units::weapon_trail::", "Post/Scene"),
    ("benilla_world::billboard::", "Post/Scene"),
    ("benilla_world::clouds::", "Post/Scene"),
    ("benilla_world::ground_fx::", "Post/Scene"),
    ("benilla_world::particles::", "Post/Scene"),
    ("benilla_world::ribbons::", "Post/Scene"),
    // The portal lists ahead of the sky (`0x796c10` at `0x79ac78`).
    ("benilla_scene::portal_paint::", "Post/Scene"),
    ("benilla_world::sky::", "Post/Scene"),
    ("benilla_world::skybox::", "Post/Scene"),
    ("benilla_world::sun::", "Post/Scene"),
    ("benilla_app::units::entities::chain_beam::", "Post/Scene"),
    // The scene render's animate (`0x821a20` at `0x79ac13`) after the time advance's keys: the
    // materials' animation, and the instruments that read the cull.
    (
        "benilla_world::doodad_anim::mat_anim::tick_anim_materials",
        "Render/World",
    ),
    (
        "benilla_world::doodad_anim::mat_anim::probe::matanim_probe",
        "Render/World",
    ),
    (
        "benilla_scene::model_visibility::trace::trace_model_visibility",
        "Render/World",
    ),
    (
        "benilla_world::terrain_stream::merge::blob_vis::log_blob_vis",
        "Render/World",
    ),
    (
        "benilla_scene::occlusion::trace_occlusion_stats",
        "Render/World",
    ),
    // The shadow's light aimed along the sun (`0x7816f0`), ahead of the scene's animate.
    (
        "benilla_world::ext_shadow::sync_shadow_light",
        "Post/WorldUpdate",
    ),
    (
        "benilla_world::ext_shadow::mute_non_casters",
        "Post/WorldUpdate",
    ),
    (
        "benilla_world::ext_shadow::mute_world_casters",
        "Post/WorldUpdate",
    ),
    (
        "benilla_world::ext_shadow::aim_shadow_light",
        "Post/WorldUpdate",
    ),
    (
        "benilla_world::ext_shadow::place_entity_casts",
        "Post/WorldUpdate",
    ),
    // The world render's inputs (`0x4f8ea0`): the shadow, the lights, the static pass, the plates'
    // and marks' seats.
    ("benilla_app::units::blob_shadow::", "Render/World"),
    ("benilla_app::units::nameplates::", "Render/World"),
    (
        "benilla_app::units::raid_marks::place_raid_marks",
        "Render/World",
    ),
    (
        "benilla_app::host::perf::census::transform_census",
        "Post/WorldUpdate",
    ),
    (
        "benilla_app::host::perf::census::transform_census_by_archetype",
        "Post/WorldUpdate",
    ),
    ("benilla_app::target::", "Render/World"),
    ("benilla_app::units::vehicle::", "Render/World"),
    ("benilla_assets::", "Render/World"),
    ("benilla_world::ext_shadow::", "Render/World"),
    ("benilla_world::far_wall::", "Render/World"),
    ("benilla_world::lighting::", "Render/World"),
    ("benilla_world::liquid::drift::", "Render/World"),
    ("benilla_world::rig_rider::", "Render/World"),
    // What each view draws, off the culls' answers.
    ("benilla_scene::scene_draw::", "Render/World"),
    (
        "benilla_scene::scene_draw::layers::fill_layer_views",
        "Render/LayerFill",
    ),
    ("benilla_world::straddle::", "Render/World"),
    ("benilla_world::weather::", "Render/World"),
    ("benilla_world::zfill::", "Render/World"),
    // The render's head: work 12340 runs ahead of the paint, held here until it moves (#1683,
    // #1796), and the font engine's build.
    ("benilla_app::ui_host::text::", "Render/Ahead"),
    // The world frame's render (`0x4faf90`): the name text (`0x7e6480`), the world render
    // (`0x4f8ea0`), the sounds and shakes its scene's keys play, and its target.
    ("benilla_app::player::camera_shake::", "Render/World"),
    ("benilla_app::units::footprints::", "Render/World"),
    ("benilla_app::units::unit_liquid::", "Render/World"),
    ("benilla_app::host::pipe_warm::", "Render/World"),
    // The scene render (`0x79a870`): the kit play's shakes from the world update ahead of the
    // time advance (`0x73b140` at `0x73b4f7`), the time advance's key walk (`0x81c9c0` at
    // `0x79ac08`), the units' pre-animate ahead of it (`0x71fa90` at `0x73dadc`), and the keys'
    // handlers inside it: the ranged prop's flex, the release keys' latch, the nock latch, the
    // breath's puff and the swing impacts.
    (
        "benilla_app::player::camera_shake::fire_kit_shakes",
        "Post/Scene",
    ),
    // (Their `creature_anim` and `entities` systems take those modules' rows.)
    ("benilla_scene::occlusion::", "Post/Scene"),
    ("benilla_scene::scene_cull::", "Post/Scene"),
    ("benilla_app::units::scene_keys::", "Post/Scene"),
    // A GameObject model's completion callback and its re-arm, called inside the time advance
    // (`0x832415`).
    ("benilla_app::game_world::go_anim::", "Post/Scene"),
    ("benilla_app::units::ranged_flex::", "Post/Scene"),
    ("benilla_app::sound::", "Render/World"),
    ("benilla_app::windows::title::", "Render/World"),
    (
        "benilla_app::ui_host::world_backdrop::claim_backdrop",
        "Render/World",
    ),
    (
        "benilla_world::assets::release_unshown_sprites",
        "Render/World",
    ),
    ("benilla_world::rig_palette::", "Render/World"),
    ("benilla_scene::static_gx::", "Render/World"),
    ("benilla_world::water_fx::", "Render/World"),
    ("benilla_app::dev::capture::pin_scene", "Render/World"),
    // The UI's batches built (`0x494ee0`): the plates seated, the frames', the panes' and the
    // minimap's draws.
    ("benilla_app::units::vplates::", "Render/UiBatches"),
    (
        "benilla_app::ui_host::script::extract::paint_script",
        "Render/UiBatches",
    ),
    (
        "benilla_app::ui_host::models::sync_tiles",
        "Render/UiBatches",
    ),
    (
        "benilla_app::ui_host::pass::clear_ui_overlays",
        "Render/UiBatches",
    ),
    ("benilla_app::windows::minimap::", "Render/UiBatches"),
    // The batches rendered (`0x494f30`): the append lane, the plates and marks, the model booths.
    ("benilla_app::units::chat_bubble::", "Render/UiRender"),
    ("benilla_app::units::combat_text::", "Render/UiRender"),
    (
        "benilla_app::windows::minimap::composite::",
        "Render/UiRender",
    ),
    (
        "benilla_app::units::nameplates::drive_nameplates",
        "Render/UiRender",
    ),
    (
        "benilla_app::host::perf::hud::pill_quads",
        "Render/UiRender",
    ),
    (
        "benilla_app::host::pipe_warm::warm_ui_quad_lane",
        "Render/UiRender",
    ),
    ("benilla_app::ui_host::portrait::", "Render/UiRender"),
    // The glue screens' units, between the glue feed and the booth (`GlueUnitsPublish`).
    (
        "benilla_app::units::entities::attach::preview::build_glue_units",
        "Render/UiRender",
    ),
    ("benilla_app::units::raid_marks::", "Render/UiRender"),
    ("benilla_app::windows::char::", "Render/UiRender"),
    ("benilla_app::windows::companion::", "Render/UiRender"),
    ("benilla_app::windows::dressup::", "Render/UiRender"),
    ("benilla_app::ui_host::gamma::", "Render/UiRender"),
    ("benilla_app::ui_host::models::", "Render/UiRender"),
    ("benilla_app::windows::pet_doll::", "Render/UiRender"),
    ("benilla_app::windows::stable::", "Render/UiRender"),
    (
        "benilla_app::ui_host::script::glue_scene::",
        "Render/UiRender",
    ),
    // The connection's status moves, after the glue scene's read; 12340's is the glue idle's poll
    // (`0x4dacd1`), whose move is #1787.
    ("benilla_app::glue::login::", "Render/UiRender"),
    ("benilla_app::windows::tabard::", "Render/UiRender"),
    // The movie frame's render callback, the batches' last (`0x95f340` -> `0x95f2e0`).
    ("benilla_app::windows::movie::", "Render/Layers"),
    // The layers over the UI's: the loading screen's (z 9.0) and its tip, the fading screen's
    // (z 10.0) with the cinematic's begin and edges (`0x5ed429`), then the camera's switch and the
    // cursor; every layer's quads packed after their paints (`0x4a8720`).
    (
        "benilla_app::ui_host::pass::rebuild_ui_mesh",
        "Render/Layers",
    ),
    ("benilla_app::glue::loading_screen::", "Render/Layers"),
    ("benilla_app::glue::game_tip::", "Render/Layers"),
    ("benilla_app::ui_host::screen_fade::", "Render/Layers"),
    (
        "benilla_app::game_world::cinematic::feed_ui",
        "Render/Layers",
    ),
    (
        "benilla_app::game_world::cinematic::start_pending",
        "Render/Layers",
    ),
    ("benilla_app::player::setup::", "Render/Layers"),
    #[cfg(not(target_os = "macos"))]
    (
        "benilla_app::ui_host::cursor::other::place_software_cursor",
        "Render/Layers",
    ),
    // The macOS cursor's set, the frame's last word on the pointer.
    #[cfg(target_os = "macos")]
    ("benilla_app::ui_host::cursor::macos::", "Render/Layers"),
    // The instruments that read the drawn frame ([`Probe::Read`]).
    ("benilla_app::dev::debug_panel::", "Render/Read"),
    ("benilla_app::host::perf::", "Render/Read"),
    ("benilla_app::dev::preflight::", "Render/Read"),
    (
        "benilla_app::ui_host::portrait::log_booth_pose",
        "Render/Read",
    ),
    (
        "benilla_app::ui_host::portrait::test_bake::dump_booth_target",
        "Render/Read",
    ),
    ("benilla_app::dev::capture::depth_probe::", "Render/Read"),
    ("benilla_app::dev::capture::live_shot::", "Render/Read"),
    ("benilla_app::dev::capture::phase_probe::", "Render/Read"),
    (
        "benilla_app::dev::capture::probes::same_frame::",
        "Render/Read",
    ),
    ("benilla_app::dev::capture::pick_probe::", "Render/Read"),
    (
        "benilla_app::dev::capture::probes::dress_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::lift_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::live_fps::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::particle_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::sched_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::trail_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::visual_census::",
        "Render/Read",
    ),
    (
        "benilla_app::dev::capture::probes::world_census::",
        "Render/Read",
    ),
    // The present (`0x682a00`): the glyph sheet's hand-off, then Bevy's asset flush again, for
    // what the render changed.
    (
        "benilla_app::ui_host::text::engine::gpu::publish_sheet",
        "Post/Present",
    ),
    ("benilla_app::game_loop::flush_at_present", "Post/Present"),
    // Engine systems: visibility, text (the dev overlay's) and
    // the render's extraction prep, all of it Bevy's or another crate's.
    ("bevy_asset::", "Engine"),
    ("bevy_camera::", "Engine"),
    ("bevy_core_pipeline::", "Engine"),
    ("bevy_egui::", "Engine"),
    ("bevy_gizmos::", "Engine"),
    ("bevy_light::", "Engine"),
    ("bevy_mesh::", "Engine"),
    ("bevy_pbr::", "Engine"),
    ("bevy_render::", "Engine"),
    ("bevy_sprite::", "Engine"),
    ("bevy_sprite_render::", "Engine"),
];

/// The idle handlers' work, by a suffix of each system's name.
const IDLE_WORK: &[(&str, IdleHandler)] = &[
    (
        "::game_world::transport::tick_transports",
        IdleHandler::Movement,
    ),
    (
        "::game_world::transport::stamp_ride_frames",
        IdleHandler::Movement,
    ),
    (
        "::units::entities::destructible::defs::tend_building_defs",
        IdleHandler::Movement,
    ),
    // The units' move (`0x6f13e0` at `0x6f14cc`), the swim verbs the last one queued first.
    (
        "::net::motion::spline::mark_swimming_creatures",
        IdleHandler::Movement,
    ),
    (
        "::net::motion::spline::sample_splines",
        IdleHandler::Movement,
    ),
    (
        "::net::motion::remote::move_remote_units",
        IdleHandler::Movement,
    ),
    (
        "::net::motion::body::move_spline_units",
        IdleHandler::Movement,
    ),
    (
        "::net::motion::facing::apply_walk_end_facing",
        IdleHandler::Movement,
    ),
    (
        "::player::embody::maintain_embodiment",
        IdleHandler::Movement,
    ),
    (
        "::player::view_subject::publish_view_subject",
        IdleHandler::Movement,
    ),
    ("::player::controller::control", IdleHandler::Movement),
    ("::player::drunk::wobble_mover", IdleHandler::WorldFrame),
    ("::player::follow::steer_follow", IdleHandler::WorldFrame),
    (
        "::player::approach::steer_approach",
        IdleHandler::WorldFrame,
    ),
    (
        "::player::mover_sync::sync_tracking_bits",
        IdleHandler::WorldFrame,
    ),
    (
        "::ui_host::script::glue_mgr::drive_glue_mgr",
        IdleHandler::Glue,
    ),
    ("::glue::login::to_select_on_auth", IdleHandler::Glue),
    (
        "::ui_host::script::lifecycle::send_owed_login",
        IdleHandler::Glue,
    ),
    (
        "::ui_host::script::lifecycle::run_pending_entry_load",
        IdleHandler::Glue,
    ),
    // The client idle (`0x403340`): the game time's tick at `0x40334a`, the zone update at
    // `0x403352`.
    ("::windows::minimap::tick_game_clock", IdleHandler::Client),
    ("::game_world::area::feed_zone_events", IdleHandler::Client),
    // The zone sounds' idle (`0x4c9910`, registered at `0x4c9bd7`), with the Lua music's loop and
    // the server's plays ahead of the scheduler.
    ("::sound::zone::lua_music", IdleHandler::ZoneSounds),
    ("::sound::zone::server_sounds", IdleHandler::ZoneSounds),
    ("::sound::zone::zone_audio", IdleHandler::ZoneSounds),
    // The water sounds' idle (`0x4d2390`, registered at `0x4d2747` after the zone sounds, so it
    // runs ahead of them at equal priority, `0x4804f0`).
    (
        "::sound::liquid_loop::drive_liquid_loop",
        IdleHandler::WaterSounds,
    ),
    ("::host::console::console_idle", IdleHandler::Console),
    (
        "::ui_host::script::lifecycle::run_pending_reload",
        IdleHandler::Ui,
    ),
    ("::windows::rune::tick_runes", IdleHandler::Ui),
    (
        "::windows::chat::input::throttle::drain_queued_lines",
        IdleHandler::Ui,
    ),
    ("::windows::macros::bind::update_dynamic", IdleHandler::Ui),
    (
        "::ui_host::script::live::flush_unique_signals",
        IdleHandler::Ui,
    ),
    ("::windows::chat::idle::idle_handler", IdleHandler::Ui),
];

/// The world frame's own update ([`WorldFrameWork`], run in its walk slot inside the tick), in its
/// order (`0x4fa057`, `0x4fa0c8`, `0x4fa1e5`, `0x4fa13a`, `0x4fa314`, `0x4fa329`, `0x4fa33c`,
/// `0x4fa34a`, `0x4fa34f`, `0x4fa354`, `0x4fa360`), by a suffix of each system's name.
const WORLD_FRAME_WORK: &[&str] = &[
    "::units::chat_bubble::update_bubbles",
    "::spell::targeting::pick::publish_unit_pick",
    "::target::hover::pick_focus_frame_unit",
    "::target::hover::update_pick_occlusion",
    "::target::hover::update_hover",
    "::target::cursor_mode::classify_cursor",
    "::spell::targeting::cursor::drive_targeting_cursor",
    "::target::reticle::update_reticle",
    "::ui_host::cursor::write_world_cursor",
    "::windows::tooltip::drive_mouseover_tooltip",
    "::units::vehicle::report_vehicle_aim_angle",
    "::windows::session::update_interact_target",
    "::player::death::resolve_corpse_position",
    "::player::death::update_corpse_distance",
    "::windows::dialog_verbs::poll_area_spirit_healer",
    "::windows::mail::update_pending_mail",
];

/// The census row that takes `name`: the longest that matches it.
fn census_row(rows: &[(&str, &str)], name: &str) -> Option<usize> {
    let name = name.split('<').next().unwrap_or(name);
    rows.iter()
        .enumerate()
        .filter(|(_, (path, _))| {
            if path.ends_with("::") {
                name.starts_with(path)
            } else {
                name == *path
            }
        })
        .max_by_key(|(_, (path, _))| path.len())
        .map(|(i, _)| i)
}

/// What is wrong with `f`'s systems against the census: a system no row takes, one out of its
/// row's slot, a benilla system in no slot, and a row no system takes.
fn census(f: &Frame, rows: &[(&str, &str)]) -> Vec<String> {
    let mut taken = vec![false; rows.len()];
    let mut bad = Vec::new();
    for key in &f.order {
        let node = NodeId::System(*key);
        let name = &f.names[&node];
        let got = f.slot.get(&node).copied();
        let Some(i) = census_row(rows, name) else {
            bad.push(format!("{name}: no census row (in {got:?})"));
            continue;
        };
        taken[i] = true;
        let want = rows[i].1;
        if want == "Between" {
            if let Some(got) = got {
                bad.push(format!("{name}: in {got}, the census says between slots"));
            }
        } else if name.starts_with("benilla") && got.is_none() {
            bad.push(format!("{name}: a benilla system in no slot"));
        } else if got.unwrap_or("Engine") != want {
            bad.push(format!("{name}: in {got:?}, the census says {want}"));
        }
    }
    for (i, (path, _)) in rows.iter().enumerate() {
        if !taken[i] {
            bad.push(format!("{path}: a census row no system takes"));
        }
    }
    bad.sort();
    bad
}

/// The census of the client's frame `f`: the player build compiles the instruments out, so only the
/// dev build holds a system for every row.
fn live_census(f: &Frame, rows: &[(&str, &str)]) -> Vec<String> {
    census(f, rows)
        .into_iter()
        .filter(|e| {
            crate::run_mode::dev_affordances() || !e.ends_with("a census row no system takes")
        })
        .collect()
}

/// The client the census reads: the game with the instruments `main` adds to every dev build, and
/// every probe and counter their variables switch on.
fn census_client() -> App {
    crate::game_plugins::schedule_tests::headless_client_with(|app| {
        app.add_plugins(crate::dev::DevToolsPlugin)
            .add_plugins(crate::host::perf::FpsJournalPlugin)
            .add_plugins(crate::host::perf::EveryCounterPlugin)
            .add_plugins(crate::dev::EveryProbePlugin);
        crate::dev::drawn_frame::frame_check::install(app);
    })
}

/// Does the build carry type names (`bevy/debug`, with the `dev` feature)?
fn named(f: &Frame) -> bool {
    f.names.values().any(|n| n.contains("::"))
}

/// A system or set placed in a slot and again in one of that slot's own children is a redundant
/// edge: the slot is declared once, by the innermost set.
#[test]
fn no_system_is_put_in_a_slot_it_already_sits_in() {
    use bevy::ecs::schedule::{LogLevel, ScheduleBuildSettings, ScheduleBuildWarning};
    let mut app = census_client();
    for label in [Update.intern(), PostUpdate.intern()] {
        let redundant = app.world_mut().schedule_scope(label, |world, schedule| {
            schedule.set_build_settings(ScheduleBuildSettings {
                hierarchy_detection: LogLevel::Warn,
                ..default()
            });
            schedule.initialize(world).expect("the schedule builds");
            schedule
                .warnings()
                .iter()
                .filter(|w| matches!(w, ScheduleBuildWarning::HierarchyRedundancy(_)))
                .map(|w| format!("{w:?}"))
                .collect::<Vec<_>>()
        });
        assert!(redundant.is_empty(), "{label:?}: {redundant:?}");
    }
}

#[test]
fn no_order_crosses_a_slot_outside_the_loop_page() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let mut bad = cross_slot_orders(&f);
    bad.extend(cross_slot_orders(&frame(&mut app, PostUpdate)));
    assert!(
        bad.is_empty(),
        "{} orders cross a slot outside `game_loop.rs`; order inside the slot, or move the system \
         to the slot whose work it does:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
}

#[test]
fn every_system_is_in_its_slot() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let bad = live_census(&f, CENSUS);
    assert!(
        bad.is_empty(),
        "the slot census, {} wrong; give each system the slot whose work it does, and its row:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
    // `PostUpdate`, the paint's engine half: every benilla system in its step, the engine's in none.
    let post = frame(&mut app, PostUpdate);
    let bad = live_census(&post, POST_CENSUS);
    assert!(
        bad.is_empty(),
        "the PostUpdate census, {} wrong; give each system the step whose work it does, and its \
         row:\n  {}",
        bad.len(),
        bad.join("\n  ")
    );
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

/// The world update runs in `0x4fa5f0`'s call order ([`WorldStep`]), after the frame's `OnUpdate`
/// pass: the passengers' walk (`0x4fa7ae`), the camera (`0x4fa7bc`), the listener (`0x4fa98e`),
/// the objects' display (`0x4faa74`), then the world's update at the camera (`0x4faadf`): its
/// stream (`0x783209`-`0x783381`), its day and night (`0x783394`), its weather (`0x7833f5`) and the
/// rest; the trajectory update (`0x4fabb2`), the units' display facing (`0x4fabb7`) and the world
/// state UI timers last (`0x4fabbc`).
#[test]
fn the_world_update_runs_in_its_call_order() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    // Each step's systems, in the step's order; inside a step the plugin orders its own.
    let steps: [&[&str]; 12] = [
        &["benilla_app::ui_host::script::extract::tick_script"],
        &[
            "benilla_app::units::vehicle::passenger::walk_passengers",
            "benilla_app::units::vehicle::ride::follow_vehicles",
        ],
        &[
            "benilla_app::units::vehicle::camera::feed_vehicle_camera",
            "benilla_app::player::controller::seat",
            "benilla_app::game_world::cinematic::drive",
        ],
        &["benilla_app::sound::update_audio_listener"],
        &[
            "benilla_app::units::entities::evict_display_caches",
            "benilla_app::units::creature_anim::driver::drive_animations",
            "benilla_app::units::entities::update_display_models",
            "benilla_app::units::entities::attach::attach_entity_visuals",
            "benilla_app::units::entities::mount::reseat_mounts",
        ],
        &[
            "benilla_app::ui_host::script::record_frame_time",
            "benilla_world::terrain_stream::stream_terrain",
            "benilla_world::terrain_stream::queries::update_current_area",
            "benilla_world::art_scope::track_art_scope",
            "benilla_scene::portal_walk::compute_wmo_pvs",
        ],
        &[
            "benilla_world::lighting::resolve::update_time_lighting",
            "benilla_world::interior::classify_entity_interior",
            "benilla_world::skybox::resolve_camera_skybox",
            "benilla_world::sky::update_sky_colors",
            "benilla_world::sky::apply_sky_visibility",
        ],
        &["benilla_world::weather::weather_tick"],
        &["benilla_app::game_world::area::world_area_step"],
        &["benilla_app::units::vehicle::shot::send_trajectory_casts"],
        &["benilla_app::net::motion::facing::drive_display_facing"],
        &["benilla_app::windows::notices::world_state_ui_timers"],
    ];
    let spans: Vec<(usize, usize)> = steps
        .iter()
        .map(|step| {
            let at: Vec<usize> = step.iter().map(|s| at(s)).collect();
            (*at.iter().min().unwrap(), *at.iter().max().unwrap())
        })
        .collect();
    assert!(
        spans.windows(2).all(|w| w[0].1 < w[1].0),
        "the world update runs in its call order: {:?}",
        steps.iter().zip(&spans).collect::<Vec<_>>()
    );
}

/// Whether the system named `path` in `label`'s unbuilt graph sits under `set`, through any chain
/// of sets.
fn sits_in(app: &mut App, label: impl ScheduleLabel, path: &str, set: InternedSystemSet) -> bool {
    app.world_mut()
        .schedule_scope(label.intern(), |_, schedule| {
            let graph = schedule.graph();
            let target = NodeId::Set(graph.system_sets.get_key(set)?);
            let (key, ..) = graph
                .systems
                .iter()
                .find(|(_, system, _)| system.name().to_string() == path)?;
            let hierarchy = graph.hierarchy().graph();
            let (mut stack, mut seen) = (vec![NodeId::System(key)], BTreeSet::new());
            while let Some(n) = stack.pop() {
                if n == target {
                    return Some(true);
                }
                if seen.insert(n) {
                    stack.extend(hierarchy.neighbors_directed(n, Direction::Incoming));
                }
            }
            Some(false)
        })
        .unwrap_or_else(|| panic!("{path} and its set are in the schedule"))
}

/// The facet map follows the terrain the stream left, in the area of interest (`0x780860` at
/// `0x783209`): the objects it links published first, the map fed after the tiles, both after
/// the frame time (`0x7831bc`) and before the viewer's locate (`0x795d40` at `0x783381`).
#[test]
fn the_facet_map_follows_the_streamed_terrain_in_the_area_of_interest() {
    let objects = "benilla_app::game_world::facet_objects::publish_facet_objects";
    let feed = "benilla_world::terrain_stream::facets::feed_facet_map";
    let mut app = census_client();
    let f = frame(&mut census_client(), Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    for path in [objects, feed] {
        assert!(
            sits_in(&mut app, Update, path, StreamStep::Interest.intern()),
            "{path} runs in the area of interest"
        );
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let order = [
        "benilla_app::ui_host::script::record_frame_time",
        objects,
        "benilla_world::terrain_stream::stream_terrain",
        feed,
        "benilla_scene::portal_walk::compute_wmo_pvs",
    ];
    let spots: Vec<usize> = order.iter().map(|p| at(p)).collect();
    assert!(
        spots.windows(2).all(|w| w[0] < w[1]),
        "the facet map's order: {:?}",
        order.iter().zip(&spots).collect::<Vec<_>>()
    );
}

/// A part the objects' display attaches takes its interior light in the same frame: 12340's day
/// and night (`0x7816f0` at `0x783394`) runs inside the world's update (`0x7831a0` at `0x4faadf`),
/// after every object's display (`0x4d4b30` at `0x4faa74`), so the light the render draws a new
/// model with is the frame's own.
#[test]
fn a_part_attached_this_frame_takes_this_frames_interior_light() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let classify = at("benilla_world::interior::classify_entity_interior");
    for display in [
        "benilla_app::units::entities::attach::attach_entity_visuals",
        "benilla_app::units::entities::equipment::spawn::attach_held_items",
        "benilla_app::units::entities::spell_fx::attach_spell_fx",
    ] {
        assert!(at(display) < classify, "{display} runs ahead of the light");
    }
}

/// The viewer's liquid is decided at the scene render's head (`0x790920` at `0x79a888`, inside
/// `0x79a870`), which runs after the world update: the update's readers take the last render's
/// (`0x780620`; day and night at `0x7f17ce` and `0x7f3245`, the particulate at `0x7833dc`, the
/// screen pass at `0x4f87fb`), and the render's water interleave this one's (`0x4f915b`).
#[test]
fn the_viewer_liquid_is_decided_at_the_scene_render_after_the_world_updates_readers() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let verdict = at("benilla_world::liquid::query::detect_submersion");
    for reader in [
        "benilla_world::lighting::resolve::update_time_lighting",
        "benilla_world::skybox::resolve_camera_skybox",
        "benilla_world::sky::apply_sky_visibility",
        "benilla_world::clouds::layer::apply_cloud_visibility",
        "benilla_world::sun::apply_celestial_visibility",
        "benilla_world::liquid::drift::simulate_drift",
        "benilla_world::ffx_glow::sync_haze",
    ] {
        assert!(at(reader) < verdict, "{reader} reads the last render's");
    }
    for reader in [
        "benilla_world::straddle::band_instances",
        // The particulate's dispatch is the verdict's own (`0x79b8e0` at `0x790a35`).
        "benilla_world::liquid::drift::configure_drift",
    ] {
        assert!(at(reader) > verdict, "{reader} reads this render's");
    }
    // The water-side classification moved into the scene's animate, after the world update's
    // verdict in the paint's tail.
    let post = frame(&mut app, PostUpdate);
    assert!(
        post.order.iter().any(|k| {
            post.names[&NodeId::System(*k)] == "benilla_world::model_render::classify_water_side"
        }),
        "the batch side is classified in the scene's animate"
    );
}

/// The scene render draws the sky, and clears to the scene's fog, by the world rect the viewer's
/// walk left in the same render (`0x79ac3f`-`0x79ac4c`).
#[test]
fn the_skys_gates_read_this_frames_portal_walk() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let walk = at("benilla_scene::portal_walk::compute_wmo_pvs");
    for reader in [
        "benilla_world::lighting::resolve::apply_sky_backdrop",
        "benilla_world::skybox::animate_skyboxes",
        "benilla_world::sky::apply_sky_visibility",
        "benilla_world::clouds::layer::apply_cloud_visibility",
        "benilla_world::sun::apply_celestial_visibility",
    ] {
        assert!(at(reader) > walk, "{reader} reads this frame's views");
    }
}

/// A game object's state field lands in the values update's handler (`0x711050`), which runs the
/// state change (`0x70d690` at `0x7110a4`): the sequence (`0x70d510` -> `0x70d1e0`) and a door's
/// solid bit (`0x70d8d0` -> `0x70d510` at `0x70d8da`) change in the network poll, ahead of the
/// movement idle (`0x6f1490`) whose mover reads the door set.
#[test]
fn a_game_objects_state_arms_in_the_poll_ahead_of_the_movement_idle() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        f.order
            .iter()
            .position(|k| f.names[&NodeId::System(*k)] == path)
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let idle = at("benilla_app::game_loop::run_idle");
    let system = "benilla_app::game_world::facet_objects::set_door_solid_bits";
    assert!(
        at(system) < idle,
        "{system} runs after the movement idle that reads its door"
    );
    let key = f.order[at(system)];
    assert_eq!(
        f.slot.get(&NodeId::System(key)).copied(),
        Some("Net"),
        "{system} is the poll's"
    );
}

/// The poll runs in its steps ([`NetStep`]): every pair in it with a conflict no class explains
/// is ordered, by the handlers' order (`0x47dc20` at `0x47f149`) or the data ahead of the raises.
#[test]
fn the_poll_has_no_undeclared_order() {
    use crate::game_plugins::schedule_tests::{census, SyncPoints};
    let mut app = census_client();
    let c = census(&mut app, Update, SyncPoints::Declared);
    if !c.systems.values().any(|s| s.name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let in_poll = |k: SystemKey| c.systems.get(&k).and_then(|s| s.slot) == Some("Net");
    let left: Vec<String> = c
        .conflicts
        .iter()
        .filter(|(a, b, what)| {
            let both_hold_vm = c.holds_vm.contains(a) && c.holds_vm.contains(b);
            c.classes.class_of(what, both_hold_vm).is_none() && (in_poll(*a) || in_poll(*b))
        })
        .map(|(a, b, _)| format!("{} <-> {}", c.name(*a), c.name(*b)))
        .collect();
    assert!(left.is_empty(), "undeclared in the poll: {left:#?}");
}

/// The input pass runs in its order (`0x480410` at `0x47f12d`): every pair in it with a conflict no
/// class explains is ordered, by the event's order (the layers' hit test, the world frame's
/// mouse-down `0x4f6c10`, its binding `0x563150` at `0x4f6c76`, a release's action `0x5fa68d` ->
/// `0x4f7880` whole before the next down) or the last pass's edges ahead of it. The player's
/// client, as the ratchet counts it: the dev instruments drive the pass from outside.
#[test]
fn the_input_pass_has_no_undeclared_order() {
    use crate::game_plugins::schedule_tests::{census, SyncPoints};
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let c = census(&mut app, Update, SyncPoints::Declared);
    if !c.systems.values().any(|s| s.name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let in_input = |k: SystemKey| c.systems.get(&k).and_then(|s| s.slot) == Some("Input");
    let left: Vec<String> = c
        .conflicts
        .iter()
        .filter(|(a, b, what)| {
            let both_hold_vm = c.holds_vm.contains(a) && c.holds_vm.contains(b);
            c.classes.class_of(what, both_hold_vm).is_none() && (in_input(*a) || in_input(*b))
        })
        .map(|(a, b, _)| format!("{} <-> {}", c.name(*a), c.name(*b)))
        .collect();
    assert!(left.is_empty(), "undeclared in the input pass: {left:#?}");
}

/// The client's init loads every table before the loop's first frame (`0x6337d0`, from `0x634e00`
/// at `0x634e2f`, from the init `0x404130` at `0x40414b`): the taxi tables load at startup, not in
/// a frame's poll.
#[test]
fn the_taxi_tables_load_at_the_clients_init() {
    let mut app = census_client();
    let load = "benilla_app::windows::taxi::routing::load_taxi_catalogs";
    let update = frame(&mut app, Update);
    if !named(&update) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    assert!(
        !update.names.values().any(|n| n == load),
        "{load} runs in a frame"
    );
    let startup = frame(&mut app, Startup);
    assert!(
        startup.names.values().any(|n| n == load),
        "{load} runs at startup"
    );
}

/// A cinematic begins at its fade's end (`0x527fe0`), called from the fading layer's paint
/// (`0x5ed120` at `0x5ed429`), whose layer (z 10.0, `0x5ed53e`) the paint (`0x4a8720`) draws after the
/// UI's (z 1.0, `0x495f97`): after the frame's `OnUpdate`, the camera and the UI render, and its
/// `CINEMATIC_START` (`0x527fec`) behind the begin, in the same frame.
#[test]
fn a_cinematic_begins_in_the_fade_layers_paint_after_the_ui_render() {
    use crate::game_plugins::schedule_tests::{census, SyncPoints};
    let mut app = census_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    if !update.systems.values().any(|s| s.name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let post = census(&mut app, bevy::app::PostUpdate, SyncPoints::Declared);
    let frame = [&update, &post];
    let begin = "::game_world::cinematic::start_pending";
    assert!(runs_before(
        &frame,
        "::ui_host::script::extract::tick_script",
        begin
    ));
    assert!(runs_before(&frame, "::game_world::cinematic::drive", begin));
    assert!(runs_before(
        &frame,
        "::ui_host::script::extract::paint_script",
        begin
    ));
    assert!(runs_before(
        &frame,
        begin,
        "::game_world::cinematic::feed_ui"
    ));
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

/// The world frame's idle's display update runs the drunk wobble ahead of the tracking walk
/// (`0x6deb30`: the wobble's read at `0x6deb45`, the walk at `0x6deb8c`), by a declared order.
#[test]
fn the_drunk_wobble_runs_ahead_of_the_tracking_walk_in_the_world_frames_idle() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    let idle = census(
        &mut app,
        IdleWork(IdleHandler::WorldFrame),
        SyncPoints::Declared,
    );
    if !idle
        .systems
        .values()
        .any(|s| s.name.ends_with("::wobble_mover"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    for walk in ["::follow::steer_follow", "::approach::steer_approach"] {
        assert!(
            declared_before(&idle, "::drunk::wobble_mover", walk),
            "the wobble runs ahead of {walk}"
        );
    }
}

/// A model pane draws in the frame's UI render (`0x495410` -> `0x960240` -> `0x95fc30`), the
/// model its `SetModel` made in that frame (`0x95f9c2`): the tile pass runs behind the paint's
/// walk, which publishes the panes' requests, and ahead of the composite of its cells.
#[test]
fn the_model_tiles_draw_behind_the_paints_walk() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    if !update.systems.values().any(|s| s.name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let post = census(&mut app, bevy::app::PostUpdate, SyncPoints::Declared);
    let frame = [&update, &post];
    assert!(runs_before(
        &frame,
        "::ui_host::script::extract::paint_script",
        "::ui_host::models::sync_tiles"
    ));
    assert!(runs_before(
        &frame,
        "::ui_host::models::sync_tiles",
        "::ui_host::models::compose_tiles"
    ));
}

/// Whether `a` runs before `b` by a declared order, the `…suffix` of one system each.
fn declared_before(c: &crate::game_plugins::schedule_tests::Census, a: &str, b: &str) -> bool {
    let one = |suffix: &str| {
        let hits: Vec<_> = c
            .systems
            .iter()
            .filter(|(_, s)| {
                let name = s.name.split('<').next();
                s.name.ends_with(suffix) || name.is_some_and(|n| n.ends_with(suffix))
            })
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(hits.len(), 1, "one `…{suffix}`");
        hits[0]
    };
    let (from, to) = (one(a), one(b));
    let mut next: HashMap<_, Vec<_>> = HashMap::new();
    for (x, y) in &c.dependencies {
        next.entry(*x).or_default().push(*y);
    }
    let (mut seen, mut stack) = (HashSet::new(), vec![from]);
    while let Some(n) = stack.pop() {
        for m in next.get(&n).into_iter().flatten() {
            if *m == to {
                return true;
            }
            if seen.insert(*m) {
                stack.push(*m);
            }
        }
    }
    false
}

/// Whether `a` runs before `b` in one frame, the `…suffix` of one system each: by a declared
/// order inside one schedule, or by the schedules' own order, `schedules` listed in run order.
fn runs_before(
    schedules: &[&crate::game_plugins::schedule_tests::Census],
    a: &str,
    b: &str,
) -> bool {
    let at = |suffix: &str| {
        let hits: Vec<usize> = schedules
            .iter()
            .enumerate()
            .filter(|(_, c)| c.systems.values().any(|s| s.name.ends_with(suffix)))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "one `…{suffix}` across the schedules");
        hits[0]
    };
    let (ia, ib) = (at(a), at(b));
    ia < ib || (ia == ib && declared_before(schedules[ia], a, b))
}

/// The water sounds' idle (`0x4d2390`) and the zone sounds' idle (`0x4c9910`) are their own idle
/// handlers, registered zone then water at equal priority (`0x4c9bd7`, `0x4d2747`), so the water
/// sounds run first (`0x4804f0`); the zone sounds' work holds the Lua music, the server's plays
/// and the scheduler, and none is left in the paint.
#[test]
fn the_sound_idles_are_their_own_handlers_in_registration_order() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    let water = census(
        &mut app,
        IdleWork(IdleHandler::WaterSounds),
        SyncPoints::Declared,
    );
    let zone = census(
        &mut app,
        IdleWork(IdleHandler::ZoneSounds),
        SyncPoints::Declared,
    );
    if !water
        .systems
        .values()
        .any(|s| s.name.ends_with("::drive_liquid_loop"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    for suffix in ["::lua_music", "::server_sounds", "::zone_audio"] {
        assert!(
            zone.systems.values().any(|s| s.name.ends_with(suffix)),
            "{suffix} runs in the zone sounds' idle"
        );
    }
    let post = census(&mut app, bevy::app::PostUpdate, SyncPoints::Declared);
    for suffix in ["::drive_liquid_loop", "::zone_audio", "::server_sounds"] {
        assert!(
            !post.systems.values().any(|s| s.name.ends_with(suffix)),
            "{suffix} is still in the paint"
        );
    }
    // The world entry registers the zone sounds' idle then the water sounds' at 0.0; the later
    // equal-priority registration runs first (`0x4c9bd7`, `0x4d2747`, `0x4804f0`).
    let mut world = bevy::prelude::World::new();
    world.init_resource::<IdleList>();
    world.insert_resource(crate::run_mode::CaptureMode);
    world.insert_resource(bevy::prelude::State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::script::PendingEntryUiLoad);
    crate::ui_host::script::run_pending_entry_load(&mut world);
    assert_eq!(
        world.resource::<IdleList>().order(),
        [
            IdleHandler::Movement,
            IdleHandler::Client,
            IdleHandler::WaterSounds,
            IdleHandler::ZoneSounds,
        ],
        "the world entry registers zone sounds then water sounds; the later one runs first"
    );
}

/// The world update's and the layer update's orders that 12340's calls set: the missed arrivals'
/// log after the objects' display and ahead of the world state UI timers (`0x703b00` at
/// `0x4faa88`, `0x5488f0` at `0x4fabbc`), the seat before the
/// pose the projection reads (`0x607b00` at `0x4fa7bc`, `0x5fe880` at `0x4fa812`), the art scope
/// and the WMO claims before the locate's readers (`0x795d40` at `0x783381`), the breath ahead of
/// the keys (`0x71fa90` at `0x73dadc`), the rides on the swapped rig (`0x74b130` at `0x4fa7ae`),
/// the beams after the missiles (`0x703b00` at `0x4faa88`), the materials' animation after the
/// alphas (`0x821a20` at `0x79ac13`), a freeze's rate (`0x6f80b0`) before the tint (`0x720db0` at
/// `0x73dc1a`) before the fade (`0x744030` at `0x73dc4e`), the cast's dest bursts (`0x80e1b0`) before the in-transit
/// list (`0x804c10` at `0x4faa9b`), the missiles' models before the dest casts' (`0x703b00` at
/// `0x4faa88`, `0x804d20` at `0x4faa93`), a model's keys before its completion (`0x830fb0` at
/// `0x8323bf`, `0x82e790` at `0x8323dc`), a ground effect's arming before its first tick (`0x704f60`
/// at `0x70532d`), the shade before the detail doodads' refill (`0x7a06a0` at `0x7a1e44`, `0x7b2a80`
/// at `0x79a946`) and the viewer before its focus (`0x780860` at `0x783209`).
#[test]
fn the_world_and_layer_updates_run_in_their_call_order() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    if !update
        .systems
        .values()
        .any(|s| s.name.ends_with("::set_world_camera"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let order = [
        // The missed arrivals log in the world update's missile lists, ahead of its world state UI
        // timers (`0x703b00` at `0x4faa88`, `0x5488f0` at `0x4fabbc`); the render's time advance
        // fires the units' keys after both, and their impacts raise `UNIT_COMBAT` in it (`0x4f8ea0`
        // at `0x4fb03d`, `0x81c9c0` at `0x79ac08`).
        (
            "::spell::combat_log::log_missile_misses",
            "::windows::notices::world_state_ui_timers",
        ),
        (
            "::windows::notices::world_state_ui_timers",
            "::units::scene_keys::fire_scene_anim_keys",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::creature_anim::impact::route_swing_impacts",
        ),
        // The refusal's line (`0x6d5eb0`) shows ahead of what the units' keys raise.
        (
            "::spell::swing_refusal::show_swing_refusal",
            "::units::creature_anim::impact::route_swing_impacts",
        ),
        // The pre-animate's breath (`0x71fa90` at `0x73dadc`) reads the area this frame's world
        // update located (`0x795d40` at `0x783381`), ahead of the keys.
        (
            "::terrain_stream::queries::update_current_area",
            "::units::creature_anim::breath::classify_breath",
        ),
        // A unit's keys fire on this frame's room walk (`0x793270` at `0x79a30b`), whose views the
        // world update's locate set.
        (
            "::portal_walk::compute_wmo_pvs",
            "::units::scene_keys::fire_scene_anim_keys",
        ),
        (
            "::units::creature_anim::breath::classify_breath",
            "::units::scene_keys::fire_scene_anim_keys",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::creature_anim::drive_nock_latch",
        ),
        // The trajectory update (`0x6fe7e0` at `0x4fabb2`) sends on the release keys the last
        // frame's render fired: it runs ahead of this frame's.
        (
            "::units::vehicle::shot::send_trajectory_casts",
            "::units::scene_keys::fire_scene_anim_keys",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::creature_anim::breath::fire_breath",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::ranged_flex::flex_ranged_props",
        ),
        // A release key latches its position inside its handler (`0x715a50` at `0x732e00`,
        // `0x732f49`): after the `$BWR` prop arm (`0x732f28`), ahead of the ammo detach
        // (`0x732f66`).
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::entities::missile::latch_release_keys",
        ),
        (
            "::units::ranged_flex::flex_ranged_props",
            "::units::entities::missile::latch_release_keys",
        ),
        (
            "::units::entities::missile::latch_release_keys",
            "::units::creature_anim::drive_nock_latch",
        ),
        // The unit's display update launches a latch from the frame before (`0x72df00` at
        // `0x7343f7` in `0x734390`, from the objects pass `0x4d4b30` at `0x4faa74`), after the
        // wire's queue.
        (
            "::units::entities::missile::spawn_missiles",
            "::units::entities::missile::release_missiles",
        ),
        (
            "::units::entities::missile::release_missiles",
            "::units::scene_keys::fire_scene_anim_keys",
        ),
        (
            "::player::controller::seat",
            "::camera_step::set_world_camera",
        ),
        (
            "::art_scope::track_art_scope",
            "::units::entities::scope_entity_art",
        ),
        (
            "::wmo_portal::interior::track_current_interior",
            "::portal_walk::compute_wmo_pvs",
        ),
        // The draw commits the words an object's step left on its node (`0x7a1e90`, `0x7c1730`).
        (
            "::entity_shade::update_ground_shade",
            "::interior::fold_node_light",
        ),
        // The objects' shade sample (`0x7a06a0` at `0x7a1e44`) runs in the world update, ahead
        // of the scene render's visibility authority.
        (
            "::entity_shade::update_ground_shade",
            "::model_visibility::apply_model_visibility",
        ),
        (
            "::entity_shade::update_ground_shade",
            "::rig_anim::player::advance_anim_clock",
        ),
        (
            "::spell::aura_visual::apply_aura_alpha",
            "::doodad_anim::mat_anim::tick_anim_materials",
        ),
        (
            "::units::entities::live_display::refresh_live_display",
            "::units::vehicle::ride::ride_seats",
        ),
        (
            "::units::entities::missile::move_missiles",
            "::units::entities::chain_beam::spawn_chain_beams",
        ),
        // A missile's room is found where its flight step put it (`0x701cdb`).
        (
            "::units::entities::missile::move_missiles",
            "::units::entities::missile::StuckMissile>)>>",
        ),
        (
            "::units::entities::missile::StuckMissile>)>>",
            "::wmo_portal::interior::track_unit_interiors",
        ),
        (
            "::spell::aura_visual::apply_aura_anim_rate",
            "::spell::aura_visual::apply_aura_tint",
        ),
        (
            "::spell::aura_visual::apply_aura_tint",
            "::spell::aura_visual::apply_aura_alpha",
        ),
        (
            "::dest_fx::spawn_ground_bursts",
            "::dest_fx::arm_ground_effects",
        ),
        (
            "::dest_fx::arm_ground_effects",
            "::dest_fx::tick_shard_emitters",
        ),
        (
            "::missile::attach_missile_models",
            "::dest_fx::attach_ground_fx_models",
        ),
        (
            "::spell_fx::fire_fx_anim_events",
            "::spell_fx::lifecycle::advance_fx_anim",
        ),
        (
            "::entity_shade::update_ground_shade",
            "::terrain_stream::rescatter_clutter",
        ),
        (
            "::world_focus::publish_viewer",
            "::world_focus::publish_view_focus",
        ),
    ];
    let post = census(&mut app, bevy::app::PostUpdate, SyncPoints::Declared);
    let mut missing: Vec<String> = order
        .iter()
        .filter(|(a, b)| !runs_before(&[&update, &post], a, b))
        .map(|(a, b)| format!("{a} before {b}"))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "the world update's order: {missing:#?}");
}

/// `PostUpdate`'s world update and the render's scene run in 12340's order: the doodads' gate on
/// the camera's projection (`0x5fe880` at `0x4fa812`) and the shadow's aim off day and night
/// (`0x7816f0` at `0x783394`) in the world update, ahead of the scene render (`0x79a870`); there,
/// the sorted models' update (`0x793450` at `0x79ab2f`), which models animate (`0x823f10` at
/// `0x793551`), each object's fade (`0x744030` at `0x73dc4e`) and its unit's tilt (`0x7197d0` at
/// `0x71fed0`), ahead of the time advance (`0x81c9c0` at `0x79ac08`); the bones' tracks
/// (`0x828680` at `0x82f82a`) before the procedural turns (`0x8272f0`); the frustum (`0x984240` at
/// `0x79a8d4`) and the cull (`0x79a790` at `0x79aa56`) before the joints, the seated marker
/// (`0x82e550` at `0x830956`) before the faced cards, the bones before the emitters (`0x82d2f0` at
/// `0x830943`); the sky (`0x7f09b0` at `0x79acbc`)
/// in its draw order after it; and the models' draw callbacks and the spell visuals' lines
/// (`0x823cb0` at `0x4f911d`, `0x7f9ec0` at `0x4f91d9`) last.
#[test]
fn the_scene_runs_in_its_render_order() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    // `Update`'s systems register the resources the class table names.
    census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    if !post
        .systems
        .values()
        .any(|s| s.name.ends_with("::face_billboards"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let order = [
        (
            "::ext_shadow::aim_shadow_light",
            "::units::creature_anim::lod::gate_rig_animation",
        ),
        (
            "::model_fade::publish_model_alpha",
            "::doodad_anim::gate_doodad_anim",
        ),
        (
            "::ext_shadow::aim_shadow_light",
            "::units::entities::conform::conform_units",
        ),
        (
            "::units::creature_anim::lod::gate_rig_animation",
            "::rig_anim::player::advance_anim_clock",
        ),
        (
            "::units::entities::conform::conform_units",
            "::rig_anim::player::advance_anim_clock",
        ),
        (
            "::ui_host::world_backdrop::retarget_world_camera",
            "::doodad_anim::gate_doodad_anim",
        ),
        (
            "::ext_shadow::mute_world_casters",
            "::doodad_anim::gate_doodad_anim",
        ),
        (
            "::ext_shadow::aim_shadow_light",
            "::rig_anim::player::advance_anim_clock",
        ),
        (
            "::rig_anim::player::advance_anim_clock",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (
            "::rig_anim::global_seq::apply_global_sequences",
            "::units::creature_anim::twist::apply_body_twist",
        ),
        (
            "::rig_anim::global_seq::apply_global_sequences",
            "::units::creature_anim::wheels::spin_wheels",
        ),
        // A wound off an effect's key, behind the clocks' step and ahead of the pose (`0x81c9cd`).
        (
            "::rig_anim::player::advance_anim_clock",
            "::units::creature_anim::driver::wound::play_key_wounds",
        ),
        (
            "::units::creature_anim::driver::wound::play_key_wounds",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        // The movers' places, then the culls and keys that read them, then the animate, which
        // places every part ahead of the draw's walk (`0x79a790`, `0x821a20`, `0x821ea3`).
        (
            "::rig_anim::place::place_movers",
            "::scene_cull::cull_scene_anim_list",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::rig_anim::animate::animate_models",
        ),
        (
            "::rig_anim::pose::evaluate_rig_poses",
            "::rig_anim::animate::animate_models",
        ),
        (
            "::rig_anim::animate::animate_models",
            "::billboard::face_billboards",
        ),
        (
            "::rig_anim::animate::animate_models",
            "::model_render::classify_water_side",
        ),
        (
            "::rig_anim::animate::animate_models",
            "::model_visibility::apply_model_visibility",
        ),
        (
            "::model_fade::publish_model_alpha",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (
            "::units::quest_markers::re_seat_cards",
            "::billboard::face_billboards",
        ),
        (
            "::billboard::face_billboards",
            "::particles::sim::simulate_particles",
        ),
        (
            "::billboard::face_billboards",
            "::ribbons::simulate_ribbons",
        ),
        (
            "::rig_anim::animate::animate_models",
            "::ground_fx::update_ground_fx_decals",
        ),
        (
            "::particles::model::update_model_particles",
            "::sun::follow::follow_stars",
        ),
        // The portal lists (`0x79ac78`), off the frame's group culls, ahead of the sky (`0x79acbc`).
        (
            "::scene_cull::cull_scene_anim_list",
            "::portal_paint::paint_portal_views",
        ),
        (
            "::portal_paint::paint_portal_views",
            "::sun::follow::follow_stars",
        ),
        ("::sun::follow::follow_stars", "::sun::follow::follow_sun"),
        ("::sun::follow::follow_sun", "::sun::follow::follow_moons"),
        ("::sun::follow::follow_moons", "::sky::follow_camera"),
        ("::sky::follow_camera", "::clouds::layer::follow_cloud_dome"),
        (
            "::clouds::layer::follow_cloud_dome",
            "::skybox::follow_camera",
        ),
        (
            "::skybox::follow_camera",
            "::units::bowstring::draw_bowstrings",
        ),
        (
            "::skybox::follow_camera",
            "::units::fishing_line::draw_fishing_lines",
        ),
        (
            "::skybox::follow_camera",
            "::units::weapon_trail::draw_weapon_trails",
        ),
        (
            "::skybox::follow_camera",
            "::chain_beam::simulate_chain_beams",
        ),
        (
            "::particles::model::update_model_particles",
            "::target::highlight::apply_highlight",
        ),
        // The unit's pre-animate tint and the scene render's head refill run ahead of the advance
        // (`0x720db0` at `0x73dc1a`, `0x7b2a80` at `0x79a946`).
        (
            "::spell::aura_visual::apply_aura_tint",
            "::rig_anim::player::advance_anim_clock",
        ),
        (
            "::terrain_stream::rescatter_clutter",
            "::units::entities::conform::conform_units",
        ),
        (
            "::terrain_stream::rescatter_clutter",
            "::rig_anim::player::advance_anim_clock",
        ),
        // The scene render's animate batch-alpha lane: the advance and the key handlers leave the
        // sequence and seek the sample reads; every consumer follows the sample, and the
        // visibility authority skips on the composed product (`0x821ea3`-`0x821efd`).
        (
            "::rig_anim::player::advance_anim_clock",
            "::doodad_anim::mat_anim::sample_mat_anim",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::doodad_anim::mat_anim::sample_mat_anim",
        ),
        (
            "::units::ranged_flex::flex_ranged_props",
            "::doodad_anim::mat_anim::sample_mat_anim",
        ),
        (
            "::doodad_anim::mat_anim::sample_mat_anim",
            "::model_fade::apply_render_fade",
        ),
        (
            "::doodad_anim::mat_anim::sample_mat_anim",
            "::model_visibility::apply_model_visibility",
        ),
        (
            "::model_fade::apply_render_fade",
            "::model_render::classify_water_side",
        ),
        (
            "::model_fade::apply_render_fade",
            "::units::entities::apply_unit_mat_alpha",
        ),
        (
            "::model_render::classify_water_side",
            "::model_visibility::apply_model_visibility",
        ),
        (
            "::units::entities::apply_unit_mat_alpha",
            "::spell::aura_visual::apply_aura_alpha",
        ),
        (
            "::spell::aura_visual::apply_aura_alpha",
            "::player::camera::apply_self_model_fade",
        ),
        (
            "::player::camera::apply_self_model_fade",
            "::model_visibility::apply_model_visibility",
        ),
    ];
    let mut missing: Vec<String> = order
        .iter()
        .filter(|(a, b)| !declared_before(&post, a, b))
        .map(|(a, b)| format!("{a} before {b}"))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "the scene's order: {missing:#?}");
}

/// The culls set or stop the animate list (`0x79a790` at `0x79aa56`) ahead of the animate's effect
/// pass that walks it (`0x821bee`-`0x821c07`, inside `0x821a20` at `0x79ac13`), so the emitters and
/// ribbons tick on this frame's verdict.
#[test]
fn the_effects_tick_on_this_frames_animate_list_verdict() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    if !post
        .systems
        .values()
        .any(|s| s.name.ends_with("::cull_scene_anim_list"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let culls = "::scene_cull::cull_scene_anim_list";
    for effects in [
        "::particles::sim::simulate_particles",
        "::ribbons::simulate_ribbons",
    ] {
        assert!(
            declared_before(&post, culls, effects),
            "{culls} before {effects}"
        );
    }
}

/// The scene render (`0x79a870`) walks the keys before it poses and draws: the sorted models
/// (`0x793450` at `0x79ab2f`) with the units' pre-animate (`0x71fa90` at `0x73dadc`), then the time
/// advance (`0x81c9c0` at `0x79ac08`), which steps the clocks and fires the keys into their
/// handlers, then the animate (`0x821a20` at `0x79ac13`) and the models' draw callbacks
/// (`0x823cb0` at `0x4f911d`); the kit play's shakes come from the world update ahead of the keys
/// (`0x73b140` at `0x73b4f7`), and the idle's zone sounds ahead of the paint (`0x4c9910`).
#[test]
fn the_key_walk_runs_before_the_animate_and_the_draws() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    if !post
        .systems
        .values()
        .any(|s| s.name.ends_with("::fire_scene_anim_keys"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let keys = "::units::scene_keys::fire_scene_anim_keys";
    let order = [
        (
            "::units::creature_anim::lod::gate_rig_animation",
            "::units::creature_anim::breath::classify_breath",
        ),
        (
            "::units::entities::conform::conform_units",
            "::units::creature_anim::breath::classify_breath",
        ),
        (
            "::units::creature_anim::breath::classify_breath",
            "::rig_anim::player::advance_anim_clock",
        ),
        ("::rig_anim::player::advance_anim_clock", keys),
        ("::player::camera_shake::fire_kit_shakes", keys),
        (keys, "::units::ranged_flex::flex_ranged_props"),
        (
            "::units::ranged_flex::flex_ranged_props",
            "::units::entities::missile::latch_release_keys",
        ),
        (
            "::units::entities::missile::latch_release_keys",
            "::units::creature_anim::drive_nock_latch",
        ),
        (
            "::units::creature_anim::drive_nock_latch",
            "::units::ranged_flex::reset_ranged_props_on_unnock",
        ),
        (
            "::units::ranged_flex::reset_ranged_props_on_unnock",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        // The units' key handlers run their effects whole (`0x732650`): what each starts is posed by
        // the animate behind the walk (`0x821a20` at `0x79ac13`).
        (
            "::units::vehicle::passenger::answer_vehicle_keys",
            "::units::creature_anim::driver::play_keys",
        ),
        (
            "::units::creature_anim::impact::route_swing_impacts",
            "::units::creature_anim::driver::play_keys",
        ),
        (
            "::units::creature_anim::driver::play_keys",
            "::units::creature_anim::blood::blood_spurts",
        ),
        (
            "::units::creature_anim::blood::blood_spurts",
            "::units::entities::spell_fx::play_key_fx",
        ),
        (
            "::units::creature_anim::breath::fire_breath",
            "::units::entities::spell_fx::play_key_fx",
        ),
        (
            "::units::entities::spell_fx::play_key_fx",
            "::units::entities::spell_fx::attach_key_fx",
        ),
        (
            "::units::entities::spell_fx::attach_key_fx",
            "::units::entities::spell_fx::fire_key_fx_starts",
        ),
        (
            "::units::footstep_spray::spray_footsteps",
            "::units::entities::dest_fx::spawn_key_bursts",
        ),
        (
            "::units::entities::dest_fx::spawn_key_bursts",
            "::units::entities::dest_fx::attach_key_bursts",
        ),
        (
            "::units::entities::spell_fx::fire_key_fx_starts",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (
            "::units::entities::dest_fx::attach_key_bursts",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (
            "::units::creature_anim::driver::play_keys",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (
            "::units::creature_anim::drive_nock_latch",
            "::units::bowstring::draw_bowstrings",
        ),
        // A model's completion is queued behind its keys (`0x8323dc` after `0x8323bf`) and called
        // in the advance (`0x832415`), the re-arm ahead of the animate.
        (keys, "::game_world::go_anim::retire_transient_anim"),
        (
            "::game_world::go_anim::retire_transient_anim",
            "::game_world::go_anim::drive_go_anim",
        ),
        (
            "::game_world::go_anim::drive_go_anim",
            "::rig_anim::pose::evaluate_rig_poses",
        ),
        (keys, "::units::bowstring::draw_bowstrings"),
        (keys, "::units::fishing_line::draw_fishing_lines"),
        (keys, "::units::weapon_trail::draw_weapon_trails"),
        (keys, "::player::camera_shake::fire_shakes"),
        (keys, "::sound::footsteps::footstep_sounds"),
    ];
    let mut missing: Vec<String> = order
        .iter()
        .filter(|(a, b)| !declared_before(&post, a, b))
        .map(|(a, b)| format!("{a} before {b}"))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "the scene's key walk: {missing:#?}");
}

/// The paint's render runs in 12340's sub-order: the font engine and the channel teardown ahead
/// of the paint; the kit play's shakes (`0x73b140` at `0x73b4f7`) before the scene's keys
/// (`0x81c9c0` at `0x79ac08`), those before the sounds and shakes that read them; the world text
/// (`0x7e5140` at `0x4fb042`) under the bubbles in the append lane; the names' seat (`0x7e6480`
/// at `0x4fb036`) ahead of the world render (`0x4f8ea0` at `0x4fb03d`); Bevy's own `Update`
/// systems after the loop's every slot.
#[test]
fn the_render_runs_in_its_sub_order() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, bevy::app::PostUpdate, SyncPoints::Declared);
    if !post
        .systems
        .values()
        .any(|s| s.name.ends_with("::fire_scene_anim_keys"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let update_order = [
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::sound::anim_events::route_anim_events",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::player::camera_shake::fire_shakes",
        ),
        (
            "::player::camera_shake::fire_kit_shakes",
            "::player::camera_shake::fire_shakes",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::sound::anim_events::route_anim_events",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::sound::footsteps::footstep_sounds",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::player::camera_shake::fire_shakes",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::footprints::spawn_footprints",
        ),
        (
            "::units::scene_keys::fire_scene_anim_keys",
            "::units::footstep_spray::spray_footsteps",
        ),
        (
            "::units::footstep_spray::spray_footsteps",
            "::rig_anim::pose::step_anim_players",
        ),
        (
            "::sound::emitter_pool::follow_and_release_emitters",
            "::sound::anim_events::route_anim_events",
        ),
        (
            "::sound::combat::combat_sounds",
            "::sound::emitter_pool::pump_emitters",
        ),
        (
            "::units::combat_text::float_combat_text",
            "::units::chat_bubble::draw_bubbles",
        ),
        (
            "::units::chat_bubble::draw_bubbles",
            "::ui_host::models::compose_tiles",
        ),
        // The world frame's render callback, its update's last event and its scene's time advance
        // (`0x4faf90`), ahead of the model panes' (`0x95fc30`) and the minimap's (`0x581e80`),
        // which the frames above it queue (`0x495410`).
        (
            "::windows::notices::world_state_ui_timers",
            "::ui_host::script::extract::paint_script",
        ),
        (
            "::rig_anim::pose::step_anim_players",
            "::ui_host::script::extract::paint_script",
        ),
        // The movie's timing in its frame's render callback, as the batches render (`0x95f340`
        // queues `0x95f2e0` at `0x95f362`), after the walk and the batches' build.
        (
            "::ui_host::script::extract::paint_script",
            "::windows::movie::player::drive_movie",
        ),
        (
            "::ui_host::models::compose_tiles",
            "::host::pipe_warm::warm_ui_quad_lane",
        ),
    ];
    let post_order = [
        (
            "::units::nameplates::place_nameplates",
            "::units::raid_marks::place_raid_marks",
        ),
        (
            "::units::raid_marks::place_raid_marks",
            "::weather::precip::push_precip",
        ),
    ];
    let mut missing: Vec<String> = update_order
        .iter()
        .chain(post_order.iter())
        .filter(|(a, b)| !runs_before(&[&update, &post], a, b))
        .map(|(a, b)| format!("{a} before {b}"))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "the render's sub-order: {missing:#?}");
    // The GameObject dispatcher handles each key's every arm in one callback, so its display-slot
    // arm runs inside the router's walk of the stream, never as a second pass over it.
    let second_pass: Vec<_> = update
        .systems
        .values()
        .filter(|s| s.name.contains("::sound::gameobject::"))
        .map(|s| s.name.clone())
        .collect();
    assert!(second_pass.is_empty(), "a second key pass: {second_pass:?}");
    // The engine's own `Update` work runs after the loop's last slot, so none races a slot's.
    let ours = |k| update.name(k).starts_with("benilla_");
    let raced: Vec<_> = update
        .conflicts
        .iter()
        .filter(|(a, b, _)| ours(*a) != ours(*b))
        .map(|(a, b, _)| format!("{} <-> {}", update.name(*a), update.name(*b)))
        .collect();
    assert!(raced.is_empty(), "the engine against the loop: {raced:#?}");
}

/// The scene cull is the frame's only visibility pass: Bevy's hierarchy propagation, draw flag
/// reset, per-view check, hidden sweep and light caster checks are out of the client's schedule,
/// and the fills that read the cull's answers are in it.
#[test]
fn the_scene_cull_is_the_only_visibility_pass() {
    let mut app = census_client();
    let post = frame(&mut app, PostUpdate);
    if !named(&post) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let runs = |path: &str| {
        post.order
            .iter()
            .any(|k| post.names[&NodeId::System(*k)].split('<').next() == Some(path))
    };
    let left: Vec<_> = [
        "bevy_camera::visibility::visibility_propagate_system",
        "bevy_camera::visibility::reset_view_visibility",
        "bevy_camera::visibility::check_visibility",
        "bevy_camera::visibility::mark_newly_hidden_entities_invisible",
        "bevy_light::check_dir_light_mesh_visibility",
        "bevy_light::check_point_light_mesh_visibility",
    ]
    .into_iter()
    .filter(|path| runs(path))
    .collect();
    assert!(left.is_empty(), "Bevy's passes still run: {left:?}");
    for path in [
        "benilla_scene::scene_draw::world_view::fill_world_views",
        "benilla_scene::scene_draw::casters::fill_cascade_casters",
        "benilla_scene::scene_draw::layers::fill_layer_views",
    ] {
        assert!(runs(path), "{path} fills the views");
    }
}

/// What the world's views draw is settled when they are filled: a system that shows or hides an
/// entity after that works on a layer view's subjects, which fill later, or on none drawn there.
#[test]
fn nothing_shows_or_hides_a_world_subject_after_the_views_fill() {
    let mut app = census_client();
    let shown = app.world_mut().register_component::<Visibility>();
    let order = post_run_order(&mut app);
    if !order.iter().any(|(name, ..)| name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let fill = order
        .iter()
        .position(|(name, ..)| name.ends_with("::scene_draw::world_view::fill_world_views"))
        .expect("the world views' fill runs");
    let late: Vec<&str> = order[fill..]
        .iter()
        .filter(|(name, _, access, exclusive)| {
            !exclusive
                && name.starts_with("benilla")
                && writes_of(access).is_none_or(|w| w.contains(&shown))
        })
        .map(|(name, ..)| name.as_str())
        .collect();
    assert_eq!(
        late, LATE_SHOWS,
        "each shows or hides after the world's fill"
    );
}

/// The views' fill takes the verdict the model walk read (`0x821c7f` tests the draw bits the culls
/// set at `0x793188`), so nothing between the two shows or hides what stands over a batch.
#[test]
fn nothing_shows_or_hides_a_body_between_the_model_walk_and_the_views_fill() {
    let mut app = census_client();
    let shown = app.world_mut().register_component::<Visibility>();
    let kept = app
        .world_mut()
        .register_component::<benilla_world::scene_list::SceneKept>();
    let order = post_run_order(&mut app);
    if !order.iter().any(|(name, ..)| name.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let at = |path: &str| {
        order
            .iter()
            .position(|(name, ..)| name.ends_with(path))
            .unwrap_or_else(|| panic!("{path} runs"))
    };
    let walk = at("::model_visibility::apply_model_visibility");
    let fill = at("::scene_draw::world_view::fill_world_views");
    assert!(walk < fill, "the walk leaves the fill its batches");
    let between: BTreeSet<&str> = order[walk + 1..fill]
        .iter()
        .filter(|(_, _, access, exclusive)| {
            !exclusive && writes_of(access).is_none_or(|w| w.contains(&shown) || w.contains(&kept))
        })
        .map(|(name, ..)| name.as_str())
        .collect();
    assert_eq!(
        between,
        BTreeSet::from(WALK_TO_FILL_SHOWS),
        "each moves a verdict the fill holds"
    );
}

/// What the park and the model walk take up is drawn that frame (`0x821a20` reads the flag and the
/// alpha as it draws): the park, the walk, the take-up and the views' fill run in a declared order,
/// which applies the commands of each before the next.
#[test]
fn a_mesh_taken_up_by_the_walk_lands_before_the_views_fill() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    let (park, walk, taken, fill) = (
        "::model_render::park::park_hidden_parts",
        "::model_visibility::apply_model_visibility",
        "::model_render::take_up_shown",
        "::scene_draw::world_view::fill_world_views",
    );
    if !post.systems.values().any(|s| s.name.ends_with(walk)) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    assert!(declared_before(&post, park, walk), "the park, the walk");
    assert!(declared_before(&post, walk, taken), "the walk, the take-up");
    assert!(declared_before(&post, taken, fill), "the take-up, the fill");
}

/// The systems that write a `Visibility` between the model walk and the views' fill, each on
/// entities no model batch is or hangs under: the particles' model instances and the pipeline
/// warm-up's own meshes.
const WALK_TO_FILL_SHOWS: [&str; 3] = [
    "benilla_app::host::pipe_warm::run_warm_pass",
    "benilla_world::particles::model::update_model_particles",
    "benilla_world::particles::sim::simulate_particles",
];

/// The systems that write a `Visibility` after the world views fill, each on a layer's subjects:
/// a model frame's batches, which its frame's relight hides until their lit twin is ready, and the
/// booths' alpha floor.
const LATE_SHOWS: &[&str] = &[
    "benilla_app::ui_host::portrait::frame_units::frame_lights",
    "benilla_app::ui_host::portrait::booth::push_booth_mat_alpha",
];

/// One schedule's systems with their slot and their declared access, read off the graph before it
/// builds, and whether it is exclusive (`&mut World`, no declared access).
fn slotted_access(
    app: &mut App,
    label: impl ScheduleLabel,
) -> Vec<(String, Option<&'static str>, bevy::ecs::query::Access, bool)> {
    app.world_mut()
        .schedule_scope(label.intern(), |world, schedule| {
            schedule.graph_mut().systems.initialize(world);
            let graph = schedule.graph();
            let slot_of_set: HashMap<NodeId, &'static str> = slots()
                .into_iter()
                .filter_map(|(name, set)| {
                    graph
                        .system_sets
                        .get_key(set)
                        .map(|k| (NodeId::Set(k), name))
                })
                .collect();
            let hierarchy = graph.hierarchy().graph();
            graph
                .systems
                .iter()
                .map(|(key, system, _)| {
                    let mut slot = None;
                    let (mut stack, mut seen) = (vec![NodeId::System(key)], BTreeSet::new());
                    while let Some(n) = stack.pop() {
                        if !seen.insert(n) {
                            continue;
                        }
                        if let Some(s) = slot_of_set.get(&n) {
                            slot = Some(*s);
                        }
                        stack.extend(hierarchy.neighbors_directed(n, Direction::Incoming));
                    }
                    let access = graph
                        .systems
                        .get(key)
                        .map(|s| s.access.combined_access().clone())
                        .unwrap_or_default();
                    (
                        system.name().to_string(),
                        slot,
                        access,
                        system.is_exclusive(),
                    )
                })
                .collect()
        })
}

/// The world update's steps a minimized window stops (`0x4a875f`).
const STOPPED_WHILE_MINIMIZED: &[&str] = &[
    "World/Listener",
    "World/DayNight",
    "World/Tail",
    "World/Facing",
    "World/StateTimers",
];

/// The stopped steps' exclusive systems, whose reads no access declares: each polls state that
/// waits for it, and takes no message.
const STOPPED_EXCLUSIVES: &[&str] = &[
    "benilla_app::windows::notices::world_state_ui_timers",
    "benilla_app::units::vehicle::shot::send_trajectory_casts",
];

/// A step a minimized window stops reads no message: one written while it stands would be dropped
/// two frames on, and the restored window would never see it.
#[test]
fn a_step_the_minimize_stops_takes_no_message() {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let systems = slotted_access(&mut app, Update);
    let messages: Vec<_> = app
        .world()
        .components()
        .iter_registered()
        .filter(|c| c.name().to_string().contains("messages::Messages<"))
        .map(|c| c.id())
        .collect();
    assert!(!messages.is_empty());
    let (mut readers, mut exclusives, mut seen) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
    for (name, slot, access, exclusive) in systems {
        let Some(slot) = slot.filter(|s| STOPPED_WHILE_MINIMIZED.contains(s)) else {
            continue;
        };
        seen.insert(slot);
        if exclusive {
            exclusives.insert(name);
        } else if messages
            .iter()
            .any(|id| access.has_resource_read(*id) && !access.has_resource_write(*id))
        {
            readers.push(format!("{slot}: {name}"));
        }
    }
    assert_eq!(seen.len(), STOPPED_WHILE_MINIMIZED.len(), "{seen:?}");
    assert!(readers.is_empty(), "{readers:#?}");
    assert_eq!(
        exclusives,
        STOPPED_EXCLUSIVES.iter().map(|s| s.to_string()).collect()
    );
}

/// Minimized, the world update's own steps stand, and the timers, input, packets, idle and the
/// steps the handlers feed go on; the restored window runs them all.
#[test]
fn a_minimized_window_stops_the_world_update_and_nothing_ahead_of_it() {
    #[derive(Resource, Default)]
    struct Ran(Vec<&'static str>);
    fn ran(step: &'static str) -> impl FnMut(ResMut<Ran>) {
        move |mut ran| ran.0.push(step)
    }
    let mut app = fixture_app(|app| {
        app.init_resource::<Ran>()
            .init_resource::<crate::host::video::WindowMinimized>()
            .add_systems(
                Update,
                (
                    ran("timers").in_set(GameLoop::Timers),
                    ran("input").in_set(GameLoop::Input),
                    ran("net").in_set(GameLoop::Net),
                    ran("objects").in_set(WorldStep::Objects),
                    ran("day and night").in_set(WorldStep::DayNight),
                    ran("facing").in_set(WorldStep::Facing),
                    ran("state timers").in_set(WorldStep::StateTimers),
                ),
            )
            .add_systems(IdleWork(IdleHandler::Glue), ran("idle"));
    });
    let mut pass = |minimized: bool| {
        app.world_mut()
            .resource_mut::<crate::host::video::WindowMinimized>()
            .0 = minimized;
        app.update();
        std::mem::take(&mut app.world_mut().resource_mut::<Ran>().0)
    };
    let all = [
        "timers",
        "input",
        "net",
        "idle",
        "objects",
        "day and night",
        "facing",
        "state timers",
    ];
    assert_eq!(pass(false), all);
    assert_eq!(pass(true), all[..5]);
    assert_eq!(pass(false), all);
}

/// `PostUpdate`'s systems in the order the built schedule runs them, each with its slot, its
/// declared access and whether it is exclusive. Every conflicting pair there is ordered (its
/// ambiguity ceiling is 0), so the built order is the declared one for any pair that shares data.
fn post_run_order(app: &mut App) -> Vec<(String, Option<&'static str>, Access, bool)> {
    let rows = slotted_access(app, PostUpdate);
    app.world_mut()
        .schedule_scope(PostUpdate.intern(), |world, schedule| {
            let keys: Vec<SystemKey> = schedule.graph().systems.iter().map(|(k, ..)| k).collect();
            let mut settings = schedule.get_build_settings();
            settings.auto_insert_apply_deferred = false;
            schedule.set_build_settings(settings);
            schedule.initialize(world).expect("the schedule builds");
            let at: HashMap<SystemKey, usize> =
                keys.into_iter().enumerate().map(|(i, k)| (k, i)).collect();
            schedule
                .systems()
                .expect("initialized")
                .map(|(k, _)| rows[at[&k]].clone())
                .collect()
        })
}

/// What a system's access writes, or `None` when it may write anything.
fn writes_of(access: &Access) -> Option<BTreeSet<bevy::ecs::component::ComponentId>> {
    use bevy::ecs::query::ComponentAccessKind;
    let kinds = access.try_iter_component_access().ok()?;
    let mut written: BTreeSet<_> = kinds
        .filter_map(|k| match k {
            ComponentAccessKind::Exclusive(id) => Some(id),
            _ => None,
        })
        .collect();
    written.extend(access.resource_writes());
    Some(written)
}

/// Whether a reader takes any of `written` (`None`: everything); an exclusive system lends the
/// `World` to what it runs, which reads any of it.
fn reads_any(
    access: &Access,
    exclusive: bool,
    written: Option<&BTreeSet<bevy::ecs::component::ComponentId>>,
) -> bool {
    let Some(written) = written else {
        return true;
    };
    !written.is_empty()
        && (exclusive
            || access.has_read_all_components()
            || access.has_read_all_resources()
            || written
                .iter()
                .any(|id| access.has_component_read(*id) || access.has_resource_read(*id)))
}

/// The render's systems that run ahead of a writer of the world update and read what it writes:
/// each reads that value a frame old. A render system in `Update` runs ahead of every one in
/// `PostUpdate`; one in `PostUpdate` ahead of those its built order puts after it.
fn render_readers_of_the_world_update(app: &mut App) -> Vec<String> {
    let post = post_run_order(app);
    let update = slotted_access(app, Update);
    // The idle's leftovers (`Render/Ahead`) run ahead of the paint, as 12340's idle does.
    let render_step = |slot: &Option<&'static str>| {
        slot.is_some_and(|s| {
            (s.starts_with("Render/") && s != "Render/Ahead") || s == "Post/Present"
        })
    };
    // The world update's engine half: its steps.
    let writer = |_name: &str, slot: &Option<&'static str>| {
        matches!(slot, Some("Post/WorldUpdate" | "Post/Scene"))
    };
    // What the writers from each place in the run order onward write.
    let mut after: Vec<Option<BTreeSet<_>>> = vec![Some(BTreeSet::new()); post.len() + 1];
    for (i, (name, slot, access, _)) in post.iter().enumerate().rev() {
        after[i] = after[i + 1].clone();
        if writer(name, slot) {
            after[i] = match (after[i].take(), writes_of(access)) {
                (Some(mut a), Some(w)) => {
                    a.extend(w);
                    Some(a)
                }
                _ => None,
            };
        }
    }
    let mut readers: Vec<String> = update
        .iter()
        .filter(|(_, slot, access, exclusive)| {
            render_step(slot) && reads_any(access, *exclusive, after[0].as_ref())
        })
        .map(|(name, ..)| name.clone())
        .chain(
            post.iter()
                .enumerate()
                .filter(|(i, (_, slot, access, exclusive))| {
                    render_step(slot) && reads_any(access, *exclusive, after[i + 1].as_ref())
                })
                .map(|(_, (name, ..))| name.clone()),
        )
        .collect();
    readers.sort();
    readers.dedup();
    readers
}

/// The render reads this frame's world update (`0x4fa5f0` whole before `0x4f8ea0` at `0x4fb03d`):
/// no render system runs ahead of the world update's engine half, in `Update` or in `PostUpdate`,
/// reading what it writes a frame old.
#[test]
fn no_render_system_reads_the_world_update_a_frame_old() {
    let mut app = census_client();
    let readers = render_readers_of_the_world_update(&mut app);
    assert!(
        readers.is_empty(),
        "render systems reading the world update a frame old: {readers:#?}"
    );
}

/// The render's writers of what Bevy's own passes draw, each run after a pass that reads it, as
/// `(system, input, pass)`: such a write reaches the draw a frame late. A writer that also sets
/// every value the pass derives from it (the placed tree for a `Transform`, the camera's
/// lens and frustum for a `Projection`, its target size for a `RenderTarget`, the rig's pose for an
/// `AnimPlayer`) lands this frame, and so does not count. What a view draws is no pass of
/// Bevy's: a layer view's list is filled after every render step that writes one.
fn render_writes_after_their_pass(app: &mut App) -> Vec<(String, String, String)> {
    use bevy::ecs::component::ComponentId;
    use bevy::ecs::query::ComponentAccessKind;
    let label = PostUpdate.intern();
    app.world_mut().schedule_scope(label, |world, schedule| {
        // Each input Bevy's passes read, with the values its pass derives from it.
        let inputs: Vec<(ComponentId, Vec<ComponentId>)> = vec![
            (
                world.register_component::<Transform>(),
                vec![world.register_component::<GlobalTransform>()],
            ),
            (
                world.register_component::<Projection>(),
                vec![
                    world.register_component::<Camera>(),
                    world.register_component::<bevy::camera::primitives::Frustum>(),
                ],
            ),
            (
                world.register_component::<bevy::camera::RenderTarget>(),
                vec![world.register_component::<Camera>()],
            ),
            (
                world.register_component::<benilla_world::rig_anim::AnimPlayer>(),
                vec![world.register_component::<benilla_world::rig_anim::RigPose>()],
            ),
        ];
        schedule.graph_mut().systems.initialize(world);
        let graph = schedule.graph();
        let render_slots: HashMap<NodeId, &'static str> = slots()
            .into_iter()
            .filter(|(name, _)| name.starts_with("Render/"))
            .filter_map(|(name, set)| {
                graph
                    .system_sets
                    .get_key(set)
                    .map(|k| (NodeId::Set(k), name))
            })
            .collect();
        let ours: Vec<NodeId> = [
            PostPaint::WorldUpdate.intern(),
            PostPaint::Scene.intern(),
            PostPaint::Render.intern(),
        ]
        .into_iter()
        .filter_map(|s| graph.system_sets.get_key(s).map(NodeId::Set))
        .collect();
        let hierarchy = graph.hierarchy().graph();
        struct Row {
            name: String,
            render: bool,
            ours: bool,
            access: bevy::ecs::query::Access,
            exclusive: bool,
        }
        let mut rows = HashMap::new();
        for (key, system, _) in graph.systems.iter() {
            let (mut render, mut mine) = (false, false);
            let (mut stack, mut seen) = (vec![NodeId::System(key)], BTreeSet::new());
            while let Some(n) = stack.pop() {
                if !seen.insert(n) {
                    continue;
                }
                render |= render_slots.contains_key(&n);
                mine |= ours.contains(&n);
                stack.extend(hierarchy.neighbors_directed(n, Direction::Incoming));
            }
            let access = graph
                .systems
                .get(key)
                .map(|s| s.access.combined_access().clone())
                .unwrap_or_default();
            rows.insert(
                key,
                Row {
                    name: system.name().to_string(),
                    render,
                    ours: mine,
                    access,
                    exclusive: system.is_exclusive(),
                },
            );
        }
        let mut settings = schedule.get_build_settings();
        settings.auto_insert_apply_deferred = false;
        schedule.set_build_settings(settings);
        schedule.initialize(world).expect("the schedule builds");
        let order: Vec<SystemKey> = schedule
            .systems()
            .expect("initialized")
            .map(|(k, _)| k)
            .collect();
        let components = world.components();
        let name_of = |id: ComponentId| {
            components
                .get_name(id)
                .map(|n| n.to_string())
                .unwrap_or_default()
        };
        let mut late = Vec::new();
        for (at, w) in order.iter().enumerate() {
            let writer = &rows[w];
            if !writer.render {
                continue;
            }
            // An exclusive system declares no access: it is checked by its step instead.
            if writer.exclusive {
                continue;
            }
            let Ok(kinds) = writer.access.try_iter_component_access() else {
                late.push((writer.name.clone(), "every component".into(), String::new()));
                continue;
            };
            let writes: BTreeSet<ComponentId> = kinds
                .filter_map(|k| match k {
                    ComponentAccessKind::Exclusive(id) => Some(id),
                    _ => None,
                })
                .collect();
            for (input, derived) in &inputs {
                let input = *input;
                if !writes.contains(&input) || derived.iter().all(|d| writes.contains(d)) {
                    continue;
                }
                // A conflicting pair is ordered, so the built order says which runs first.
                for e in &order[..at] {
                    let pass = &rows[e];
                    if !pass.ours && pass.access.has_component_read(input) {
                        late.push((writer.name.clone(), name_of(input), pass.name.clone()));
                    }
                }
            }
        }
        late.sort();
        late.dedup();
        late
    })
}

/// The render's exclusive systems, all after Bevy's passes: each lends the `World` to Lua, whose
/// frames are the UI's own and none of Bevy's nodes, writes an asset the draw reads, or sets what
/// the passes derive from its own writes.
const EXCLUSIVE_AFTER_THE_PASSES: &[&str] = &[
    // The plates' gate and seat (`0x725890` at `0x4f90dd`), whose scripts run on the UI's frames.
    "::units::vplates::drive_vplates",
    // The UI's frames' draws, with their scripts.
    "::ui_host::script::extract::paint_script",
    // The minimap's draw (`0x581e80`) into its own images, and its zoom event (`0x7f5d53`).
    "::windows::minimap::draw_minimap",
    // The model panes' tiles (`0x960240` -> `0x95fc30`): their trees posed and their cameras
    // fitted after the placement (`model_frame::pose_scene_in`).
    "::ui_host::models::sync_tiles",
    // The cinematic's begin edges (`0x5ed429`), raised to Lua.
    "::game_world::cinematic::feed_ui",
    // The movie's timing, which uploads its frame into the movie's image.
    "::windows::movie::player::drive_movie",
    // Instruments that read the drawn frame.
    "::dev::capture::probes::sched_census::",
    "::dev::capture::probes::world_census::",
    "::host::perf::hud::refresh_hud_snapshot",
];

/// No render system writes what one of Bevy's passes draws after that pass has run without also
/// setting what the pass derives: every render write reaches this frame's draw.
#[test]
fn no_render_system_writes_what_a_bevy_pass_draws_after_it() {
    let mut app = census_client();
    let post = slotted_access(&mut census_client(), PostUpdate);
    let late = render_writes_after_their_pass(&mut app);
    if !post.iter().any(|(n, ..)| n.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let found: Vec<String> = late
        .iter()
        .map(|(n, c, p)| format!("{n} writes {c} after {p}"))
        .collect();
    assert!(
        found.is_empty(),
        "render writes after their pass: {found:#?}"
    );
    // Every exclusive system after the passes is one the list names.
    let after: Vec<&String> = post
        .iter()
        .filter(|(n, slot, _, exclusive)| {
            *exclusive
                // The idle work ahead of the paint runs before the passes.
                && slot.is_some_and(|s| s.starts_with("Render/") && s != "Render/Ahead")
                && !EXCLUSIVE_AFTER_THE_PASSES.iter().any(|k| n.contains(k))
        })
        .map(|(n, ..)| n)
        .collect();
    assert!(
        after.is_empty(),
        "exclusive render systems after Bevy's passes: {after:#?}"
    );
}

/// The image asset's type path.
const IMAGE: &str = "bevy_image::image::Image";

/// The paint tail's exclusive systems that write an asset, which their declared access cannot show,
/// each with the asset types it writes, by type path.
const EXCLUSIVE_ASSET_WRITERS: &[(&str, &[&str])] = &[
    // Each lends the `World` to Lua, whose texture verbs load images.
    ("::units::vplates::drive_vplates", &[IMAGE]),
    ("::ui_host::script::extract::paint_script", &[IMAGE]),
    ("::windows::minimap::draw_minimap", &[IMAGE]),
    ("::game_world::cinematic::feed_ui", &[IMAGE]),
    // The model panes' tiles: their atlas image, their meshes and their batch materials.
    (
        "::ui_host::models::sync_tiles",
        &[
            IMAGE,
            "bevy_mesh::mesh::Mesh",
            "benilla_assets::materials::WowModelMaterial",
        ],
    ),
    // The movie's frame uploaded into its image.
    ("::windows::movie::player::drive_movie", &[IMAGE]),
];

/// Every asset type a system of the paint's tail writes (`Assets<A>`), by `A`'s path, with its
/// writers: declared by the non-exclusive ones, listed for the exclusive ones.
fn paint_tail_asset_writes(app: &mut App) -> std::collections::BTreeMap<String, Vec<String>> {
    let post = slotted_access(app, PostUpdate);
    let components = app.world().components();
    let mut writes: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (name, slot, access, exclusive) in &post {
        let Some(slot) = slot else {
            continue;
        };
        if *slot == "Post/Present" {
            continue;
        }
        if *exclusive {
            for (_, kinds) in EXCLUSIVE_ASSET_WRITERS
                .iter()
                .filter(|(k, _)| name.contains(k))
            {
                for kind in *kinds {
                    writes
                        .entry(kind.to_string())
                        .or_default()
                        .push(name.clone());
                }
            }
            continue;
        }
        for id in access.resource_writes() {
            let Some(resource) = components.get_name(id) else {
                continue;
            };
            let resource = resource.to_string();
            let Some(kind) = resource
                .strip_prefix("bevy_asset::assets::Assets<")
                .and_then(|k| k.strip_suffix('>'))
            else {
                continue;
            };
            writes
                .entry(kind.to_string())
                .or_default()
                .push(name.clone());
        }
    }
    writes
}

/// Every asset type the paint's tail writes is flushed again at the present, after every writer:
/// a render-step `get_mut` reaches the draw the frame it lands.
#[test]
fn every_asset_the_paint_tail_writes_is_flushed_at_the_present() {
    let mut app = census_client();
    let writes = paint_tail_asset_writes(&mut app);
    let post = slotted_access(&mut app, PostUpdate);
    if !post.iter().any(|(n, ..)| n.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let flushed: BTreeSet<String> = post
        .iter()
        .filter(|(_, slot, ..)| *slot == Some("Post/Present"))
        .filter_map(|(n, ..)| {
            let kind = n
                .strip_prefix("benilla_app::game_loop::flush_at_present<")?
                .strip_suffix('>')?;
            Some(kind.to_string())
        })
        .collect();
    let missing: Vec<String> = writes
        .iter()
        .filter(|(kind, _)| !flushed.contains(*kind))
        .map(|(kind, writers)| format!("{kind}: {writers:#?}"))
        .collect();
    assert!(
        missing.is_empty(),
        "asset types the paint's tail writes with no flush at the present: {missing:#?}"
    );
    // Every flush stands for a writer.
    let idle: Vec<&String> = flushed
        .iter()
        .filter(|k| !writes.contains_key(*k))
        .collect();
    assert!(idle.is_empty(), "flushes with no writer: {idle:?}");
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
            crate::ui_host::script::safe_world::lend(world, |s| {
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
            crate::ui_host::script::safe_world::lend(world, |s| s.tick(0.01));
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
                fixture_b.in_set(PaintStep::LayerUpdate).after(fixture_a),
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
            (Early.in_set(GameLoop::Net), Late.in_set(GameLoop::Idle)),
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
            PostUpdate,
            (fixture_a, fixture_b.after(fixture_a)).in_set(RenderStep::UiRender),
        );
    });
    assert_eq!(
        cross_slot_orders(&frame(&mut app, PostUpdate)),
        Vec::<String>::new()
    );
    // Inside the world update, an order across its steps that the chain holds.
    let mut app = fixture_app(|app| {
        app.add_systems(
            Update,
            (
                fixture_a.in_set(WorldStep::Objects),
                fixture_b.in_set(WorldStep::World).after(fixture_a),
            ),
        );
    });
    assert_eq!(
        cross_slot_orders(&frame(&mut app, Update)),
        Vec::<String>::new()
    );
}

/// The camera's update seats it (`0x607b00` at `0x4fa7bc`) before the world projection takes
/// its pose (`0x5fe880` at `0x4fa812`): the pose reads this frame's seat. Unordered, the pose had
/// sorted first and drawn last frame's seat, a frame behind; the fixture adds the pose first so
/// only the steps' chain puts the seat ahead.
#[test]
fn the_pose_reads_this_frames_seat() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    #[derive(Resource, Default)]
    struct Frame {
        seat: u32,
        posed: u32,
    }
    fn seat(mut f: ResMut<Frame>) {
        f.seat += 1;
    }
    fn pose(mut f: ResMut<Frame>) {
        f.posed = f.seat;
    }
    let mut app = fixture_app(|app| {
        app.init_resource::<Frame>().add_systems(
            Update,
            (
                pose.in_set(benilla_world::view::CameraPoseSet),
                seat.in_set(crate::player::CameraSeatSet),
            ),
        );
    });
    for frame in 1..=3 {
        app.update();
        let f = app.world().resource::<Frame>();
        assert_eq!((f.seat, f.posed), (frame, frame), "the pose lags the seat");
    }
    // The client's own seat and pose, in that order.
    let mut app = headless_client();
    let update = census(&mut app, Update, SyncPoints::Declared);
    if !update
        .systems
        .values()
        .any(|s| s.name.ends_with("::set_world_camera"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    assert!(declared_before(
        &update,
        "::player::controller::seat",
        "::camera_step::set_world_camera"
    ));
}

/// Every system in the world update sits in one of its steps ([`WorldStep`]), never in the update
/// alone, where it would float against `0x4fa5f0`'s call order; the census names the step.
#[test]
fn a_world_update_system_sits_in_one_of_its_steps() {
    let mut app = fixture_app(|app| {
        app.add_systems(Update, fixture_a.in_set(PaintStep::WorldUpdate));
    });
    let bad = cross_slot_orders(&frame(&mut app, Update));
    assert_eq!(bad.len(), 1, "{bad:?}");
    assert!(bad[0].contains("fixture_a: in a parent slot"), "{bad:?}");
    let mut app = fixture_app(|app| {
        app.add_systems(Update, fixture_a.in_set(WorldStep::Objects));
    });
    let f = frame(&mut app, Update);
    assert_eq!(cross_slot_orders(&f), Vec::<String>::new());
    let a = "benilla_app::game_loop::tests::fixture_a";
    let ours = |rows: &[(&str, &str)]| {
        census(&f, rows)
            .into_iter()
            .filter(|e| e.contains("::tests::"))
            .collect::<Vec<_>>()
    };
    assert_eq!(ours(&[(a, "World/Objects")]), Vec::<String>::new());
    assert_eq!(ours(&[(a, "World/World")]).len(), 1);
}

/// Every system of the UI idle's work sits in one of its two steps ([`UiIdleStep`]), so a reload
/// ends the call ahead of all the rest.
#[test]
fn the_ui_idles_systems_sit_in_its_steps() {
    let mut app = census_client();
    let loose = outside_steps(
        &mut app,
        IdleWork(IdleHandler::Ui),
        &[UiIdleStep::Reload.intern(), UiIdleStep::Rest.intern()],
    );
    assert!(loose.is_empty(), "outside the UI idle's steps: {loose:?}");
    let mut app = fixture_app(|app| {
        app.add_systems(IdleWork(IdleHandler::Ui), fixture_a);
    });
    let loose = outside_steps(
        &mut app,
        IdleWork(IdleHandler::Ui),
        &[UiIdleStep::Reload.intern(), UiIdleStep::Rest.intern()],
    );
    assert_eq!(loose.len(), 1, "{loose:?}");
}

/// The systems of `label` that sit in none, or more than one, of `steps`.
fn outside_steps(
    app: &mut App,
    label: impl ScheduleLabel,
    steps: &[InternedSystemSet],
) -> Vec<String> {
    let graph = app
        .get_schedule(label)
        .expect("the schedule exists")
        .graph();
    let step_nodes: Vec<NodeId> = steps
        .iter()
        .filter_map(|s| graph.system_sets.get_key(*s).map(NodeId::Set))
        .collect();
    let hierarchy = graph.hierarchy().graph();
    let mut out = Vec::new();
    for (key, system, _) in graph.systems.iter() {
        let mut stack = vec![NodeId::System(key)];
        let mut seen = BTreeSet::new();
        let mut found = 0;
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if step_nodes.contains(&n) {
                found += 1;
            }
            stack.extend(hierarchy.neighbors_directed(n, Direction::Incoming));
        }
        if found != 1 {
            out.push(format!("{} in {found} steps", system.name()));
        }
    }
    out
}

#[test]
fn the_census_fails_a_system_out_of_its_slot_or_in_none() {
    let mut app = fixture_app(|app| {
        app.add_systems(Update, fixture_a.in_set(GameLoop::Net));
        app.add_systems(Update, fixture_b);
    });
    let f = frame(&mut app, Update);
    let a = "benilla_app::game_loop::tests::fixture_a";
    let b = "benilla_app::game_loop::tests::fixture_b";
    let ours = |rows: &[(&str, &str)]| {
        census(&f, rows)
            .into_iter()
            .filter(|e| e.contains("::tests::") || e.contains("::gone::"))
            .collect::<Vec<_>>()
    };
    let module = ("benilla_app::game_loop::tests::", "Net");
    // The fixture in no slot fails, whatever its row says.
    assert_eq!(ours(&[module]).len(), 1, "{:?}", ours(&[module]));
    assert_eq!(ours(&[module, (b, "Engine")]).len(), 1);
    // Out of its row's slot fails: the longest row wins over the module's.
    assert_eq!(ours(&[module, (a, "Input")]).len(), 2);
    // A row no system takes fails.
    assert_eq!(ours(&[module, ("benilla_app::gone::", "Net")]).len(), 2);
    // A system no row takes fails.
    assert_eq!(ours(&[(a, "Net")]).len(), 1);
    // A row that puts a system between slots takes one in no slot and fails one in a slot.
    assert_eq!(ours(&[module, (b, "Between")]).len(), 0);
    assert_eq!(ours(&[(a, "Between"), (b, "Between")]).len(), 1);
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
        "app.configure_sets(\n    Update,\n    (A, B).chain().in_set(crate::game_loop::PaintStep::WorldUpdate),\n);"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(PostUpdate, MySet.in_set(PostPaint::Render));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(Update, MySet.in_set(WorldStep::Objects));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(Update, WorldStep::Camera.before(MySet));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(Update, MySet.in_set(Probe::Act));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(IdleWork(IdleHandler::Ui), MySet.in_set(UiIdleStep::Rest));"
    ));
    assert!(configures_a_slot(
        "app.configure_sets(IdleWork(IdleHandler::Client), (A, B).chain());"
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
        [
            "GameLoop::",
            "PaintStep::",
            "WorldStep::",
            "PostPaint::",
            "Probe::",
            "UiIdleStep::",
            "IdleWork(",
        ]
        .iter()
        .any(|s| call.contains(s))
    })
}

#[test]
fn a_new_entry_runs_ahead_of_equal_priorities() {
    use IdleHandler::{
        AutoCombat, Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let mut list = IdleList::default();
    // The console at 7.0 (`0x76601d`), then the glue init at process start (`0x4dbb27`).
    list.register(Console);
    list.register(Glue);
    // A fresh login: the game init registers the zone sounds' idle then the water sounds' at 0.0
    // (`0x4055e7` -> `0x4c9bd7`, `0x4c9bdf` -> `0x4d2747`), which runs first at equal priority
    // (`0x4804f0`); then FrameXML makes the world frame (-1000.0, `0x4fae91`) and the UI init
    // registers the UI idle, then the movement init (2.0, `0x4015d3`) and the world entry the
    // client idle (`0x4055f6` before `0x40566e`); each 0.0 in front of the glue idle, the movement
    // ahead of them all and the world frame's behind.
    list.register(ZoneSounds);
    list.register(WaterSounds);
    list.register(WorldFrame);
    list.register(Ui);
    list.register(Movement);
    list.register(Client);
    assert_eq!(
        list.order(),
        [
            Console,
            Movement,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ]
    );
    // A `/reload`: the UI shutdown and init inside the UI idle (`0x52b03e`, `0x52b043`), the world
    // frame going and made again with it.
    list.unregister(Ui);
    list.unregister(WorldFrame);
    list.register(WorldFrame);
    list.register(Ui);
    assert_eq!(
        list.order(),
        [
            Console,
            Movement,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ]
    );
    // The auto-ranged combat-mode enter: auto-combat runs first among the 0.0 group while it
    // exists (`0x6e4b3a`, `0x6e16e5`), never ahead of the movement.
    list.register(AutoCombat);
    assert_eq!(
        list.order(),
        [
            Console,
            Movement,
            AutoCombat,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ]
    );
    list.unregister(AutoCombat);
    assert_eq!(
        list.order(),
        [
            Console,
            Movement,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ]
    );
    // The game's destroy: the client idle, then the movement's (`0x40652f`, `0x4065f7`), with the
    // UI still up; its rest takes the UI's (`0x529112`), the world frame's (`0x4fa3b3`), then the
    // zone sounds' and the water sounds' (`0x4c9bf6`, `0x4d276f`).
    let mut world = bevy::prelude::World::new();
    world.insert_resource(list);
    crate::game_destroy::destroy_game_head(&mut world);
    assert_eq!(
        world.resource::<IdleList>().order(),
        [Console, Ui, WaterSounds, ZoneSounds, Glue, WorldFrame]
    );
    world.init_resource::<crate::ui_host::script::PendingEntryUiLoad>();
    crate::game_destroy::destroy_game(&mut world, crate::game_destroy::GameEnd::Logout);
    assert_eq!(world.resource::<IdleList>().order(), [Console, Glue]);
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
    // Console, Ui, Client, AutoCombat, Glue: the re-registered UI idle runs again behind the marker
    // (`0x480ad0`).
    app.update();
    assert_eq!(app.world().resource::<Ran>().0, ["ui", "ui", "client"]);
    assert_eq!(
        app.world().resource::<IdleList>().order(),
        [
            IdleHandler::Console,
            IdleHandler::Ui,
            IdleHandler::Client,
            IdleHandler::Glue
        ]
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
    let mut app = census_client();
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
    for (slot, _) in slots() {
        // The paint's tail runs in `PostUpdate`, mapped below.
        if slot.starts_with("Post/") || slot.starts_with("Render/") {
            continue;
        }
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
        if slot == "Idle" {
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
            list.register(IdleHandler::Console);
            list.register(IdleHandler::Glue);
            out.push_str(&format!("  - at process start: {:?}\n", list.order()));
            list.register(IdleHandler::ZoneSounds);
            list.register(IdleHandler::WaterSounds);
            list.register(IdleHandler::WorldFrame);
            list.register(IdleHandler::Ui);
            list.register(IdleHandler::Movement);
            list.register(IdleHandler::Client);
            out.push_str(&format!("  - after a fresh login: {:?}\n", list.order()));
            list.unregister(IdleHandler::Ui);
            list.unregister(IdleHandler::WorldFrame);
            list.register(IdleHandler::WorldFrame);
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
    let mut engine = Vec::new();
    for key in &f.order {
        let node = NodeId::System(*key);
        if !f.slot.contains_key(&node) {
            engine.push(short(&f.names[&node]));
        }
    }
    engine.sort();
    out.push_str(&format!(
        "### Engine, in no slot ({})

{}

",
        engine.len(),
        engine
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let post = frame(&mut app, PostUpdate);
    // The paint's tail in its run order: the world update's engine half, the scene, the render's
    // steps, the present.
    let tail = slots()
        .into_iter()
        .filter(|(s, _)| s.starts_with("Post/") || s.starts_with("Render/"));
    let (render, rest): (Vec<_>, Vec<_>) = tail.partition(|(s, _)| s.starts_with("Render/"));
    let (head, present): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .filter(|(s, _)| *s != "Post/Render")
        .partition(|(s, _)| *s != "Post/Present");
    for (slot, _) in head.into_iter().chain(render).chain(present) {
        let ours: Vec<String> = post
            .order
            .iter()
            .filter(|k| post.slot.get(&NodeId::System(**k)) == Some(&slot))
            .map(|k| format!("`{}`", short(&post.names[&NodeId::System(*k)])))
            .collect();
        out.push_str(&format!(
            "### PostUpdate, {slot}, after every `Update` step ({} systems)\n\n{}\n\n",
            ours.len(),
            ours.join(", ")
        ));
    }
    std::fs::write(path, out).expect("the frame map is written");
}

/// The area-trigger check and the account-data save run from the timers' dispatch at the loop's
/// head (`0x481100` at `0x47f113`), ahead of the same frame's packets (`0x47f149`): no polled
/// system of either is left in the frame.
#[test]
fn the_area_trigger_check_and_the_account_data_save_run_from_the_timers() {
    let mut app = census_client();
    let f = frame(&mut app, Update);
    if !named(&f) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let slot_of = |path: &str| {
        f.order
            .iter()
            .find(|k| f.names[&NodeId::System(**k)] == path)
            .and_then(|k| f.slot.get(&NodeId::System(*k)).copied())
    };
    assert_eq!(
        slot_of("benilla_app::game_loop::run_timers"),
        Some("Timers")
    );
    assert_eq!(
        slot_of("benilla_app::net::apply::apply_net_updates"),
        Some("Net")
    );
    for gone in [
        "benilla_app::game_world::area_trigger::check_area_triggers",
        "benilla_app::game_world::area_trigger::check",
        "benilla_app::host::account_data::tick_and_send",
    ] {
        assert!(
            !f.names.values().any(|n| n == gone),
            "{gone} is polled in the frame"
        );
    }
}

/// The scene render (`0x79a870`) has one animate decision for a doodad: the sort-table cull
/// (`0x79a790` at `0x79aa56`) and the room walk (`0x79a260` at `0x79ab2a`) set or stop it
/// (`0x823f10` at `0x799aab`, `0x799a8c`, `0x798926`, `0x799c2f`) ahead of the sorted models
/// (`0x793450` at `0x79ab2f`), and the time advance (`0x81c9c0` at `0x79ac08`) and the animate
/// (`0x821a20` at `0x79ac13`) step only the models left set; the gate applies that verdict to
/// the player after the culls and before the advance, so an edge lands on its own frame.
#[test]
fn the_doodad_gate_applies_the_culls_verdict_before_the_advance() {
    use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
    let mut app = headless_client();
    census(&mut app, Update, SyncPoints::Declared);
    let post = census(&mut app, PostUpdate, SyncPoints::Declared);
    if !post
        .systems
        .values()
        .any(|s| s.name.ends_with("::cull_scene_anim_list"))
    {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let cull = "::scene_cull::cull_scene_anim_list";
    let gate = "::doodad_anim::gate_doodad_anim";
    let order = [
        ("::model_fade::publish_model_alpha", cull),
        (cull, gate),
        (gate, "::rig_anim::player::advance_anim_clock"),
        (gate, "::units::scene_keys::fire_scene_anim_keys"),
    ];
    let mut missing: Vec<String> = order
        .iter()
        .filter(|(a, b)| !declared_before(&post, a, b))
        .map(|(a, b)| format!("{a} before {b}"))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "the doodad animate order: {missing:#?}");
}

/// A UI init in flight holds the loop as the reference's blocking one does (`0x52a980`): a world
/// entry's holds the timers and the poll, and a `/reload`'s the idle walk too, where only its own
/// continuation runs; with none in flight everything runs.
#[test]
fn a_ui_init_in_flight_holds_the_timers_the_poll_and_a_reloads_idle_walk() {
    #[derive(Resource, Default)]
    struct Ran(Vec<&'static str>);
    let mut app = fixture_app(|app| {
        app.init_resource::<Ran>();
        app.add_systems(
            Update,
            (
                (|mut r: ResMut<Ran>| r.0.push("timers")).in_set(GameLoop::Timers),
                (|mut r: ResMut<Ran>| r.0.push("net")).in_set(GameLoop::Net),
                (|mut r: ResMut<Ran>| r.0.push("held"))
                    .in_set(IdleStep::Held)
                    .run_if(idle_held),
            ),
        );
        app.add_systems(IdleWork(IdleHandler::Glue), |mut r: ResMut<Ran>| {
            r.0.push("glue");
        });
    });
    let mut frame = |held: Option<UiInitInFlight>| {
        match held {
            Some(h) => app.world_mut().insert_resource(h),
            None => {
                app.world_mut().remove_resource::<UiInitInFlight>();
            }
        }
        app.update();
        std::mem::take(&mut app.world_mut().resource_mut::<Ran>().0)
    };
    assert_eq!(frame(None), ["timers", "net", "glue"]);
    assert_eq!(
        frame(Some(UiInitInFlight { reload: false })),
        ["glue"],
        "a world entry's load: the glue idle carries it on"
    );
    assert_eq!(
        frame(Some(UiInitInFlight { reload: true })),
        ["held"],
        "a reload's: only its continuation"
    );
}
