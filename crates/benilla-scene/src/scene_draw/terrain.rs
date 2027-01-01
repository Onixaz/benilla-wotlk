//! The terrain a frame draws: the map chunks the chunk cull listed (`0x799e80`-`0x799ee2`), through
//! the cell meshes they are baked into.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilityClass;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_world::scene_draw::{TerrainCell, TerrainCells};
use benilla_world::wmo_portal::SortPortalView;

use super::views::Frusta;
use crate::occlusion::OcclusionQueries;

/// The terrain cells and the frame's render-chunk list that draws them.
#[derive(SystemParam)]
pub(super) struct ListedTerrain<'w, 's> {
    #[allow(clippy::type_complexity)]
    cells: Query<
        'w,
        's,
        (
            Entity,
            &'static VisibilityClass,
            &'static GlobalTransform,
            Option<&'static Aabb>,
        ),
        With<TerrainCell>,
    >,
    by_chunk: Res<'w, TerrainCells>,
}

impl ListedTerrain<'_, '_> {
    /// Hands `draw` each cell the chunk cull listed a chunk of, once per listed chunk, with the
    /// views that list it: none while the scene render cleared the sort table (`0x79aa67`), and by
    /// their boxes before one has run.
    pub fn each(
        &self,
        occlusion: &OcclusionQueries,
        portal: &SortPortalView,
        frusta: &Frusta,
        mut draw: impl FnMut(Entity, &VisibilityClass, u32),
    ) {
        if occlusion.walked() {
            for c in occlusion.render_chunks() {
                let key = TerrainCell::of_chunk(c.chunk_x, c.chunk_y);
                let cell = self.by_chunk.get(&key);
                if let Some((entity, class, ..)) = cell.and_then(|e| self.cells.get(e).ok()) {
                    draw(entity, class, frusta.all());
                }
            }
        } else if portal.cull_runs() {
            for (entity, class, global, aabb) in &self.cells {
                draw(entity, class, frusta.meeting(global, aabb, false));
            }
        }
    }
}
