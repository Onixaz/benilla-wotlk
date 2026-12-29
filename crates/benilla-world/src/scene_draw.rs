//! What each view draws, filled from the frame's own culls: the world view's visible list, each
//! shadow cascade's casters and the draw flag the renderer extracts by, in place of Bevy's
//! visibility check, propagation, hidden sweep and directional caster check.
//!
//! The scene cull (`0x79a790`) decides once, kind by kind, what the frame draws, and the fill
//! reads its answers: a map chunk from the render-chunk list (`0x799e80`-`0x799ee2`), a building's
//! batch from its group's verdict (`0x79a160`), a placed doodad's from its own (`0x799980`,
//! `0x7987a0`), a unit's or GameObject's from its root's (`0x793060`, `0x793270`), both left as
//! [`crate::scene_list::SceneKept`] and read through [`SceneShown`]. The batches come off the
//! model walk's own list ([`ShownParts`]), so nothing is walked here to find what is hidden. The
//! kinds with no entry in the sort table (sky, clouds, decals, clutter, plates) are tested on their
//! boxes.
//!
//! A view on its own render layer (a portrait booth, a model frame, the minimap's composite) is no
//! world scene: it draws every subject of its layer ([`fill_layer_views`]), as a model frame draws
//! its whole scene (`0x823cb0`).

use bevy::camera::visibility::VisibilitySystems;
use bevy::light::SimulationLightSystems;
use bevy::prelude::*;

use crate::occlusion::OcclusionQueries;
use crate::scene_list::GroupCulls;
use crate::view::ViewDistance;
use crate::wmo_portal::SortPortalView;

mod bevy_passes;
mod casters;
mod drawn;
pub(crate) mod groups;
mod layers;
mod parts;
mod terrain;
mod verdict;
mod views;
mod world_view;

pub(crate) use bevy_passes::{drop_bevy_passes, drop_prepass_and_oit};
pub use layers::fill_layer_views;
pub use parts::ShownParts;
#[cfg(test)]
pub(crate) use parts::WalkCounts;
pub(crate) use parts::{part_lands, WalkQueue, Walked};
pub use terrain::{TerrainCell, TerrainCells, CELL_CHUNKS};
pub(crate) use verdict::{body_of, BodyVerdicts};
pub use verdict::{SceneShown, SceneVerdict};

#[cfg(test)]
mod tests;

/// The world views' fill ([`world_view`]), in the world render.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewFill;

/// The layer views' fill ([`fill_layer_views`]), after the frame's last writer of a layer view or
/// its subjects.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerFill;

/// The fills in the places of Bevy's passes.
pub(crate) fn plugin(app: &mut App) {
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
                .in_set(crate::schedule::WorldWork::Render),
        )
        .add_systems(PostUpdate, fill_layer_views.in_set(LayerFill));
}
