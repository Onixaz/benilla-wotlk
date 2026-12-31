//! The terrain cell index: maps each resident terrain cell's grid key to its mesh entity, read by
//! `benilla-scene`'s view fill and `crate::far_wall`.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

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

impl TerrainCells {
    /// The resident entity for cell `key`, if streamed.
    pub fn get(&self, key: &TerrainCell) -> Option<Entity> {
        self.0.get(key).copied()
    }
}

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
