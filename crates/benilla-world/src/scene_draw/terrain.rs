//! The terrain a frame draws: the map chunks the chunk cull listed (`0x799e80`-`0x799ee2`), through
//! the cell meshes they are baked into.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilityClass;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::system::SystemParam;
use bevy::ecs::world::DeferredWorld;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use super::views::Frusta;
use crate::occlusion::OcclusionQueries;
use crate::wmo_portal::SortPortalView;

/// Map chunks a terrain cell's mesh spans on a side. 12340 draws each listed chunk by itself; a
/// cell draws as one batch when the list names any of its chunks, a performance deviation.
pub const CELL_CHUNKS: u32 = benilla_assets::ADT_CELL_SPAN as u32;

/// A terrain cell's drawn mesh, by its place on the grid of [`CELL_CHUNKS`]-chunk cells.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[component(immutable, on_insert = cell_lands, on_remove = cell_goes)]
pub struct TerrainCell {
    pub cell_x: u32,
    pub cell_y: u32,
}

impl TerrainCell {
    /// The cell map chunk `(chunk_x, chunk_y)` is drawn in.
    pub fn of_chunk(chunk_x: u32, chunk_y: u32) -> Self {
        Self {
            cell_x: chunk_x / CELL_CHUNKS,
            cell_y: chunk_y / CELL_CHUNKS,
        }
    }
}

/// Each resident terrain cell's entity, kept as the cells come and go.
#[derive(Resource, Default)]
pub struct TerrainCells(HashMap<TerrainCell, Entity>);

fn cell_lands(mut world: DeferredWorld, ctx: HookContext) {
    let Some(&chunk) = world.get::<TerrainCell>(ctx.entity) else {
        return;
    };
    if let Some(mut chunks) = world.get_resource_mut::<TerrainCells>() {
        chunks.0.insert(chunk, ctx.entity);
    }
}

fn cell_goes(mut world: DeferredWorld, ctx: HookContext) {
    let Some(&chunk) = world.get::<TerrainCell>(ctx.entity) else {
        return;
    };
    if let Some(mut chunks) = world.get_resource_mut::<TerrainCells>() {
        // A tile streamed in again may already have taken the place.
        if chunks.0.get(&chunk) == Some(&ctx.entity) {
            chunks.0.remove(&chunk);
        }
    }
}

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
                let cell = self.by_chunk.0.get(&key);
                if let Some((entity, class, ..)) = cell.and_then(|&e| self.cells.get(e).ok()) {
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
