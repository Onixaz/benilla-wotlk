//! The dev/player seam and its two instrument groups. Dev may see anything; nothing may depend on
//! dev. The player build (`cargo build -p benilla --no-default-features` in `scripts/gates.sh`)
//! holds the direction: a fact gameplay needs from an instrument goes to [`crate::runtime::run_mode`], never
//! through a `use` from gameplay.
//!
//! Not here, because they ship: `benilla_world::dev_state` (its defaults are the player behaviour),
//! `pipe_warm` (without it every variant pops in on its first draw) and `art_scope`
//! (engine, it travels with `WorldPlugins`).

/// The addon survey, always compiled: the `addon_harness` example and the corpus tests read it, the
/// game never does.
pub mod addon_harness;
#[cfg(feature = "dev")]
pub(crate) mod asset_churn;
#[cfg(feature = "dev")]
pub(crate) mod capture;
#[cfg(feature = "dev")]
pub(crate) mod debug_panel;
#[cfg(test)]
pub(crate) mod drawn_frame;
#[cfg(feature = "dev")]
pub(crate) mod hover_log;
#[cfg(feature = "dev")]
pub(crate) mod preflight;
#[cfg(feature = "dev")]
pub(crate) mod probe_shield;
/// The scripted session, `WOW_TRAIN`: in a dev build and the PGO training build
/// (`scripts/pgo-train.sh`), never a player build.
#[cfg(any(feature = "dev", pgo_train))]
pub(crate) mod train;

use bevy::prelude::*;

/// `WOW_CAPTURE=list`: prints the harness scenario names, before any window or asset setup;
/// nothing in a player build.
pub(crate) fn print_scenario_names() {
    #[cfg(feature = "dev")]
    crate::dev::capture::print_scenario_names();
}

/// `WOW_PROBE=list`: prints the probe environment registry (`capture::probe_env`) before any window
/// or asset setup; nothing in a player build.
pub(crate) fn print_probe_vars() {
    #[cfg(feature = "dev")]
    crate::dev::capture::probe_env::print();
}

/// `WOW_HOVER_LOG_REPORT=<csv>`: prints a recorded hover-log run's report, with no window or game.
pub(crate) fn report_recorded_hover_log(_path: &str) {
    #[cfg(feature = "dev")]
    crate::dev::hover_log::report_recorded_file(_path);
}

/// A harness's stand-in resolver tables (`UiScript::set_unit_guids`) for a VM with no game behind
/// it, which the player build compiles out with the fixtures.
pub(crate) fn set_fixture_units(
    _script: &mut benilla_ui::script::UiScript,
    _guids: benilla_ui::script::UnitGuids,
) {
    #[cfg(any(feature = "dev", test))]
    _script.set_unit_guids(&_guids);
}

/// A harness's stand-in player aura list (`UiScript::set_player_auras`) for a VM with no game
/// behind it, which the player build compiles out with the fixtures.
pub(crate) fn set_fixture_player_auras(
    _script: &mut benilla_ui::script::UiScript,
    _auras: Vec<benilla_ui::script::AuraState>,
) {
    #[cfg(any(feature = "dev", test))]
    _script.set_player_auras(_auras);
}

/// A fixture's stand-in action slot (`UiScript::set_action`), compiled out of the player build with
/// the fixtures. These are live in every test build too, where the dev-dependencies turn the
/// fixtures on: the addon harness's tests seat a session through them.
pub(crate) fn set_fixture_action(
    _script: &mut benilla_ui::script::UiScript,
    _action: u32,
    _slot: Option<benilla_ui::script::ActionSlot>,
) {
    #[cfg(any(feature = "dev", test))]
    _script.set_action(_action, _slot);
}

/// A fixture's stand-in action state (`UiScript::set_action_state`), out of the player build.
pub(crate) fn set_fixture_action_state(
    _script: &mut benilla_ui::script::UiScript,
    _action: u32,
    _state: Option<benilla_ui::script::ActionState>,
) {
    #[cfg(any(feature = "dev", test))]
    _script.set_action_state(_action, _state);
}

/// A fixture's stand-in spellbook (`UiScript::set_spellbook`), compiled out of the player build.
pub(crate) fn set_fixture_spellbook(
    _script: &mut benilla_ui::script::UiScript,
    _state: benilla_ui::script::SpellBookState,
) {
    #[cfg(any(feature = "dev", test))]
    _script.set_spellbook(_state);
}

/// The instruments, debug panel first: `PerfPlugin` needs the egui plugin and context it sets up.
pub(crate) struct DevToolsPlugin;

impl Plugin for DevToolsPlugin {
    #[cfg_attr(not(feature = "dev"), allow(unused_variables))]
    fn build(&self, app: &mut App) {
        #[cfg(feature = "dev")]
        {
            app.add_plugins(crate::dev::debug_panel::DebugPanelPlugin)
                .add_plugins(crate::runtime::perf::PerfPlugin)
                // `WOW_FX_CENSUS=1`: where particle draws are addressed, and whether their view is
                // on.
                .add_plugins(crate::dev::capture::fx_draw_census_plugin)
                // `WOW_HOVER_LOG` and `WOW_ASSET_CHURN`: no-ops without their variable.
                .add_plugins(crate::dev::hover_log::HoverLogPlugin)
                .add_plugins(crate::dev::asset_churn::AssetChurnPlugin)
                // A banner per world entry naming the body, warning on states that invalidate a
                // reading (dead, GM mode, server-blocked movement); never env-gated.
                .add_plugins(crate::dev::preflight::PreflightPlugin)
                // A probe account's body gets vmangos `.cheat god` (damage stops at 1 hp) and GM
                // mode off on every world entry; inert on any other account.
                .add_plugins(crate::dev::probe_shield::ProbeShieldPlugin)
                // The view-class census: a warning per live camera key the pipeline warm missed.
                .add_plugins(crate::runtime::pipe_warm::census_systems)
                // The warning on a player whose equipment stays unsettled.
                .add_plugins(crate::units::entities::dev_systems)
                // The mute chord and the panel's kit player.
                .add_plugins(crate::sound::dev_systems);
        }
    }
}

/// The probe fleet: the capture harness and every scripted live probe, each inert without its own
/// environment variable. Added last so they observe the fully-built app.
pub(crate) struct DevProbesPlugin;

impl Plugin for DevProbesPlugin {
    fn build(&self, app: &mut App) {
        add_probes(app, false);
    }
}

/// Every probe at once, switched on or not, for the slot census to read their systems' slots.
#[cfg(test)]
pub(crate) struct EveryProbePlugin;

#[cfg(test)]
impl Plugin for EveryProbePlugin {
    fn build(&self, app: &mut App) {
        add_probes(app, true);
    }
}

/// Add each probe whose switch is set, or `every` one.
#[cfg_attr(not(feature = "dev"), allow(unused_variables))]
fn add_probes(app: &mut App, every: bool) {
    {
        // `WOW_TRAIN=<lua file>`: a scripted session, which the PGO training build carries too.
        #[cfg(any(feature = "dev", pgo_train))]
        if std::env::var_os("WOW_TRAIN").is_some() {
            app.add_plugins(crate::dev::train::TrainPlugin);
        } else if every {
            crate::dev::train::train_systems(app);
        }
        #[cfg(feature = "dev")]
        {
            // `$WOW_CAPTURE`: one deterministic screenshot, then exit.
            if crate::runtime::run_mode::scenario_active() {
                app.add_plugins(crate::dev::capture::CapturePlugin);
            } else if every {
                // The scenario itself needs its variable; its per-frame systems do not.
                crate::dev::capture::capture_systems(app);
            }
            // `WOW_LIVE_SHOT=<png>`: one live-run screenshot at `WOW_LIVE_SHOT_AT` s (default 12).
            if every || std::env::var("WOW_LIVE_SHOT").is_ok() {
                app.add_plugins(crate::dev::capture::LiveShotPlugin);
            }
            // `WOW_RIG="tauren druid 60 gear:heal-preraid-bis"`: finds or creates that body on the
            // probe account, logs in as it and applies level, spells, gear, spec and place.
            if every || std::env::var("WOW_RIG").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeRigPlugin);
            }
            // A covered macOS window drops to about 1 fps and probe schedules are wall-clock, so
            // these keep the window un-occludable: the `wall_clock` column of
            // `capture::probe_env::PROBE_VARS` plus four instruments. `WOW_LIVE_FPS` needs it from
            // the first tick, or an occluded settle under-warms the scene.
            if every
                || crate::dev::capture::probe_env::wall_clock_vars()
                    .chain([
                        "WOW_RIG",
                        "WOW_LIVE_FPS",
                        // On an occluded window a burst captures one stale drawable over and over.
                        "WOW_LIVE_SHOT",
                        "WOW_PICK",
                    ])
                    .any(|k| std::env::var(k).is_ok())
            {
                app.add_plugins(crate::dev::capture::ProbeFocusPlugin);
            }
            // `WOW_PROBE_CONTINUOUS=1`: a frame-time run keeps the loop continuous while the
            // window is unfocused, where bevy's `WinitSettings::game()` would rail it at 60 Hz.
            if every || std::env::var("WOW_PROBE_CONTINUOUS").as_deref() == Ok("1") {
                app.insert_resource(bevy::winit::WinitSettings {
                    focused_mode: bevy::winit::UpdateMode::Continuous,
                    unfocused_mode: bevy::winit::UpdateMode::Continuous,
                });
            }
            // `WOW_PROBE_CHAT=".go xyz …"`: sends GM or chat lines once in-world.
            if every || std::env::var("WOW_PROBE_CHAT").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeChatPlugin);
            }
            // `WOW_PROBE_LUA`: runs a chunk in the live UI VM once per world entry, across relogs.
            if every || std::env::var("WOW_PROBE_LUA").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeLuaPlugin);
            }
            // `WOW_PROBE_GLUE_LUA`: runs a chunk once in the stock glue VM, then one shot.
            if every || std::env::var("WOW_PROBE_GLUE_LUA").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeGlueLuaPlugin);
            }
            // `WOW_PROBE_DRAG="A>B"`: drags frame A onto B through the real pointer path.
            if every || std::env::var("WOW_PROBE_DRAG").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeDragPlugin);
            }
            // `WOW_PROBE_HOVER="A;B;…"`: crosses each frame's centre by the real pointer path.
            if every || std::env::var("WOW_PROBE_HOVER").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeHoverPlugin);
            }
            // `WOW_PROBE_KEY="Space@14"`: presses keys once in-world.
            if every || std::env::var("WOW_PROBE_KEY").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeKeyPlugin);
            }
            // `WOW_STRETCH=<name>`: a scripted quest stretch's verbs, filmstrip and verdict.
            if every || crate::dev::capture::stretch_active() {
                app.add_plugins(crate::dev::capture::StretchPlugin);
            }
            // `WOW_PROBE_EXIT_AT=<secs>`: bounds any scripted live probe's lifetime.
            if every || std::env::var("WOW_PROBE_EXIT_AT").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeExitPlugin);
            }
            // `WOW_PICK="<x>,<y>"`: every surface on the ray through a pixel, nearest first.
            if every || std::env::var("WOW_PICK").is_ok() {
                app.add_plugins(crate::dev::capture::PickProbePlugin);
            }
            // `WOW_PHASE=<uniqueId>`: per frame, the render phase and draw order of one placement.
            if std::env::var("WOW_PHASE").is_ok() {
                app.add_plugins(crate::dev::capture::PhaseProbePlugin);
            } else if every {
                crate::dev::capture::phase_probe::systems(app);
            }
            // `WOW_DEPTH="<x>,<y>"`: the winning depth at each pixel, in yards; `WOW_DEPTH_QUADS`
            // takes it at a particle quad's own pixels.
            if std::env::var("WOW_DEPTH").is_ok() || std::env::var("WOW_DEPTH_QUADS").is_ok() {
                app.add_plugins(crate::dev::capture::DepthProbePlugin);
            } else if every {
                crate::dev::capture::depth_probe::systems(app);
            }
            // `WOW_PROBE_RESIZE="<secs>:<W>x<H>"`: a mid-run resize, standing in for fullscreen.
            if every || std::env::var("WOW_PROBE_RESIZE").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeResizePlugin);
            }
            // `WOW_PARTICLE_CENSUS=<secs>`: per-emitter live counts, once.
            if every || std::env::var("WOW_PARTICLE_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::ParticleCensusPlugin);
            }
            // `WOW_LIFT_CENSUS`: per type-11/15 transport, its arm stage, cycle and visibility.
            if every || std::env::var("WOW_LIFT_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::LiftCensusPlugin);
            }
            // `WOW_STALL="<ms>[,<every_s>[,<after_s>]]"`: blocks the main loop on a schedule to
            // stage a tab-away; `0` only runs the frame-delta and occlusion monitor.
            if every || std::env::var("WOW_STALL").is_ok() {
                app.add_plugins(crate::dev::capture::StallPlugin);
            }
            // `WOW_TRAIL_CENSUS`: each ribbon streak's world extent; a rider on a moving deck must
            // draw a short one, since its edges are stored on the deck.
            if every || std::env::var("WOW_TRAIL_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::TrailCensusPlugin);
            }
            // `WOW_UNIT_VISUALS`: per nearby entity, a debug cube, real geometry or nothing.
            if every || std::env::var("WOW_UNIT_VISUALS").is_ok() {
                app.add_plugins(crate::dev::capture::UnitVisualsPlugin);
            }
            // `WOW_JITTER=<name>[,<start_s>]`: per frame, the camera, root and pose terms of the
            // nearest match's position as first and second differences, in mm and pixels.
            if every || std::env::var("WOW_JITTER").is_ok() {
                app.add_plugins(crate::dev::capture::JitterMeterPlugin);
            }
            // `WOW_DRESS_CENSUS`: per player, `PLAYER_FLAGS` hide bits against what is worn.
            if every || std::env::var("WOW_DRESS_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::DressCensusPlugin);
            }
            // `WOW_REVEAL=<frames>`: per frame after a snap, the cover and each residency term.
            if every || std::env::var("WOW_REVEAL").is_ok() {
                app.add_plugins(crate::dev::capture::RevealAuditPlugin);
            }
            // `WOW_ENTITY_CENSUS=<secs>`: per-archetype entity counts, once.
            if every || std::env::var("WOW_ENTITY_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::EntityCensusPlugin);
            }
            // `WOW_SAME_FRAME=1`: per frame, our pose as the render reads it against the frame's.
            if every || std::env::var("WOW_SAME_FRAME").is_ok() {
                app.add_plugins(crate::dev::capture::SameFramePlugin);
            }
            // `WOW_SCHED_CENSUS=1`: every schedule's systems in both worlds, then exit.
            if every || std::env::var("WOW_SCHED_CENSUS").is_ok() {
                app.add_plugins(crate::dev::capture::SchedCensusPlugin);
            }
            // `WOW_PROBE=melee`: fights the nearest enemy for the combat-text trace.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("melee") {
                app.add_plugins(crate::dev::capture::ProbeMeleePlugin);
            }
            // `WOW_PROBE=partner`: accepts group invites, as the party's second client.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("partner") {
                app.add_plugins(crate::dev::capture::ProbePartnerPlugin);
            }
            // `WOW_PROBE=crossing`: boards a cross-continent boat and reports the map seam.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("crossing") {
                app.add_plugins(crate::dev::capture::ProbeCrossingPlugin);
            }
            // `WOW_PROBE_INTERACT=<npc flag mask>`: right-clicks the nearest unit with the flag.
            if every || std::env::var("WOW_PROBE_INTERACT").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeInteractPlugin);
            }
            // `WOW_PROBE_LOOT=1`: loots each lootable corpse within reach, once.
            if every || std::env::var("WOW_PROBE_LOOT").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeLootPlugin);
            }
            // `WOW_PROBE=taxi`: flies Stormwind to Sentinel Hill on the real wire.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("taxi") {
                app.add_plugins(crate::dev::capture::ProbeTaxiPlugin);
            }
            // `WOW_PROBE=guardpoi`: checks a guard's `SMSG_GOSSIP_POI` against the server row.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("guardpoi") {
                app.add_plugins(crate::dev::capture::ProbeGuardPoiPlugin);
            }
            // `WOW_PROBE_BGQUEUE=1`: queues at Stormwind's Warsong Gulch battlemaster.
            if every || std::env::var("WOW_PROBE_BGQUEUE").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeBgQueuePlugin);
            }
            // `WOW_PROBE_BG=wsg|ab|av`: queues, ports by `AcceptBattlefieldPort`, takes a census.
            if every || std::env::var("WOW_PROBE_BG").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeBgPlugin);
            }
            // `WOW_PROBE_MAIL=1`: inbox, take, send and delete at the Goldshire mailbox.
            if every || std::env::var("WOW_PROBE_MAIL").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeMailPlugin);
            }
            // `WOW_PROBE_AUCTION=1`: browse, sell, owner list and cancel at a Stormwind auctioneer.
            if every || std::env::var("WOW_PROBE_AUCTION").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeAuctionPlugin);
            }
            // `WOW_PROBE_BANK=1`: the six-opcode bank wire at a banker.
            if every || std::env::var("WOW_PROBE_BANK").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeBankPlugin);
            }
            // `WOW_PROBE_BINDER=1`: binds at Innkeeper Keldamyr via `ConfirmBinder()`.
            if every || std::env::var("WOW_PROBE_BINDER").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeBinderPlugin);
            }
            // `WOW_PROBE_SERVICE=1`: per `UNIT_NPC_FLAGS` shape, the window an NPC's click opens.
            if every || std::env::var("WOW_PROBE_SERVICE").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeServicePlugin);
            }
            // `WOW_PROBE_VENDOR_SWAP=1`: one Goldshire vendor opened over the other's window.
            if every || std::env::var("WOW_PROBE_VENDOR_SWAP").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeVendorSwapPlugin);
            }
            // `WOW_PROBE_MODEL_CAMERA=1`: a `<Model>` pane's camera against an ortho control.
            if every || std::env::var("WOW_PROBE_MODEL_CAMERA").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeModelCameraPlugin);
            }
            // `WOW_PROBE_GMTICKET=1`: the five-opcode ticket wire through the live VM.
            if every || std::env::var("WOW_PROBE_GMTICKET").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeGmTicketPlugin);
            }
            // `WOW_PROBE_CHARTER=1`: buys, opens and renames a charter at a guild registrar.
            if every || std::env::var("WOW_PROBE_CHARTER").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeCharterPlugin);
            }
            // `WOW_PROBE_BOOK=1`: the item-text reader's per-frame cost at the Old Town plaque.
            if every || std::env::var("WOW_PROBE_BOOK").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeBookPlugin);
            }
            // `WOW_PROBE_CHEST=1`: the self unit's base anim id around opening a chest.
            if every || std::env::var("WOW_PROBE_CHEST").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeChestPlugin);
            }
            // `WOW_PROBE_GOQUEST=1`: a quest poster's status below and above its MinLevel.
            if every || std::env::var("WOW_PROBE_GOQUEST").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeGoQuestPlugin);
            }
            // `WOW_PROBE_CLAM=1`: whether using a clam opens loot on the item's own guid.
            if every || std::env::var("WOW_PROBE_CLAM").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeClamPlugin);
            }
            // `WOW_PROBE=castcancel`: hearths and presses W mid-cast, timing the local self-cancel.
            if every || std::env::var("WOW_PROBE").as_deref() == Ok("castcancel") {
                app.add_plugins(crate::dev::capture::ProbeCastCancelPlugin);
            }
            // `WOW_PROBE_CHARCREATE="<name>[,race,class,gender,…]"`: creates, then deletes it.
            if every || std::env::var("WOW_PROBE_CHARCREATE").is_ok() {
                app.add_plugins(crate::dev::capture::ProbeCharCreatePlugin);
            }
            // `WOW_REALM_SMOKE=1`: the realm-list walk `scripts/smoke.sh` runs.
            if every || std::env::var_os("WOW_REALM_SMOKE").is_some() {
                app.add_plugins(crate::dev::capture::RealmWalkPlugin);
            }
            // `WOW_LIVE_FPS=<frames>`: samples frame times on a live run, then exits.
            if every || std::env::var("WOW_LIVE_FPS").is_ok() {
                app.add_plugins(crate::dev::capture::LiveFpsPlugin);
            }
            // The engine's and scene's own instruments, each gated by its variable.
            app.add_plugins(benilla_world::instruments::InstrumentsPlugin { every });
            app.add_plugins(benilla_scene::instruments::SceneInstrumentsPlugin { every });
            // `WOW_PORTRAIT_TEST`, `WOW_CREATE_TEST`, `WOW_BOOTH_DUMP`, `WOW_BOOTH_LOG`: the model
            // booths' instruments.
            crate::ui_host::portrait::instruments(app, every);
            // `WOW_SOUND_PROBE`: the sound recorder's pump and its F9 marker.
            if every || std::env::var_os("WOW_SOUND_PROBE").is_some() {
                app.add_plugins(crate::sound::probe::plugin);
            }
            // `WOW_MM_PROBE=x,y,z`: a synthetic minimap slot for a server-less capture.
            if every || std::env::var_os("WOW_MM_PROBE").is_some() {
                app.add_plugins(crate::frames::minimap::probe_widget_systems);
            }
            // `WOW_UI_COST=1`: the frame's UI material events.
            if every || crate::ui_host::script::extract::ui_cost_enabled() {
                app.add_plugins(crate::ui_host::pass::cost_systems);
            }
            // `WOW_LOGOUT_SMOKE=1`: the scripted logout and second entry.
            if every || std::env::var_os("WOW_LOGOUT_SMOKE").is_some() {
                app.add_plugins(crate::glue::char_select::smoke_systems);
            }
            // Trace tag `pop` (`WOW_MOVE_TRACE`): the object index's size, once a second.
            if every || benilla_assets::trace::enabled_for("pop") {
                app.add_plugins(crate::net::population_systems);
            }
            // `WOW_PROBE_LOOK`, `WOW_PROBE_PITCH`, `WOW_PROBE_CAM`: each gated by its own
            // `from_env`, all ordered before `player::PlayerControlSet`.
            app.add_plugins(crate::dev::capture::ProbeLookPlugin);
            app.add_plugins(crate::dev::capture::ProbePitchPlugin);
            app.add_plugins(crate::dev::capture::ProbeCamPlugin);
            // The FPS journal (`WOW_FPS_JOURNAL`) is registered from `lib.rs` in every build.
        }
    }
}
