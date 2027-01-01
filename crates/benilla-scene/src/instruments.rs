//! Scene-crate dev instruments, compiled only under the `dev` feature.

use bevy::prelude::*;

/// Every scene instrument whose switch is set, or `every` one for a census of their slots.
#[derive(Default)]
pub struct SceneInstrumentsPlugin {
    pub every: bool,
}

impl Plugin for SceneInstrumentsPlugin {
    fn build(&self, app: &mut App) {
        crate::model_visibility::trace::plugin(app, self.every);
        // `WOW_OCCLUSION_STATS=1`: per frame, the occlusion build's counts.
        if self.every || std::env::var_os("WOW_OCCLUSION_STATS").is_some() {
            app.add_plugins(crate::occlusion::stats_systems);
        }
    }
}
