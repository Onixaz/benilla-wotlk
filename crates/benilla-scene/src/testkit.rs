//! Shared test fixtures for `benilla-scene`'s cull, occlusion, liquid and horizon tests.

use std::sync::Arc;

use benilla_assets::coords::wow_to_bevy;
use benilla_world::terrain_stream::{FacetMap, FacetModels};
use bevy::camera::PerspectiveProjection;
use bevy::prelude::*;

use crate::occlusion::{OcclusionQueries, VolumeDef, WorldOccluderDef};

/// An empty-hull model source: the chunk's own faces suffice for the gather and buffer.
pub(crate) struct NoHull;
impl FacetModels for NoHull {
    fn m2(&self, _: &str) -> Option<Arc<benilla_movement::doodad::Model>> {
        None
    }
    fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
        None
    }
}

pub(crate) struct TallHull;
impl FacetModels for TallHull {
    fn m2(&self, _: &str) -> Option<Arc<benilla_movement::doodad::Model>> {
        use benilla_movement::math::{Bounds, Vec3 as Movec};
        Some(Arc::new(benilla_movement::doodad::Model {
            bounds: Bounds::new(Movec::new(-5.0, -5.0, 0.0), Movec::new(5.0, 5.0, 90.0)),
            collision_box: Bounds::new(Movec::new(-1.0, -1.0, 0.0), Movec::new(1.0, 1.0, 1.0)),
            vertices: Vec::new(),
            indices: Vec::new(),
            normals: Vec::new(),
        }))
    }
    fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
        None
    }
}

/// The smallest chunk geometry: 145 heights in `mcvt`, no positions.
pub(crate) fn chunk_mesh(index_x: u32, index_y: u32, mcvt: Vec<f32>) -> benilla_formats::ChunkMesh {
    benilla_formats::ChunkMesh {
        mcsh: None,
        shadow_shift: 0,
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        vertex_colors: Vec::new(),
        indices: Vec::new(),
        holes: 0,
        base_texture: None,
        layer_textures: Vec::new(),
        layer_effect_ids: Vec::new(),
        layer_flags: Vec::new(),
        env_base: false,
        alpha_map: None,
        shadow: None,
        pred_tex: [0; 64],
        no_effect_doodad: [false; 64],
        index_x,
        index_y,
        area_id: 0,
        impassable: false,
        liquids: Vec::new(),
        liquid_grids: Vec::new(),
        mcvt,
        base_z: 0.0,
        flags: 0,
        doodad_refs: Vec::new(),
        wmo_refs: Vec::new(),
    }
}

pub(crate) fn high_chunk_at(holes: u16, index_x: u32, index_y: u32) -> benilla_formats::ChunkMesh {
    let mut c = chunk_mesh(index_x, index_y, vec![50.0; 145]);
    c.holes = holes;
    c
}

pub(crate) fn high_map(holes: u16) -> FacetMap {
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(
        31,
        31,
        &[high_chunk_at(holes, 12, 12)],
        &[],
        &[],
        None,
        &NoHull,
    );
    map
}

/// A ridge whose chunk box reaches z 90 through one doodad while its terrain box stops at 50.
pub(crate) fn tall_map() -> FacetMap {
    let mut chunk = high_chunk_at(0, 12, 12);
    chunk.doodad_refs = vec![7];
    let origin = benilla_movement::terrain::MAP_ORIGIN;
    let doodad = benilla_formats::Doodad {
        model: "tall.mdx".to_string(),
        position: [116.0, 116.0, 0.0],
        rotation: [0.0, 0.0, 0.0],
        scale: 1.0,
        unique_id: 7,
        flags: 0,
        raw_scale: 1024,
        raw_position: [origin - 116.0, 0.0, origin - 116.0],
    };
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(31, 31, &[chunk], &[doodad], &[], None, &TallHull);
    map
}

pub(crate) fn camera_at(eye: [f32; 3], look: [f32; 3]) -> GlobalTransform {
    GlobalTransform::from(
        Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y),
    )
}

pub(crate) fn projection(fov: f32, aspect: f32, near: f32, far: f32) -> Projection {
    Projection::Perspective(PerspectiveProjection {
        fov,
        aspect_ratio: aspect,
        near,
        far,
        ..default()
    })
}

pub(crate) fn leak_verts(verts: &[[f32; 3]]) -> &'static [[f32; 3]] {
    Box::leak(verts.to_vec().into_boxed_slice())
}

pub(crate) fn set_tables(
    queries: &mut OcclusionQueries,
    volumes: Vec<VolumeDef>,
    occluders: Vec<WorldOccluderDef>,
) {
    queries.set_tables(
        Box::leak(volumes.into_boxed_slice()),
        Box::leak(occluders.into_boxed_slice()),
    );
}

pub(crate) fn big_wall(map_id: u32, x: f32) -> VolumeDef {
    VolumeDef {
        map_id,
        flags: 0,
        verts: leak_verts(&[
            [x, -200.0, -300.0],
            [x, 432.0, -300.0],
            [x, 432.0, 300.0],
            [x, -200.0, 300.0],
        ]),
    }
}

pub(crate) fn small_wall(map_id: u32, x: f32) -> VolumeDef {
    VolumeDef {
        map_id,
        flags: 0,
        verts: leak_verts(&[
            [x, -10.0, -10.0],
            [x, -10.0, 10.0],
            [x, 10.0, 10.0],
            [x, 10.0, -10.0],
        ]),
    }
}

pub(crate) fn side_wall(map_id: u32, x: f32, top_z: f32) -> WorldOccluderDef {
    WorldOccluderDef {
        map_id,
        depth: 0.0,
        verts: leak_verts(&[[x, -100.0, top_z], [x, 100.0, top_z]]),
    }
}
