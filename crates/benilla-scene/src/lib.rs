//! benilla-scene: the scene's cull, occlusion queries, portal walk, visibility authority, retained
//! static pass and view fills, in 12340's scene render order (`0x79a870`: the cull `0x79a790` at
//! `0x79aa56`, the animate `0x821a20` at `0x79ac13`, then the draw).
//!
//! Reads world data and answer types from `benilla-world`, so `benilla-world` never depends on
//! `benilla-scene`, and knows nothing of `benilla-app` or gameplay.

use bevy::app::PluginGroupBuilder;
use bevy::prelude::*;

pub mod exterior_cull;
mod frame_marks;
#[cfg(feature = "dev")]
pub mod instruments;
pub mod liquid_cull;
pub mod model_visibility;
pub mod occlusion;
pub mod portal_paint;
pub mod portal_walk;
pub mod scene_cull;
pub mod scene_doodads;
pub mod scene_draw;
pub mod scene_list;
mod shaders;
pub mod static_gx;
#[cfg(test)]
pub(crate) mod testkit;
pub mod wdl_cull;

/// The scene renderer as one plugin group, added after `benilla_world::world_plugins::WorldPlugins`
/// by both `benilla-app` and `benilla-worldview`.
pub struct ScenePlugins;

impl PluginGroup for ScenePlugins {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
            .add(shaders::plugin)
            // The WMO portal PVS: groups reachable from the camera's, applied by `model_visibility`.
            .add(portal_walk::plugin)
            .add(occlusion::plugin)
            .add(scene_cull::SceneCullPlugin)
            .add(liquid_cull::plugin)
            .add(wdl_cull::plugin)
            .add(model_visibility::plugin)
            // What each view draws, filled from the culls' answers in place of Bevy's passes.
            .add(scene_draw::SceneDrawPlugin)
            // From inside a building, the exterior draws only through the flood's portal windows.
            .add(portal_paint::plugin)
            // The retained static-world pass; `WOW_STATIC_GX=0` opts out, registering nothing.
            .add(static_gx::StaticGxPlugin)
    }
}
