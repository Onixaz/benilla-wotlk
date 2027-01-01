//! What each view draws, filled from the frame's own culls: the world view's visible list, each
//! shadow cascade's casters and the draw flag the renderer extracts by, in place of Bevy's
//! visibility check, propagation, hidden sweep and directional caster check.
//!
//! The scene cull (`0x79a790`) decides once, kind by kind, what the frame draws, and the fill
//! reads its answers: a map chunk from the render-chunk list (`0x799e80`-`0x799ee2`), a building's
//! batch from its group's verdict (`0x79a160`), a placed doodad's from its own (`0x799980`,
//! `0x7987a0`), a unit's or GameObject's from its root's (`0x793060`, `0x793270`), both left as
//! [`benilla_world::scene_list::SceneKept`] and read through [`SceneShown`]. The batches come off
//! the model walk's own list ([`ShownParts`]), so nothing is walked here to find what is hidden. The
//! kinds with no entry in the sort table (sky, clouds, decals, clutter, plates) are tested on their
//! boxes.
//!
//! A view on its own render layer (a portrait booth, a model frame, the minimap's composite) is no
//! world scene: it draws every subject of its layer ([`fill_layer_views`]), as a model frame draws
//! its whole scene (`0x823cb0`).

use bevy::camera::visibility::VisibilitySystems;
use bevy::light::SimulationLightSystems;
use bevy::prelude::*;

use benilla_world::schedule::{LayerFill, ViewFill, WorldWork};
use benilla_world::view::ViewDistance;
use benilla_world::wmo_portal::SortPortalView;

use crate::occlusion::OcclusionQueries;
use crate::scene_list::GroupCulls;

mod bevy_passes;
mod casters;
mod drawn;
pub(crate) mod groups;
mod layers;
mod terrain;
mod views;
mod world_view;

pub use benilla_world::scene_draw::{
    body_of, part_lands, BodyVerdicts, Judged, LeftPart, SceneShown, SceneVerdict, ShownParts,
    TerrainCell, TerrainCells, WalkCounts, WalkQueue, Walked, CELL_CHUNKS,
};
pub(crate) use bevy_passes::{drop_bevy_passes, drop_prepass_and_oit};
pub use layers::fill_layer_views;

#[cfg(test)]
mod ext_shadow_tests;
#[cfg(test)]
mod tests;

/// Registers the view fills and strips Bevy's superseded visibility, transform propagation,
/// prepass and OIT passes in `finish()`.
pub(crate) struct SceneDrawPlugin;

impl Plugin for SceneDrawPlugin {
    fn build(&self, app: &mut App) {
        plugin(app);
    }

    fn finish(&self, app: &mut App) {
        drop_prepass_and_oit(app);
        drop_bevy_passes(app);
    }
}

/// The fills in the places of Bevy's passes.
pub fn plugin(app: &mut App) {
    app.init_resource::<TerrainCells>()
        .init_resource::<ShownParts>()
        .init_resource::<GroupCulls>()
        .init_resource::<drawn::Drawn>()
        .init_resource::<casters::Casters>()
        .init_resource::<OcclusionQueries>()
        .init_resource::<SortPortalView>()
        .init_resource::<ViewDistance>()
        .add_systems(
            PostUpdate,
            (
                world_view::fill_world_views
                    .in_set(ViewFill)
                    .in_set(VisibilitySystems::CheckVisibility),
                casters::fill_cascade_casters
                    .in_set(SimulationLightSystems::CheckLightVisibility)
                    .after(ViewFill),
                drawn::lower_flags
                    .after(ViewFill)
                    .after(SimulationLightSystems::CheckLightVisibility),
            )
                // The scene render's draw (`0x4f8ea0`), over the culls' answers.
                .in_set(WorldWork::Render),
        )
        .add_systems(PostUpdate, fill_layer_views.in_set(LayerFill));
}

#[cfg(test)]
mod pass_tests {
    use super::*;
    use bevy::pbr::{
        prepare_prepass_view_bind_group, prepare_previous_view_uniforms,
        queue_prepass_material_meshes, specialize_prepass_material_meshes,
    };
    use bevy::render::{Render, RenderApp};

    /// The shadow maps draw with the prepass's commands, which bind what
    /// `prepare_prepass_view_bind_group` builds: with it removed, the first creature that casts a
    /// shadow (`extShadowQuality` 1 to 5) panics the renderer. The rest of the prepass goes.
    #[test]
    fn the_shadow_maps_keep_their_view_bind_group() {
        let mut render_app = SubApp::new();
        render_app.add_systems(
            Render,
            (
                prepare_prepass_view_bind_group,
                prepare_previous_view_uniforms,
                specialize_prepass_material_meshes,
                queue_prepass_material_meshes,
            ),
        );
        let mut app = App::new();
        app.insert_sub_app(RenderApp, render_app);

        SceneDrawPlugin.finish(&mut app);

        app.sub_app_mut(RenderApp)
            .edit_schedule(Render, |schedule| {
                let graph = schedule.graph_mut();
                let kept = graph.remove_unbuilt_systems_in_set(prepare_prepass_view_bind_group);
                assert_eq!(kept, 1, "the shadow maps' bind group is no longer prepared");
                let prepass = graph.remove_unbuilt_systems_in_set(prepare_previous_view_uniforms)
                    + graph.remove_unbuilt_systems_in_set(specialize_prepass_material_meshes)
                    + graph.remove_unbuilt_systems_in_set(queue_prepass_material_meshes);
                assert_eq!(prepass, 0, "the unused prepass still runs");
            });
    }
}
