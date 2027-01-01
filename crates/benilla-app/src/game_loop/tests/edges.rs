//! The census of the schedules the slot census does not read: Bevy's `First`, `PreUpdate`,
//! `StateTransition` and `Last`, and the systems on a state's edges, which run around the loop's
//! pass rather than in one of its slots, and the messages `PostUpdate` writes for the next
//! `Update`, a frame late.

use std::collections::BTreeMap;

use bevy::ecs::component::ComponentId;

use super::*;
use crate::test_support::{rel_path, src_dir};
use crate::ui_script::request_census_tests::production_files;

/// The systems that stand outside the loop's pass for work 12340 runs in one of its steps, each
/// with its schedule and the issue that moves it there: (schedule, system, owner). Sorted; it only
/// shrinks. `scripts/census-owners.sh` fails while an owner is closed.
const EDGES_LEFT: &[(&str, &str, u32)] = &[
    // Enter World's save runs inside its call (`0x4d9ed8`), a CVar's callback inside its set
    // (`0x7668ec`), and the game's destroy (`0x406510`) inside the handler that ends the session.
    ("Last", "benilla_app::cvars::save_config_on_request", 2327),
    ("Last", "benilla_app::net::session::leave_link", 2322),
    (
        "OnExit(InWorld)",
        "benilla_app::area_trigger::kill_area_triggers",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::cinematic::abandon_on_leaving_world",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::entities::placement_preview::clear_placement_preview",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::minimap::shutdown_game_mask",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::net::session::clear_forced_reactions",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::net::session::forget_loaded_map",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::net::world::reset_phase_mask",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::sound::kit::stop_all_channels",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::sound::reverb::leave_world",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::sound::zone::leave_world",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::spell::inflight::clear_on_world_leave",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::target::clear_world_frame_relative",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::tutorial::on_world_leave",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_achievement::end_session",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_aura::end_session_tracking",
        2322,
    ),
    ("OnExit(InWorld)", "benilla_app::ui_char::free_skills", 2322),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_chat::channels::end_session_channels",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_chat::end_session_chat",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_dialog_verbs::area_spirit_healer_leave_world",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_dressup::drop_rooms",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_lfg::shutdown_game",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_mirror::shutdown_game",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_reputation::shutdown",
        2322,
    ),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_script::lifecycle::end_ui_session",
        2322,
    ),
    ("OnExit(InWorld)", "benilla_app::ui_talent::shutdown", 2322),
    (
        "OnExit(InWorld)",
        "benilla_app::ui_tradeskill::shutdown_game",
        2322,
    ),
    (
        "PreUpdate",
        "benilla_app::ui_script::resolve_ui_scale",
        1707,
    ),
];

/// The systems that stay outside the pass, each with its schedule and its 12340 site or the reason
/// it has none: (schedule, system, why). Sorted.
const EDGES_KEPT: &[(&str, &str, &str)] = &[
    ("CheckCameras", "benilla_app::drawn_frame::camera_check::check_cameras", "a check of the drawn frame, dev builds only"),
    ("EguiPrimaryContextPass", "benilla_app::debug_panel::debug_panel_ui", "an instrument: the dev panel"),
    ("EguiPrimaryContextPass", "benilla_app::debug_panel::inspect::inspect_ui", "an instrument: the dev panel"),
    ("EguiPrimaryContextPass", "benilla_app::debug_panel::journal::journal_ui", "an instrument: the dev panel"),
    ("EguiPrimaryContextPass", "benilla_app::debug_panel::track_pointer_over_ui", "an instrument: the dev panel"),
    ("First", "benilla_app::capture::probes::act::stamp_probe_frame", "an instrument: a probe's frame number"),
    ("First", "benilla_app::loading_screen::count_entry_cover", "the covered frames counted ahead of the entry load that waits for them, so the cover is on the screen first"),
    ("First", "benilla_app::perf::main_split::stamp_first", "an instrument: the frame's clock"),
    ("First", "benilla_world::frame_pace::pace_virtual_time", "the frame's delta, ahead of every step that reads it"),
    ("First", "benilla_world::rig_palette::begin_rig_palette_frame", "the renderer's own, no 12340 step"),
    ("First", "benilla_world::wmo_portal::interior::clear_link_cast_memo", "one frame's cache of ground casts, emptied between frames"),
    ("First", "benilla_world::wmo_portal::interior::stamp_wmo_footprints", "a loaded building's bounds, off its own model, ahead of every step that reads them"),
    ("First", "benilla_world::world_census::churn_counter", "an instrument: the asset churn"),
    ("FixedFirst", "benilla_world::frame_pace::cap_fixed_catch_up", "Bevy's fixed step, no 12340 step"),
    ("Last", "benilla_app::account_data::save_on_exit", "the client going down, after its last frame: the account data's uploads and files (`0x406510`)"),
    ("Last", "benilla_app::capture::probes::jitter::sample_jitter", "an instrument"),
    ("Last", "benilla_app::capture::probes::reveal::drive_reveal_audit", "an instrument"),
    ("Last", "benilla_app::capture::probes::same_frame::frame_views", "an instrument"),
    ("Last", "benilla_app::capture::probes::same_frame::overlay_frame", "an instrument"),
    ("Last", "benilla_app::capture::probes::same_frame::pose_frame", "an instrument"),
    ("Last", "benilla_app::capture::probes::sched_census::census_exit", "an instrument"),
    ("Last", "benilla_app::capture::probes::stall::drive_stall", "an instrument"),
    ("Last", "benilla_app::cvars::save_config_on_exit", "the client going down, after its last frame: `Config.wtf` (`0x7673f7`)"),
    ("Last", "benilla_app::drawn_frame::frame_check::check_flushed", "a check of the drawn frame, dev builds only"),
    ("Last", "benilla_app::drawn_frame::frame_check::check_frame", "a check of the drawn frame, dev builds only"),
    ("Last", "benilla_app::fps_limit::limit_frame", "the frame limiter (`0x6836d0`), after the present"),
    ("Last", "benilla_app::perf::main_split::stamp_last", "an instrument: the frame's clock"),
    ("Last", "benilla_app::perf::trace::trace_stream", "an instrument"),
    ("Last", "benilla_app::pipe_warm::census_view_classes", "the renderer's own, no 12340 step: the warmed pipelines' check"),
    ("Last", "benilla_app::pipe_warm::publish_compile_burst", "the renderer's own, no 12340 step: the pipeline warm"),
    ("Last", "benilla_app::pipe_warm::publish_cover", "the renderer's own, no 12340 step: the pipeline warm"),
    ("Last", "benilla_app::pipe_warm::record_warmed_views", "the renderer's own, no 12340 step: the pipeline warm"),
    ("Last", "benilla_app::ui_pass::count_material_events", "an instrument: the UI's cost"),
    ("Last", "benilla_app::ui_script::lifecycle::shutdown_on_exit", "the client going down, after its last frame: the UI's shutdown (`0x406641`)"),
    ("Last", "benilla_app::video::apply_multisample", "the window takes what `RestartGx` committed in its call (`0x7658a0`) between frames, so no reader sees it change inside one"),
    ("Last", "benilla_app::video::apply_present_mode", "as `apply_multisample`"),
    ("Last", "benilla_app::video::apply_resize_lock", "as `apply_multisample`"),
    ("Last", "benilla_app::video::apply_window_mode", "as `apply_multisample`"),
    ("Last", "benilla_app::video::validate_refresh", "the boot format against the monitor (`0x769e10`), once the window names one"),
    ("Last", "benilla_app::wdb::save", "the client going down, after its last frame: the query caches' files (`0x66a0dd`)"),
    ("Last", "benilla_world::ext_shadow::check_no_cascade_layers", "a check of the drawn frame, dev builds only"),
    ("Last", "benilla_world::ext_shadow::cover_late_views", "the renderer's own, no 12340 step"),
    ("Last", "benilla_world::particles::buffer::clear_effect_frame_flag", "the renderer's own, no 12340 step"),
    ("OnEnter(InWorld)", "benilla_app::area_trigger::arm_area_triggers", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: `0x6d2f70`"),
    ("OnEnter(InWorld)", "benilla_app::minimap::init_game_mask", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: `0x52b7ce`"),
    ("OnEnter(InWorld)", "benilla_app::sound::zone::reset_intro_cooldowns", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: `0x4055ec`"),
    ("OnEnter(InWorld)", "benilla_app::spell::combo::clear_combo_points", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: `0x52b550`"),
    ("OnEnter(InWorld)", "benilla_app::spell::mods::clear_on_world_enter", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: `0x8100e0`"),
    ("OnEnter(InWorld)", "benilla_app::swing_refusal::on_world_enter", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: the latch with the rest of the UI's game state"),
    ("OnEnter(InWorld)", "benilla_app::ui_script::lifecycle::arm_entry_ui_load", "the game init (`0x405540`), ahead of `CMSG_PLAYER_LOGIN` and so of every packet of the session: the UI load (`0x4db8f5`), which the glue idle runs once the cover has been drawn"),
    ("PreUpdate", "benilla_app::bindings::layout::record_layout_names", "the window's messages made ready, ahead of the input pass that reads them: each key's name on its layout"),
    ("PreUpdate", "benilla_app::capture::probe_taxi::hold_w_post_land", "an instrument: a probe's key"),
    ("PreUpdate", "benilla_app::capture::probes::act::fire_probe_key", "an instrument: a probe's key"),
    ("PreUpdate", "benilla_app::capture::probes::stretch::press_keys", "an instrument: a probe's key"),
    ("PreUpdate", "benilla_app::debug_panel::strip_egui_tab_focus", "an instrument: the dev panel's input"),
    ("PreUpdate", "benilla_app::loading_screen::input::swallow_input_under_the_cover", "the window's messages made ready, ahead of the input pass that reads them: none gets past the loading screen, whose handlers stand above every other"),
    ("PreUpdate", "benilla_app::sound::feed_world_hold", "the cover's hold on the sounds, a frame behind its raise so the click that raised it is heard, with the drop's stop (`0x409550`) ahead of the frame's own plays"),
    ("PreUpdate", "benilla_app::train::press_keys", "an instrument: a probe's key"),
    #[cfg(not(target_os = "macos"))]
    ("PreUpdate", "benilla_world::layout_keys::remap", "the window's messages made ready, ahead of the input pass that reads them: a remapped key's code"),
    ("PreUpdate", "benilla_world::liquid::spatial::maintain_water_index", "the water surfaces' index, off the loaded tiles, ahead of every step that reads it"),
];

/// The schedules another census reads, by their labels: the loop's own, its handlers' and the world
/// frame's work.
fn read_elsewhere(label: &str) -> bool {
    label == "Update"
        || label == "PostUpdate"
        || label == "WorldFrameWork"
        || label.starts_with("IdleWork(")
}

/// The schedules that run once, ahead of the loop's first pass: the client's init.
fn before_the_loop(label: &str) -> bool {
    matches!(label, "PreStartup" | "Startup" | "PostStartup")
}

/// Every benilla system in a schedule no other census reads, as (schedule, system).
fn edge_systems(app: &mut App) -> Vec<(String, String)> {
    let labels: Vec<_> = app
        .world()
        .resource::<Schedules>()
        .iter()
        .map(|(_, schedule)| schedule.label())
        .collect();
    let mut out = Vec::new();
    for label in labels {
        let name = format!("{label:?}");
        if read_elsewhere(&name) || before_the_loop(&name) {
            continue;
        }
        app.world_mut().schedule_scope(label, |_, schedule| {
            for (_, system, _) in schedule.graph().systems.iter() {
                let system = system.name().to_string();
                // A generic system is one row, whatever it is run over.
                let system = system.split('<').next().unwrap_or(&system);
                if system.starts_with("benilla") {
                    out.push((name.clone(), system.to_string()));
                }
            }
        });
    }
    out.sort();
    out.dedup();
    out
}

/// Every benilla system outside the loop's pass has a row: the issue that moves it into the step
/// whose work it does, or its 12340 site, or why it has none. A moved one leaves the list.
#[test]
fn every_system_outside_the_loop_has_its_row() {
    let mut app = census_client();
    let found = edge_systems(&mut app);
    if found.is_empty() {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let listed: BTreeSet<(&str, &str)> = EDGES_LEFT
        .iter()
        .map(|(l, s, _)| (*l, *s))
        .chain(EDGES_KEPT.iter().map(|(l, s, _)| (*l, *s)))
        .collect();
    let new: Vec<String> = found
        .iter()
        .filter(|(l, s)| !listed.contains(&(l.as_str(), s.as_str())))
        .map(|(l, s)| format!("    (\"{l}\", \"{s}\", <its site, or why it has none>),"))
        .collect();
    // The player build compiles the instruments out, so only the dev build holds every row.
    let gone: Vec<&(&str, &str)> = listed
        .iter()
        .filter(|(l, s)| !found.iter().any(|(fl, fs)| fl == l && fs == s))
        .filter(|_| crate::run_mode::dev_affordances())
        .collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "systems outside the loop's pass: run each in the step whose work it does, or say why it \
         has none.\nno row:\n{}\na row no system takes: {gone:#?}",
        new.join("\n")
    );
}

#[test]
fn the_edge_lists_are_sorted_and_apart() {
    let left: Vec<_> = EDGES_LEFT.iter().map(|(l, s, _)| (*l, *s)).collect();
    let kept: Vec<_> = EDGES_KEPT.iter().map(|(l, s, _)| (*l, *s)).collect();
    assert!(left.windows(2).all(|w| w[0] < w[1]), "EDGES_LEFT is sorted");
    assert!(kept.windows(2).all(|w| w[0] < w[1]), "EDGES_KEPT is sorted");
    assert!(
        left.iter().all(|r| !kept.contains(r)),
        "a system is either left to move or kept, not both"
    );
    assert!(
        EDGES_KEPT.iter().all(|(.., why)| !why.is_empty()),
        "a kept row says why"
    );
}

/// The messages `PostUpdate` writes and `Update` reads, so the next frame does: (message, owner),
/// each with the issue that runs its work where it is written. Sorted; it only shrinks.
const LATE_LEFT: &[(&str, u32)] = &[("benilla_app::ui_session::InteractCue", 2327)];

/// The ones that stay, each with why the next frame's read is right, or none is made:
/// (message, why). Sorted.
const LATE_KEPT: &[(&str, &str)] = &[
    (
        "benilla_app::creature_anim::events::AnimSoundEvent",
        "the trajectory update (`0x6fe7e0` at `0x4fabb2`) sends on the release keys the last \
         frame's render fired",
    ),
    (
        "benilla_app::net::DrivenMove",
        "none is made: the held move that a grab's key runs (`0x747990`) builds its path in that \
         same step",
    ),
];

/// `PostUpdate`'s exclusive systems, whose declared access shows no message, each with the messages
/// it writes, by type path.
const EXCLUSIVE_MESSAGE_WRITERS: &[(&str, &[&str])] = &[
    (
        "::creature_anim::impact::route_swing_impacts",
        &[
            "benilla_app::creature_anim::impact::KeyPlay",
            "benilla_app::creature_anim::impact::SwingImpact",
            "benilla_app::creature_anim::impact::UnansweredHit",
        ],
    ),
    (
        "::vehicle::passenger::answer_vehicle_keys",
        &[
            "benilla_app::creature_anim::impact::KeyPlay",
            "benilla_app::net::DrivenMove",
        ],
    ),
    // None of their own; what a handler they run asks for is a verb's request
    // (`request_census_tests`).
    ("::vplates::drive_vplates", &[]),
    ("::ui_script::extract::paint_script", &[]),
    ("::minimap::draw_minimap", &[]),
    ("::ui_models::sync_tiles", &[]),
    ("::cinematic::feed_ui", &[]),
    ("::ui_movie::player::drive_movie", &[]),
    // Instruments.
    ("::perf::hud::refresh_hud_snapshot", &[]),
    ("::perf::census::transform_census_by_archetype", &[]),
    ("::capture::probes::world_census::fire_entity_census", &[]),
    (
        "::capture::probes::sched_census::census_vantage::{{closure}}",
        &[],
    ),
];

/// The `Messages<M>` resources by id, as `M`'s path.
fn message_kinds(app: &App) -> BTreeMap<ComponentId, String> {
    app.world()
        .components()
        .iter_registered()
        .filter_map(|info| {
            let name = info.name().to_string();
            let kind = name
                .strip_prefix("bevy_ecs::message::messages::Messages<")?
                .strip_suffix('>')?;
            kind.starts_with("benilla")
                .then(|| (info.id(), kind.to_string()))
        })
        .collect()
}

/// The files that read `kind` in a top module none of whose `systems` does: the reader runs inside
/// another system's step, whose declared access does not show it.
fn read_inside_a_step(
    files: &[(String, String)],
    kind: &str,
    systems: &[(String, bevy::ecs::query::Access)],
    id: ComponentId,
) -> Vec<String> {
    let short = kind.rsplit("::").next().unwrap_or(kind);
    let reader = regex::Regex::new(&format!(
        r"Message(?:Reader|Mutator)<(?:'\w+, )*(?:\w+::)*{short}>"
    ))
    .expect("a valid pattern");
    files
        .iter()
        .filter(|(_, text)| reader.is_match(text))
        .filter(|(file, _)| {
            let top = file.split('/').next().unwrap_or(file);
            let module = format!("benilla_app::{}::", top.trim_end_matches(".rs"));
            !systems
                .iter()
                .any(|(name, access)| access.has_resource_read(id) && name.starts_with(&module))
        })
        .map(|(file, _)| format!("a step in {file}"))
        .collect()
}

/// Each benilla message a `PostUpdate` system writes and one of `Update`'s or of the schedules it
/// runs reads, or a step inside one, with its writers and its readers.
fn late_messages(app: &mut App) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
    let post = slotted_access(app, PostUpdate);
    let mut before = slotted_access(app, Update);
    for handler in IdleHandler::ALL {
        before.extend(slotted_access(app, IdleWork(handler)));
    }
    before.extend(slotted_access(app, WorldFrameWork));
    let kinds = message_kinds(app);
    let mut out: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for (name, _, access, exclusive) in &post {
        let written: Vec<String> = if *exclusive {
            EXCLUSIVE_MESSAGE_WRITERS
                .iter()
                .filter(|(k, _)| name.ends_with(k))
                .flat_map(|(_, kinds)| kinds.iter().map(|k| k.to_string()))
                .collect()
        } else {
            kinds
                .iter()
                .filter(|(id, _)| access.has_resource_write(**id))
                .map(|(_, k)| k.clone())
                .collect()
        };
        for kind in written {
            out.entry(kind).or_default().0.push(name.clone());
        }
    }
    for (name, _, access, exclusive) in &before {
        if *exclusive {
            continue;
        }
        for (id, kind) in &kinds {
            // A writer's own access reads what it writes.
            if access.has_resource_read(*id) && !access.has_resource_write(*id) {
                if let Some((_, readers)) = out.get_mut(kind) {
                    readers.push(name.clone());
                }
            }
        }
    }
    let files: Vec<(String, String)> = production_files(&src_dir())
        .into_iter()
        .map(|(file, text)| (rel_path(&file), text))
        .collect();
    let systems: Vec<_> = post
        .into_iter()
        .chain(before)
        .map(|(name, _, access, _)| (name, access))
        .collect();
    for (id, kind) in &kinds {
        if let Some((_, readers)) = out.get_mut(kind) {
            readers.extend(read_inside_a_step(&files, kind, &systems, *id));
        }
    }
    out.retain(|_, (_, readers)| !readers.is_empty());
    out
}

/// A message `PostUpdate` writes for a system in `Update` runs its work a frame late, where 12340
/// calls it: each is listed with its issue, or with why the next frame is right.
#[test]
fn no_message_crosses_into_the_next_frame_unlisted() {
    let mut app = census_client();
    let late = late_messages(&mut app);
    let post = slotted_access(&mut census_client(), PostUpdate);
    if !post.iter().any(|(n, ..)| n.contains("::")) {
        eprintln!("skipped: this build carries no system names");
        return;
    }
    let listed: BTreeSet<&str> = LATE_LEFT
        .iter()
        .map(|(k, _)| *k)
        .chain(LATE_KEPT.iter().map(|(k, _)| *k))
        .collect();
    let new: Vec<String> = late
        .iter()
        .filter(|(k, _)| !listed.contains(k.as_str()))
        .map(|(k, (w, r))| format!("    \"{k}\"\n      written by {w:?}\n      read by {r:?}"))
        .collect();
    let gone: Vec<&&str> = listed.iter().filter(|k| !late.contains_key(**k)).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "messages written in `PostUpdate` and read in the next `Update`: run the work where it is \
         written, or list why a frame late is right.\nno row:\n{}\na row with no such message: \
         {gone:?}",
        new.join("\n")
    );
    // Every exclusive `PostUpdate` system says what it writes.
    let unsaid: Vec<&String> = post
        .iter()
        .filter(|(n, _, _, exclusive)| {
            *exclusive
                && n.starts_with("benilla")
                && !EXCLUSIVE_MESSAGE_WRITERS
                    .iter()
                    .any(|(k, _)| n.ends_with(k))
        })
        .map(|(n, ..)| n)
        .collect();
    assert!(
        unsaid.is_empty(),
        "exclusive `PostUpdate` systems with no row for the messages they write: {unsaid:#?}"
    );
}

#[test]
fn the_late_lists_are_sorted_and_apart() {
    assert!(
        LATE_LEFT.windows(2).all(|w| w[0].0 < w[1].0),
        "LATE_LEFT is sorted"
    );
    assert!(
        LATE_KEPT.windows(2).all(|w| w[0].0 < w[1].0),
        "LATE_KEPT is sorted"
    );
    assert!(
        LATE_LEFT
            .iter()
            .all(|(k, _)| LATE_KEPT.iter().all(|(l, _)| k != l)),
        "a message is either left to move or kept, not both"
    );
}
