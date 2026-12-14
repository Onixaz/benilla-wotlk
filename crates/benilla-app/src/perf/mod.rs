//! Performance instrumentation and the standing dev HUD ([`PerfPlugin`]), plus the one
//! instrument that ships to players, the FPS journal ([`FpsJournalPlugin`]).
//!
//! The HUD is the always-on cost pill (top-center), toggled by the dev chord + `P`. While synced,
//! wall frame time measures the display's present grant, not our cost, so the pill's headline is
//! CPU ms and fps is drawn dim.
//!
//! - [`clock`]: the CPU clocks (process, main thread, machine) every number is denominated in,
//! - [`stats`]: the rolling windows the pill reads,
//! - [`hud`]: the cost pill,
//! - [`trace`] / [`journal`]: the CSV instruments (`WOW_STREAM_TRACE`, `WOW_FPS_JOURNAL`); the
//!   journal also answers the `fpsJournal` CVar, in every build,
//! - [`stall`]: the stuck-main-thread self-sampler (macOS),
//! - [`census`]: the env-gated premise counters.
//!
//! `clock` and `journal` compile in the player build; everything else is
//! `#[cfg(feature = "dev")]`, and the journal depends on nothing on the dev side.
//!
//! Apple GPUs lack `TIMESTAMP_QUERY_INSIDE_PASSES`, so bevy's render diagnostics carry CPU spans
//! only there; on Vulkan and DX12 their GPU spans are the journal's `gpu_*` columns. Whole-frame
//! GPU ms on Apple comes from pass-boundary timestamps, [`gpu`] (`WOW_GPU_MS=1`).

#[cfg(feature = "dev")]
mod blend_check;
#[cfg(feature = "dev")]
mod census;
mod clock;
#[cfg(feature = "dev")]
mod crash_inject;
#[cfg(feature = "dev")]
mod gpu;
#[cfg(feature = "dev")]
mod hud;
mod journal;
#[cfg(feature = "dev")]
mod main_split;
#[cfg(feature = "dev")]
mod phases;
#[cfg(all(feature = "dev", target_os = "macos"))]
mod stall;
#[cfg(feature = "dev")]
mod stats;
#[cfg(feature = "dev")]
mod trace;

#[cfg(feature = "dev")]
use bevy::prelude::*;

#[cfg(feature = "dev")]
pub(crate) use blend_check::BlendMismatchShared;
#[cfg(feature = "dev")]
pub(crate) use clock::{process_cpu_secs, process_faults, system_cpu_ticks, thread_cpu_table};
#[cfg(feature = "dev")]
pub(crate) use gpu::{GpuMsShared, WgpuCensusShared};
#[cfg(feature = "dev")]
pub(crate) use hud::PerfHud;
pub(crate) use journal::FpsJournalPlugin;
#[cfg(test)]
pub(crate) use journal::{on_cvar, FpsJournalSetting};
#[cfg(feature = "dev")]
pub(crate) use main_split::MainThreadSplit;

/// The frame budget: a 60 fps floor. No frame should exceed this.
pub const FRAME_BUDGET_MS: f32 = 1000.0 / 60.0;

/// The dev-side instruments as one plugin: everything in this module but the journal.
#[cfg(feature = "dev")]
pub struct PerfPlugin;

#[cfg(feature = "dev")]
impl Plugin for PerfPlugin {
    fn build(&self, app: &mut App) {
        // Bevy's render-pass diagnostics are registered by `FpsJournalPlugin`, in every build.
        main_split::plugin(app);
        app.init_resource::<stats::FrameStats>()
            .init_resource::<PerfHud>()
            .insert_resource(trace::StreamTrace {
                path: std::env::var("WOW_STREAM_TRACE").unwrap_or_default(),
                frame: 0,
                log_until: 0,
                prev_cpu_secs: None,
                prev_pipes_created: 0,
            })
            .add_systems(
                PostUpdate,
                // `toggle_hud` needs no ordering against the UI keyboard feed: its dev chord
                // cannot be typed text.
                // An instrument with no 12340 counterpart: it reads the frame, so it runs with the
                // render.
                (
                    hud::toggle_hud,
                    hud::refresh_hud_snapshot,
                    stats::sample_frame_time,
                )
                    .in_set(crate::game_loop::RenderStep::Read),
            )
            .add_systems(
                PostUpdate,
                hud::pill_quads.in_set(crate::ui_pass::UiQuadAppend),
            )
            // `Last`, so a row carries all of this frame's Stream chain; it runs untraced too, to
            // reset the per-frame counters.
            .add_systems(Last, trace::trace_stream);
        if std::env::var_os("WOW_MESH_HOLDERS").is_some() {
            app.add_systems(Last, census::mesh_holders);
        }
        // Before propagation, so the counts are what `mark_dirty_trees` and the visibility
        // propagation see this frame.
        if std::env::var_os("WOW_TABLE_CENSUS").is_some() {
            app.add_systems(bevy::app::Last, census::table_census);
        }
        if let Some(at) = std::env::var("WOW_ARCH_CENSUS")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            app.insert_resource(census::ArchCensusAt(at));
            app.add_systems(Last, census::arch_census);
        }
        if let Some(c) = census::res_census::ResCensus::from_env() {
            app.insert_resource(c);
            app.add_systems(Last, census::res_census::res_census);
        }
        counters(app, false);
        // `WOW_CRASH_INJECT=<at>`: armed here, on every platform, not in the macOS-only sampler.
        crash_inject::arm(app);
        #[cfg(target_os = "macos")]
        stall::plugin(app);
        phases::plugin(app);
        gpu::plugin(app);
        blend_check::plugin(app);
    }
}

/// The env-gated counters that run in `Update` and `PostUpdate`, each switched on by its variable,
/// or `every` one, for the slot census to read.
#[cfg(feature = "dev")]
fn counters(app: &mut App, every: bool) {
    if every || std::env::var_os("WOW_MESH_EVENTS").is_some() {
        app.add_systems(
            PostUpdate,
            census::count_mesh_events.in_set(crate::game_loop::Probe::Read),
        );
    }
    if every || std::env::var_os("WOW_PART_CHURN").is_some() {
        app.add_systems(
            PostUpdate,
            census::count_part_churn.in_set(crate::game_loop::Probe::Read),
        );
    }
    if every || std::env::var_os("WOW_CAM_CHANGED").is_some() {
        app.add_systems(
            bevy::app::PostUpdate,
            census::count_camera_changes.in_set(crate::game_loop::Probe::Read),
        );
    }
    if every || std::env::var_os("WOW_XFORM_CENSUS").is_some() {
        app.add_systems(
            bevy::app::PostUpdate,
            (
                census::transform_census,
                census::transform_census_by_archetype,
            )
                .chain()
                // Reads the world update's transforms ahead of their propagation.
                .in_set(crate::game_loop::PostPaint::WorldUpdate)
                .before(bevy::transform::TransformSystems::Propagate),
        );
    }
    if every
        || std::env::var("WOW_ROW_BLOAT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|n| n > 0)
    {
        app.add_systems(
            PostUpdate,
            census::row_bloat.in_set(crate::game_loop::Probe::Read),
        );
    }
    if let Some(at) = std::env::var("WOW_MESH_TOUCH")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .or(every.then_some(0.0))
    {
        app.insert_resource(census::MeshTouchAt(at));
        app.add_systems(
            PostUpdate,
            census::mesh_touch.in_set(crate::game_loop::Probe::Read),
        );
    }
    #[cfg(target_os = "macos")]
    if let Some(c) = census::cpu_census::CpuCensus::from_env() {
        app.insert_resource(c);
        app.add_systems(
            PostUpdate,
            census::cpu_census::cpu_census.in_set(crate::game_loop::Probe::Read),
        );
    } else if every {
        app.add_systems(
            PostUpdate,
            census::cpu_census::cpu_census.in_set(crate::game_loop::Probe::Read),
        );
    }
}

/// Every counter at once, switched on or not, for the slot census.
#[cfg(test)]
pub(crate) struct EveryCounterPlugin;

#[cfg(test)]
impl bevy::app::Plugin for EveryCounterPlugin {
    #[cfg_attr(not(feature = "dev"), allow(unused_variables))]
    fn build(&self, app: &mut bevy::app::App) {
        #[cfg(feature = "dev")]
        {
            counters(app, true);
            crash_inject::systems(app);
            phases::stamps(app);
        }
    }
}
