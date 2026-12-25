//! The engine's own instruments, one plugin a program adds beside [`crate::world_plugins`]: each
//! registers only when its switch is set, so a run without it does not schedule it, and the module
//! is compiled with the `dev` feature alone, so the player build has none of them. None has a 12340
//! counterpart.

use bevy::prelude::*;

/// Every engine instrument whose switch is set, or `every` one for a census of their slots.
#[derive(Default)]
pub struct InstrumentsPlugin {
    /// Registers each instrument whatever its switch says.
    pub every: bool,
}

impl Plugin for InstrumentsPlugin {
    fn build(&self, app: &mut App) {
        for instrument in [
            crate::doodad_anim::mat_anim::probe::plugin,
            crate::entity_shade::census::plugin,
            crate::model_render::visibility::trace::plugin,
            crate::rig_palette::census::plugin,
            crate::terrain_stream::merge::blob_vis::plugin,
        ] {
            instrument(app, self.every);
        }
        // `WOW_MERGE_CENSUS=1`: the merge census printer.
        if crate::static_merge::census_enabled() {
            app.add_systems(Update, crate::static_merge::log_merge_census);
        }
    }
}

/// A switch that names a number of seconds: `default` when it is set to anything else, `None` when
/// it is unset and the caller is not a census of `every` instrument.
pub(crate) fn secs(switch: &str, default: f32, every: bool) -> Option<f32> {
    match std::env::var(switch) {
        Ok(v) => Some(v.trim().parse().unwrap_or(default)),
        Err(_) => every.then_some(default),
    }
}
