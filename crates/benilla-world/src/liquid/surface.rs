//! The animated liquid surfaces: one shared material per (frame sheet, [`LiquidPath`], slide) over
//! a `texture_2d_array` of the sheet's frames, the sheet and the slide the surface's `LiquidType` row
//! names, the two spawn paths (an ADT chunk's MCLQ, a WMO group's MLIQ) and the flat mesh. The 24 fps
//! frame flip and the slide of lava and slime run in the shader off the wall clock, so no CPU mutates
//! a material; a deterministic run bakes the clock off (frame 0, no slide). Day and night follow
//! server time.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::ExtendedMaterial;
use bevy::prelude::*;

use super::query::{wet_footprint, FoamPatch, LiquidSource, WmoPool};
use crate::collision::liquid_layers;
use crate::lighting::WATER_SHININESS;
use crate::terrain_stream::{build_collider_task, PendingCollider};
use avian3d::prelude::{Collider, RigidBody};
use benilla_assets::coords::wow_to_bevy;
use benilla_assets::materials::{LiquidExt, LiquidMaterial};
use benilla_assets::LockRecover;
use benilla_assets::{liquid_frame_array, LiquidTables, RenderConfig, WorldAssets};
use benilla_formats::{
    read_texture_mip_chain, BlpMipChain, LiquidKind, LiquidMesh, LiquidTypeRow, LiquidTypes,
};

/// The shared liquid materials by [`LiquidKey`]; absent without client data.
#[derive(Resource, Default)]
pub(crate) struct LiquidAssets {
    materials: HashMap<LiquidKey, LiquidEntry>,
    /// Each `LiquidType` id's own sheet and slide: the reference binds the row's `Texture[0]`
    /// (`0x8a28f0`), so Outland's magma (15) is green, not the base lava. A row whose sheet did not
    /// load has its kind's base sheet here.
    type_sheets: HashMap<u32, TypeSheet>,
    /// Each kind's base sheet ([`FRAME_SETS`]), which stands still, for a type with no row.
    kind_sheets: HashMap<LiquidKind, usize>,
    /// The `LiquidType` rows, which decide how a liquid draws ([`TypeSettings`]).
    types: LiquidTypes,
}

/// The sheet a `LiquidType` draws and how it slides.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TypeSheet {
    /// The kind the sheet was built for.
    kind: LiquidKind,
    /// The frame sheet ([`LiquidKey::sheet`]).
    sheet: usize,
    slide: Slide,
}

/// The milliseconds a sheet takes to slide by one repeat across (u) and along (v), 0 to stand still.
type Slide = [u32; 2];

/// A type's [`Slide`]: `trunc(1000 / rate)`, and an axis with a rate of 0 is skipped (`0x8a34b0`).
/// Only lava and slime have rates ([`LiquidTypeRow::slide_rates`]): 40 s across, or 10 s along for a
/// building's and two instances'. The reference's phase is the machine's uptime (`0x86ae20`), so it
/// can't be matched.
fn slide(row: &LiquidTypeRow) -> Slide {
    row.slide_rates.map(|rate| {
        if rate > 0.0 {
            (1000.0 / rate) as u32
        } else {
            0
        }
    })
}

/// The shader's animation lane (`LiquidExt::anim`); without a `clock` it stays on frame 0, unmoved.
fn anim_lane([across, along]: Slide, frame_count: u32, clock: bool) -> Vec4 {
    Vec4::new(
        across as f32 / 1000.0,
        frame_count as f32,
        along as f32 / 1000.0,
        if clock { 1.0 } else { 0.0 },
    )
}

/// What a liquid's `LiquidType` row decides about how it draws: a WMO pool's environment
/// (`0x793d20`), its depth texture and the sheet's texture matrix, terrain water's too (`0x8a5590`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TypeSettings {
    /// `Flags & 0x200`: the exterior environment in any group.
    exterior: bool,
    /// `Texture[1]` is a depth swatch, colour and alpha both by V.
    swatch: bool,
    /// The sheet's texture-coordinate matrix, rows `a` and `b`: `RotZ(Float[1]·57.29578)` scaled
    /// by `Float[0]`, applied as `uv·M` (`0x8a5590`, constants `c[9..12]` of `vsLiquidWater`).
    sheet: [[f32; 2]; 2],
    /// `Float[2]`, the depth texture's V factor (`0x8a5590`), on the water program's surfaces only.
    depth_v: f32,
}

impl Default for TypeSettings {
    /// A type with no row: an interior-capable pool on the band texture, its sheet unscaled.
    fn default() -> Self {
        TypeSettings {
            exterior: false,
            swatch: false,
            sheet: [[1.0, 0.0], [0.0, 1.0]],
            depth_v: 1.0,
        }
    }
}

impl TypeSettings {
    pub(crate) fn from_row(row: &LiquidTypeRow) -> Self {
        let (sin, cos) = row.sheet_rotation.sin_cos();
        let scale = row.sheet_scale;
        TypeSettings {
            exterior: row.exterior_pool(),
            swatch: row.depth_texture.is_some_and(|t| t.is_swatch()),
            sheet: [[cos * scale, sin * scale], [-sin * scale, cos * scale]],
            depth_v: row.depth_v_scale,
        }
    }

    /// `uv` through the sheet matrix, row-vector order as the vertex program applies it.
    fn sheet_uv(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        let [a, b] = self.sheet;
        [u * a[0] + v * b[0], u * a[1] + v * b[1]]
    }
}

/// Which of the reference's three liquid renderers draws a surface: its dispatch sends the type
/// nibble to a category, and category 0 (nibbles 0/4/8) splits on the group's `MOGP.flags & 0x48`.
/// Magma and slime share one renderer per source, WMO or ADT, whatever the flags, so for them the
/// path only picks the fog block. Fog is per pass: the WMO liquid pass re-submits the smoothed
/// interior fog block under the same gate as the WMO geometry, so a pool fogs like its walls, while
/// ADT liquid submits none and draws under the scene block.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum LiquidPath {
    /// An ADT chunk's MCLQ: two stages, the depth swatch at `tc0 = (0.5, LUT[depthByte])` and the
    /// sheet at `tc1 = (col·¼, row·¼)`; no vertex colour. Also an exterior WMO pool whose type binds
    /// a depth swatch (WMO Ocean): 12340 draws both with the one water program (`0x8a5590`).
    Adt,
    /// A WMO group's MLIQ, exterior or exterior-lit (`MOGP.flags & 0x48 != 0`): one stage, a
    /// 9-float vertex with an up normal and a colour dword, `MapObjExtWater0.bls` bound.
    WmoExterior,
    /// A WMO group's MLIQ, a true interior (`MOGP.flags & 0x48 == 0`): one stage, a 6-float vertex
    /// with no normal, lighting off, no pixel program.
    WmoInterior,
}

impl LiquidPath {
    /// A WMO pool's renderer: interior only in an interior group (`MOGP.flags & 0x48 == 0`) and for
    /// a type without `LiquidType.Flags & 0x200`, the reference's exterior test (`0x793d20`); an
    /// exterior pool whose type binds a depth swatch draws the swatch, as terrain water does.
    pub(crate) fn wmo(group_interior: bool, pool: TypeSettings) -> Self {
        if group_interior && !pool.exterior {
            Self::WmoInterior
        } else if pool.swatch {
            Self::Adt
        } else {
            Self::WmoExterior
        }
    }

    fn interior_fog(self) -> bool {
        matches!(self, Self::WmoInterior)
    }

    /// The renderer selector `liquid.wgsl` branches on (`LiquidParams.path.x`).
    fn shader_id(self) -> f32 {
        match self {
            Self::Adt => 0.0,
            Self::WmoExterior => 1.0,
            Self::WmoInterior => 2.0,
        }
    }

    /// Does this arm's pool take its body colour from its own MOMT `diffColor`? Only the interior
    /// one: the exterior reads a live `Light.dbc` band, and ADT liquid has no MOMT.
    fn takes_material_body_color(self) -> bool {
        matches!(self, Self::WmoInterior)
    }
}

/// Which shared material a surface takes. The slide is the type's, which [`LiquidKind`] collapses
/// (lava is 3 on terrain and 19 in a building), so it keys the material too.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct LiquidKey {
    /// The frame sheet, built for one kind ([`LiquidAssets::sheet`]).
    sheet: usize,
    path: LiquidPath,
    slide: Slide,
}

/// The `LiquidType` a WMO pool draws as: an interior pool of a water type (1, 5, 9, 13, 17: ids
/// below 21 with `(id − 1) & 3 == 0`) takes WMO Water - Interior's row, 17, for its material
/// (`0x793d20`); every other pool, and every pool's sound and swim, keep the authored type.
fn drawn_type(path: LiquidPath, liquid_type: u32) -> u32 {
    if path == LiquidPath::WmoInterior
        && (1..21).contains(&liquid_type)
        && (liquid_type - 1) & 3 == 0
    {
        17
    } else {
        liquid_type
    }
}

struct LiquidEntry {
    material: Handle<LiquidMaterial>,
}

impl LiquidAssets {
    /// The sheet a surface of `liquid_type` and `kind` draws and its slide: the type's own where it
    /// was built for that kind, else the kind's base sheet, standing still.
    fn sheet(&self, liquid_type: u32, kind: LiquidKind) -> Option<(usize, Slide)> {
        match self.type_sheets.get(&liquid_type) {
            Some(own) if own.kind == kind => Some((own.sheet, own.slide)),
            _ => self.kind_sheets.get(&kind).map(|&sheet| (sheet, [0; 2])),
        }
    }

    /// The shared material for a surface's type, kind and renderer, if one was built and its frames
    /// loaded.
    pub(crate) fn material(
        &self,
        liquid_type: u32,
        kind: LiquidKind,
        path: LiquidPath,
    ) -> Option<Handle<LiquidMaterial>> {
        let (sheet, slide) = self.sheet(liquid_type, kind)?;
        self.materials
            .get(&LiquidKey { sheet, path, slide })
            .map(|e| e.material.clone())
    }

    /// The row's `LightID`, 0 for a type with no row.
    fn light_id(&self, liquid_type: u32) -> u32 {
        self.types.get(liquid_type).map_or(0, |row| row.light_id)
    }

    /// What a liquid of `liquid_type` takes from its row; the default for a type with no row.
    fn type_settings(&self, liquid_type: u32) -> TypeSettings {
        self.types
            .get(liquid_type)
            .map_or_else(TypeSettings::default, TypeSettings::from_row)
    }
}

#[cfg(test)]
impl LiquidAssets {
    /// A still sheet for a building's exterior pools.
    pub(crate) fn drawing_still() -> Self {
        Self {
            materials: HashMap::from([(
                LiquidKey {
                    sheet: 0,
                    path: LiquidPath::WmoExterior,
                    slide: [0; 2],
                },
                LiquidEntry {
                    material: Handle::default(),
                },
            )]),
            kind_sheets: HashMap::from([(LiquidKind::Still, 0)]),
            ..Default::default()
        }
    }
}

/// Marks a spawned liquid surface: one per MCNK liquid layer or WMO group pool.
#[derive(Component)]
pub struct LiquidSurface;

/// An ADT liquid layer's cull box and sphere in WoW axes (`0x7cde80`, `0x7ce520`): the owner
/// chunk's square in x/y, the layer's stored height range (`+0x28`, `+0x2c`) in z.
#[derive(Component, Clone, Copy, Debug)]
pub struct LiquidBounds {
    pub lo: Vec3,
    pub hi: Vec3,
    pub center: Vec3,
    pub radius: f32,
}

impl LiquidBounds {
    /// `0x7cde80`'s box over the owner chunk square `[min_x, min_y, max_x, max_y]` and the layer's
    /// stored height range (`+0x28`, `+0x2c`, `0x7cdeaf`-`0x7cdeb9`), with the sphere `0x7ce520`
    /// taken from the same box (`0x7ce539`, `0x7ce53f`).
    fn of(square: [f32; 4], [zlo, zhi]: [f32; 2]) -> Self {
        let lo = Vec3::new(square[0], square[1], zlo);
        let hi = Vec3::new(square[2], square[3], zhi);
        let center = (lo + hi) * 0.5;
        let radius = (hi - center).length();
        Self {
            lo,
            hi,
            center,
            radius,
        }
    }
}

/// The map chunk that owns an ADT liquid layer: the chunk whose liquid list holds it and that
/// `0x7c5b20` (`0x7d6ce1`) buckets its layers from, by its near-corner vertex (`0xcd8f38` at
/// `0x7c5b4d`), independently of the terrain gather `0x7c3e70` (`0x7d6cda`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiquidOwnerChunk {
    pub chunk_x: u32,
    pub chunk_y: u32,
}

/// The sort-table cull of the ADT liquid layers (`0x7935a0`): a layer passes its box against the
/// sort frustum (`0x7936f8`), the box buffer query with flags 0 (`0x793707`) and the volume query
/// on its sphere (`0x79371b`), read at the heights of the bucket `0x7c5b20` linked the layer into
/// (`0x792df0` at `0x7c5c28`, tail link `0x792e56`, from the near-corner vertex `0xcd8f38` and the
/// layer's clamped height range); a layer `0x7c5b20` did not bucket (empty liquid bounds, the
/// chunk's liquid-bounds frustum `0x7c5b3d`, or every layer box `0x7c5bdf`) is in no bucket, and
/// a sealed sort table (`0x79aa67`) draws none.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn cull_liquid_surfaces(
    camera: Query<(&GlobalTransform, &Projection), With<crate::view::WorldCamera>>,
    distance: Res<crate::view::ViewDistance>,
    sort_portal: Res<crate::wmo_portal::SortPortalView>,
    occlusion: Res<crate::occlusion::OcclusionQueries>,
    mut surfaces: Query<
        (&LiquidBounds, &LiquidOwnerChunk, &mut Visibility),
        (
            With<LiquidSurface>,
            Without<crate::billboard::BillboardCard>,
            Without<crate::particles::ChildDraw>,
        ),
    >,
) {
    let Ok((cam, proj)) = camera.single() else {
        return;
    };
    let cull = crate::scene_list::SceneCull::of_camera_with_sort(
        cam,
        proj,
        distance.farclip,
        &sort_portal,
    );
    for (bounds, chunk, mut vis) in &mut surfaces {
        let admitted = cull.sort_cull_runs()
            && cull.sort_keeps_box(bounds.lo, bounds.hi)
            && occlusion
                .liquid_chunk_bucket(chunk.chunk_x, chunk.chunk_y)
                .is_some_and(|bucket| {
                    !occlusion.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, bucket)
                        && !occlusion.volumes_occlude(bounds.center, bounds.radius)
                });
        vis.set_if_neq(if admitted {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

/// `WOW_NO_LIQUID`: hide every liquid surface and only the surface, since the swim grid, foam and
/// sound ride sibling components. An override run after both per-frame `Visibility` owners (the
/// liquid layer cull for ADT surfaces, `apply_model_visibility` for WMO pools), so it wins the
/// frame.
#[allow(clippy::type_complexity)]
pub(super) fn hide_liquid_surfaces(
    // A surface is never a card or a particle draw, whose `Visibility` the scene's animate touches.
    mut surfaces: Query<
        &mut Visibility,
        (
            With<LiquidSurface>,
            Without<crate::billboard::BillboardCard>,
            Without<crate::particles::ChildDraw>,
        ),
    >,
) {
    for mut vis in &mut surfaces {
        if *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
    }
}

/// The surface's `LiquidType` id, whose row names the ambient loop (`0x4d2390`), on every liquid
/// surface; the driver reads the geometry off the same entity's `WaterChunkInfo`.
#[derive(Component)]
pub(crate) struct LiquidSoundSource {
    pub(crate) liquid_type: u32,
}

/// Spawn an ADT tile's liquid surfaces into `entities`, to despawn with the tile. Each layer comes
/// with its owner chunk's x/y square `[min_x, min_y, max_x, max_y]` and the chunk's grid
/// coordinates (`0x7c5b20` buckets it by that chunk's near corner); its cull box (`0x7cde80`)
/// takes the z range from the layer's stored `+0x28`/`+0x2c` fields (`height_range`).
pub(crate) fn spawn_liquids<'a>(
    commands: &mut Commands,
    liquids: impl Iterator<Item = (&'a LiquidMesh, [f32; 4], (u32, u32))>,
    liquid_assets: Option<&LiquidAssets>,
    meshes: &mut Assets<Mesh>,
    entities: &mut Vec<Entity>,
) {
    let Some(liquid) = liquid_assets else {
        return;
    };
    // A chunk's layers arrive together, in its list's order.
    let (mut last, mut layer) = (None, 0u8);
    for (lq, square, (chunk_x, chunk_y)) in liquids {
        layer = if last == Some((chunk_x, chunk_y)) {
            layer.saturating_add(1)
        } else {
            0
        };
        last = Some((chunk_x, chunk_y));
        // The scene fog: the ADT passes submit none and draw under the scene submit.
        let Some(material) = liquid.material(lq.liquid_type, lq.kind, LiquidPath::Adt) else {
            continue; // this kind's frames failed to load (warned at setup)
        };
        let Some(height_range) = lq.height_range else {
            continue; // every ADT layer carries its stored range (`0x7c5857`, `0x7c5a0f`)
        };
        let mut info =
            wet_footprint(lq, &Transform::IDENTITY, LiquidSource::AdtChunk).in_layer(layer);
        info.light_id = liquid.light_id(lq.liquid_type);
        let foam = !lq.kind.is_fullbright(); // white surf is a water thing
        let water = foam.then(|| liquid.type_settings(lq.liquid_type));
        entities.push(
            commands
                .spawn((
                    // Water through its type's sheet and depth matrices (Orange Slime's sheet is ×2,
                    // its depth V ×8.5); magma keeps its own coordinates.
                    Mesh3d(meshes.add(liquid_bevy_mesh(
                        lq,
                        None,
                        water.as_ref(),
                        water.map_or(1.0, |t| t.depth_v),
                    ))),
                    MeshMaterial3d(material),
                    Transform::IDENTITY,
                    LiquidSurface,
                    LiquidBounds::of(square, height_range),
                    LiquidOwnerChunk { chunk_x, chunk_y },
                    // Exterior scene: the ADT liquid producer is called only from the per-window
                    // populate, like ADT terrain and doodads, one entity per MCNK layer.
                    crate::exterior_cull::ExteriorScene,
                    info,
                    LiquidSoundSource {
                        liquid_type: lq.liquid_type,
                    },
                ))
                .id(),
        );
        if foam {
            commands
                .entity(*entities.last().expect("just pushed"))
                .insert(FoamPatch);
        }
        // The waterline for the camera sweep under `cameraWaterCollision`, and what the blob shadow
        // lands on (`LiquidDecal`).
        // Built off-thread like the terrain's own trimesh: a tile carries up to 256 layers.
        if let Some((verts, tris)) = liquid_collider_data(lq) {
            commands
                .entity(*entities.last().expect("just pushed"))
                .insert(PendingCollider::new(
                    build_collider_task(verts, tris),
                    Some(liquid_layers()),
                    true,
                ));
        }
    }
}

/// The collision trimesh input for one [`LiquidMesh`]: the render mesh's own wet-cell triangles,
/// `None` when every cell is dry.
fn liquid_collider_data(lq: &LiquidMesh) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let tris: Vec<[u32; 3]> = lq
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    if tris.is_empty() {
        return None;
    }
    let verts: Vec<Vec3> = lq.positions.iter().map(|p| wow_to_bevy(*p)).collect();
    Some((verts, tris))
}

/// [`liquid_collider_data`] built inline, for a WMO group's few pools.
fn liquid_collider(lq: &LiquidMesh) -> Option<Collider> {
    liquid_collider_data(lq).map(|(verts, tris)| Collider::trimesh(verts, tris))
}

/// The colour a pool takes from its own MOMT `diffColor`, by its MLIQ `materialId`: any interior one,
/// lava and slime as well as water (`0x793f15`). An exterior pool's vertices are white (`0x793f0c`).
fn body_color(
    path: LiquidPath,
    lq: &LiquidMesh,
    material_diff_color: &[[f32; 3]],
) -> Option<[f32; 3]> {
    if !path.takes_material_body_color() {
        return None;
    }
    material_diff_color
        .get(usize::from(lq.material_id?))
        .copied()
}

/// The render mesh for one [`LiquidMesh`] in its own space (absolute for MCLQ, model-local for WMO
/// liquid): a flat up normal, the tiling UVs (through a water type's `sheet` matrix), and the
/// per-vertex depth `V` in UV1.x, times `depth_v` (the water program's depth-texture matrix).
fn liquid_bevy_mesh(
    lq: &LiquidMesh,
    body_color: Option<[f32; 3]>,
    sheet: Option<&TypeSettings>,
    depth_v: f32,
) -> Mesh {
    let positions: Vec<[f32; 3]> = lq
        .positions
        .iter()
        .map(|p| wow_to_bevy(*p).to_array())
        .collect();
    let n = positions.len();
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    // WoW up (0, 0, 1) is Bevy up (0, 1, 0).
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; n]);
    let uvs = match sheet {
        Some(pool) => lq.uvs.iter().map(|&uv| pool.sheet_uv(uv)).collect(),
        None => lq.uvs.clone(),
    };
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    let uv1: Vec<[f32; 2]> = lq.depths.iter().map(|&d| [d * depth_v, 0.0]).collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, uv1);
    // An interior pool's `MOMT.diffColor` rides the vertex colour, where the reference's interior
    // vertex carries it, keeping one material per lane; other lanes take the shader's white.
    if let Some([red, green, blue]) = body_color {
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[red, green, blue, 1.0]; n]);
    }
    mesh.insert_indices(Indices::U32(lq.indices.clone()));
    mesh
}

/// Spawn a WMO group's liquid surfaces at the building's placement `transform`, pushed onto
/// `entities` to despawn with the placement. `interior` is the group's `MOGI & 0x48 == 0` class,
/// which with the pool's type picks the renderer and the fog block ([`LiquidPath::wmo`]); `pool`
/// scopes each surface to its room and floor.
pub(crate) fn spawn_wmo_liquids<'a>(
    commands: &mut Commands,
    liquids: impl Iterator<Item = &'a LiquidMesh>,
    liquid_assets: Option<&LiquidAssets>,
    meshes: &mut Assets<Mesh>,
    transform: Transform,
    interior: bool,
    pool: WmoPool,
    // The owning root's MOMT `diffColor` table: MOMT lives in the root, not the group file.
    material_diff_color: &[[f32; 3]],
    entities: &mut Vec<Entity>,
) {
    let Some(liquid) = liquid_assets else {
        return;
    };
    for lq in liquids {
        let path = LiquidPath::wmo(interior, liquid.type_settings(lq.liquid_type));
        // The type the pool draws as: an interior water pool takes 17's row (`0x793d20`).
        let draw_type = drawn_type(path, lq.liquid_type);
        let type_settings = liquid.type_settings(draw_type);
        let Some(material) = liquid.material(draw_type, lq.kind, path) else {
            continue; // this kind's frames failed to load (warned at setup)
        };
        let surface = commands
            .spawn((
                // The sheet matrix is the water material's; magma and slime keep their own UVs.
                // The depth matrix is the water program's (`LiquidPath::Adt`); the WMO programs read
                // the depth as their alpha ramp, untransformed.
                Mesh3d(meshes.add(liquid_bevy_mesh(
                    lq,
                    body_color(path, lq, material_diff_color),
                    (!lq.kind.is_fullbright()).then_some(&type_settings),
                    if path == LiquidPath::Adt {
                        type_settings.depth_v
                    } else {
                        1.0
                    },
                ))),
                MeshMaterial3d(material),
                transform,
                LiquidSurface,
                // Bit 30 is the interior-fog lane (`liquid.wgsl`'s `room_fog`), written each frame
                // by the `Visibility` authority off the pool's room; spawned clear.
                bevy::mesh::MeshTag(0),
                // Every kind, the lava and slime hum too.
                LiquidSoundSource {
                    liquid_type: lq.liquid_type,
                },
            ))
            .id();
        // Every kind carries the swim grid, so lava and slime swim; their damage is not modelled.
        let mut info = wet_footprint(lq, &transform, LiquidSource::WmoGroup(pool));
        info.light_id = liquid.light_id(lq.liquid_type);
        commands.entity(surface).insert(info);
        if !lq.kind.is_fullbright() {
            commands.entity(surface).insert(FoamPatch);
        }
        // The camera's waterline, model-local under the entity's placement `transform`.
        if let Some(collider) = liquid_collider(lq) {
            commands
                .entity(surface)
                .insert((collider, RigidBody::Static, liquid_layers()));
        }
        entities.push(surface);
    }
}

/// Each kind's base sheet, the `Texture[0]` of its base `LiquidType` row (1–4, and 9 for rapids), as
/// `(kind, template)`; a type whose row names a sheet draws that one instead ([`LiquidAssets`]).
const FRAME_SETS: &[(LiquidKind, &str)] = &[
    (LiquidKind::Still, "XTextures\\river\\lake_a.%d.blp"),
    (LiquidKind::Rapids, "XTextures\\river\\fast_a.%d.blp"),
    (LiquidKind::Ocean, "XTextures\\ocean\\ocean_h.%d.blp"),
    // Fullbright: the sheet is the opaque, unlit, fogged body. Magma comes from both the WMO pools
    // and the ADT magma queue; the reference has no ADT queue for slime.
    (LiquidKind::Magma, "XTextures\\lava\\lava.%d.blp"),
    (LiquidKind::Slime, "XTextures\\slime\\slime.%d.blp"),
];

/// The frames `0x8a2450` loads for a `%d` sheet: 1 to 30.
const SHEET_FRAMES: u32 = 30;

pub(super) fn setup_liquid(
    mut commands: Commands,
    config: Option<Res<RenderConfig>>,
    world_assets: Option<ResMut<WorldAssets>>,
    tables: Option<Res<LiquidTables>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<LiquidMaterial>>,
) {
    let (Some(_config), Some(mut world_assets)) = (config, world_assets) else {
        return; // no client data → no terrain, so no water either
    };
    // Light, fog and the water swatches come off the shared global-light buffer, as for terrain.
    let mut assets = LiquidAssets::default();
    if let Some(tables) = &tables {
        assets.types = tables.0.types.clone();
    }
    let mut builder = SheetBuilder {
        world_assets: &mut world_assets,
        images: &mut images,
        materials: &mut materials,
        built: HashMap::new(),
        sheets: Vec::new(),
        frames: HashMap::new(),
    };
    for &(kind, template) in FRAME_SETS {
        match builder.sheet(template, kind) {
            Some(sheet) => {
                assets.kind_sheets.insert(kind, sheet);
                builder.add_materials(&mut assets, sheet, kind, [0; 2]);
            }
            None => warn!("liquid: no frames for {template} — {kind:?} water will not render"),
        }
    }
    // Each type's own `Texture[0]` (`0x8a27c0`), built for the kind its class draws.
    if let Some(tables) = tables {
        let types = &tables.0.types;
        for (id, row) in types.iter() {
            let Some(kind) = types.kind(id) else {
                continue;
            };
            let own = row.sheet.as_deref().and_then(|template| {
                let sheet = builder.sheet(template, kind);
                if sheet.is_none() {
                    warn!("liquid: no frames for {template} — LiquidType {id} takes {kind:?}'s");
                }
                sheet
            });
            let Some(sheet) = own.or_else(|| assets.kind_sheets.get(&kind).copied()) else {
                continue;
            };
            let slide = slide(row);
            assets
                .type_sheets
                .insert(id, TypeSheet { kind, sheet, slide });
            builder.add_materials(&mut assets, sheet, kind, slide);
        }
    }
    info!(
        "liquid: loaded {} frame sheet(s) for {} liquid type(s)",
        builder.sheets.len(),
        assets.type_sheets.len()
    );
    commands.insert_resource(assets);
}

/// Builds each distinct (sheet, kind) once, and its materials: one per renderer for each slide its
/// types ask for.
struct SheetBuilder<'a> {
    world_assets: &'a mut WorldAssets,
    images: &'a mut Assets<Image>,
    materials: &'a mut Assets<LiquidMaterial>,
    /// By lowercased template and kind; `None` where the frames failed to load.
    built: HashMap<(String, LiquidKind), Option<usize>>,
    /// The frame array of each built sheet, by [`LiquidKey::sheet`].
    sheets: Vec<FrameArray>,
    /// The frame arrays by lowercased template and DC flattening, shared across kinds.
    frames: HashMap<(String, bool), Option<FrameArray>>,
}

/// A sheet's frame array and how many frames it holds.
type FrameArray = (Handle<Image>, u32);

impl SheetBuilder<'_> {
    fn sheet(&mut self, template: &str, kind: LiquidKind) -> Option<usize> {
        let name = template.to_ascii_lowercase();
        if let Some(&built) = self.built.get(&(name.clone(), kind)) {
            return built;
        }
        // Deviation: water frames have their per-frame mean flattened (`flatten_frame_dc`), because
        // mipping turns the shipped frames' drifting means into a flicker on distant water; magma
        // and slime keep theirs, the body's intended pulse.
        let normalize_dc = !kind.is_fullbright();
        let frames = self
            .frames
            .entry((name.clone(), normalize_dc))
            .or_insert_with(|| {
                load_frame_array(self.world_assets, self.images, template, normalize_dc)
            })
            .clone();
        let sheet = frames.map(|frames| {
            self.sheets.push(frames);
            self.sheets.len() - 1
        });
        self.built.insert((name, kind), sheet);
        sheet
    }

    fn add_materials(
        &mut self,
        assets: &mut LiquidAssets,
        sheet: usize,
        kind: LiquidKind,
        slide: Slide,
    ) {
        let (frames, frame_count) = self.sheets[sheet].clone();
        // Blend per kind, over the device defaults every reference setter pushes and pops against.
        // Water and ocean: blend mode 2 (`SRC_ALPHA / INV_SRC_ALPHA`), depth write off (which is
        // not modelled). Magma and slime: blend stays 0 (disabled) with depth test and write on
        // (ids `0x10`/`0x12`), as the ADT lava pass sets and the WMO arm leaves it, so they are
        // opaque. All four liquid passes turn culling off at entry; `glFrontFace` is never
        // imported.
        let alpha_mode = if kind.is_fullbright() {
            AlphaMode::Opaque
        } else {
            AlphaMode::Blend
        };
        // One material per renderer, all on one frame array.
        for path in [
            LiquidPath::Adt,
            LiquidPath::WmoExterior,
            LiquidPath::WmoInterior,
        ] {
            let key = LiquidKey { sheet, path, slide };
            if assets.materials.contains_key(&key) {
                continue; // another type of the same sheet and slide
            }
            let material = self.materials.add(ExtendedMaterial {
                base: StandardMaterial {
                    // The shader does the WoW lighting.
                    unlit: true,
                    alpha_mode,
                    cull_mode: None,
                    double_sided: true,
                    // Water takes the water-pass slot of the reference's interleave
                    // (`sky_order::WATER_BIAS`); the opaque kinds take no rung.
                    depth_bias: if kind.is_fullbright() {
                        0.0
                    } else {
                        crate::sky_order::WATER_BIAS
                    },
                    ..default()
                },
                extension: LiquidExt {
                    frames: frames.clone(),
                    // x = fullbright (the sheet times the vertex colour, still fogged); y = the ocean
                    // swatch; z = the interior fog block; w = water's sun-sheen exponent.
                    kind: Vec4::new(
                        if kind.is_fullbright() { 1.0 } else { 0.0 },
                        if kind == LiquidKind::Ocean { 1.0 } else { 0.0 },
                        if path.interior_fog() { 1.0 } else { 0.0 },
                        WATER_SHININESS,
                    ),
                    // Which of the reference's three liquid renderers `liquid.wgsl` runs.
                    path: Vec4::new(path.shader_id(), 0.0, 0.0, 0.0),
                    anim: anim_lane(slide, frame_count, !crate::dev_state::deterministic_run()),
                    light_buf: self.world_assets.shared_light.clone(),
                },
            });
            assets.materials.insert(key, LiquidEntry { material });
        }
    }
}

/// Decode a `%d` sheet's frames `1..=30` with their authored mips into one repeating, anisotropic
/// array, stopping at the first missing, non-square or mis-sized frame; returns it and the count
/// loaded.
fn load_frame_array(
    world_assets: &mut WorldAssets,
    images: &mut Assets<Image>,
    template: &str,
    normalize_dc: bool,
) -> Option<FrameArray> {
    let mut frames: Vec<BlpMipChain> = Vec::new();
    let mut size = 0u32;
    for i in 1..=SHEET_FRAMES {
        let path = template.replacen("%d", &i.to_string(), 1);
        let Ok(chain) = read_texture_mip_chain(&mut world_assets.chain.lock_recover(), &path)
        else {
            break;
        };
        if chain.width != chain.height {
            break; // water frames are square; bail rather than build a ragged array
        }
        if size == 0 {
            size = chain.width;
        } else if chain.width != size {
            break; // a frame at a different resolution can't share the array
        }
        frames.push(chain);
    }
    if frames.is_empty() {
        return None;
    }
    let loaded = frames.len() as u32;
    Some((images.add(liquid_frame_array(frames, normalize_dc)), loaded))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12340's periods (`0x8a34b0`) over the shipped rates: most terrain's lava slides across once in
    /// 40 s, a building's along once in 10 s; an axis without a rate stands still.
    #[test]
    fn a_slides_period_is_a_thousand_over_its_rate() {
        let of = |slide_rates| {
            slide(&LiquidTypeRow {
                flags: 0,
                class: 2,
                sound_id: 0,
                light_id: 0,
                vertex_format: None,
                depth_ramp: None,
                sheet: None,
                depth_texture: None,
                sheet_scale: 1.0,
                sheet_rotation: 0.0,
                depth_v_scale: 1.0,
                slide_rates,
            })
        };
        assert_eq!(of([0.025, 0.0]), [40_000, 0]);
        assert_eq!(of([0.0, 0.1]), [0, 10_000]);
        assert_eq!(of([0.0, 0.0]), [0, 0]);
    }

    /// The shader gets the periods in seconds, across in x and along in z.
    #[test]
    fn the_animation_lane_carries_the_slide_in_seconds() {
        assert_eq!(
            anim_lane([40_000, 0], 30, true),
            Vec4::new(40.0, 30.0, 0.0, 1.0)
        );
        assert_eq!(
            anim_lane([0, 10_000], 30, false),
            Vec4::new(0.0, 30.0, 10.0, 0.0)
        );
    }

    /// An interior pool of any kind carries its MOMT colour on its vertices (`0x793f15`); an exterior
    /// pool and terrain have none, which the shader reads as white (`0x793f0c`, `0x7ce448`).
    #[test]
    fn an_interior_pool_of_any_kind_takes_its_materials_colour() {
        let table = [[0.0; 3], [0.5, 0.25, 0.125]];
        for kind in [LiquidKind::Still, LiquidKind::Magma, LiquidKind::Slime] {
            let mut lq = one_sheet([0.0; 3]);
            lq.kind = kind;
            lq.material_id = Some(1);
            let color = body_color(LiquidPath::WmoInterior, &lq, &table);
            assert_eq!(color, Some(table[1]), "{kind:?}");
            assert_eq!(body_color(LiquidPath::WmoExterior, &lq, &table), None);
            assert_eq!(body_color(LiquidPath::Adt, &lq, &table), None);
            let mesh = liquid_bevy_mesh(&lq, color, None, 1.0);
            let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
                mesh.attribute(Mesh::ATTRIBUTE_COLOR)
            else {
                panic!("{kind:?}: no vertex colour");
            };
            assert_eq!(colors[..], [[0.5, 0.25, 0.125, 1.0]; 4], "{kind:?}");
        }
    }

    /// An empty-hull model source: the chunk's own faces suffice for the gather and buffer.
    struct NoModels;
    impl crate::terrain_stream::FacetModels for NoModels {
        fn m2(&self, _: &str) -> Option<std::sync::Arc<benilla_movement::doodad::Model>> {
            None
        }
        fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
            None
        }
    }

    /// The smallest chunk geometry: 145 heights in `mcvt`, no positions.
    fn chunk_mesh(index_x: u32, index_y: u32) -> benilla_formats::ChunkMesh {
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
            mcvt: vec![0.0; 145],
            base_z: 0.0,
            flags: 0,
            doodad_refs: Vec::new(),
            wmo_refs: Vec::new(),
        }
    }

    /// One flat MCLQ-style layer at height `z` over its 8×8 tile grid.
    fn liquid_grid(z: f32) -> benilla_formats::ChunkLiquidGrid {
        benilla_formats::ChunkLiquidGrid {
            kind: 1,
            min_height: z,
            max_height: z,
            cells: Some([0; 64]),
            x_offset: 0,
            y_offset: 0,
            width: 8,
            height: 8,
            exists: Vec::new(),
            heights: vec![z; 81],
        }
    }

    /// A chunk at tile (31, 31), index (15, 13) — grid (511, 509) — flat at terrain height
    /// `terrain_z`, with a flat liquid layer at each height in `layers`.
    fn chunk_with_liquids(terrain_z: f32, layers: &[f32]) -> benilla_formats::ChunkMesh {
        let mut chunk = chunk_mesh(15, 13);
        chunk.mcvt = vec![terrain_z; 145];
        chunk.liquid_grids = layers.iter().map(|&z| liquid_grid(z)).collect();
        chunk
    }

    /// A map whose one chunk is tile (31, 31), index (15, 13): grid (511, 509), spanning
    /// x 66.7..100 and y 0..33.3, flat at height `z` (about the camera's 0), with one layer at
    /// z 5, gathered in bucket 2 from an eye at x = -1 facing +x.
    fn flat_map(z: f32) -> crate::terrain_stream::FacetMap {
        let chunk = chunk_with_liquids(z, &[5.0]);
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoModels);
        map
    }

    /// The cull box of a flat layer at height `z` over map chunk `(chunk_x, chunk_y)`'s square.
    fn layer_bounds(
        map: &crate::terrain_stream::FacetMap,
        chunk_x: u32,
        chunk_y: u32,
        z: f32,
    ) -> LiquidBounds {
        let tb = map
            .chunk_terrain_box(chunk_x, chunk_y)
            .expect("the chunk's terrain box");
        let lo = Vec3::new(tb.min.x, tb.min.y, z);
        let hi = Vec3::new(tb.max.x, tb.max.y, z);
        let center = (lo + hi) * 0.5;
        LiquidBounds {
            lo,
            hi,
            center,
            radius: (hi - center).length(),
        }
    }

    /// The queries built for a camera at `gt` through `proj`, over `facets`.
    fn opened_queries(
        gt: &GlobalTransform,
        proj: &Projection,
        facets: Option<&crate::terrain_stream::FacetMap>,
        volumes: Vec<crate::occlusion::VolumeDef>,
        occluders: Vec<crate::occlusion::WorldOccluderDef>,
        portal: &crate::wmo_portal::SortPortalView,
    ) -> crate::occlusion::OcclusionQueries {
        let mut frame = crate::occlusion::OcclusionFrame::new(gt, proj, 1000.0, 0)
            .expect("a perspective frame");
        frame.set_sort_portal(portal);
        let mut queries = crate::occlusion::OcclusionQueries::default();
        queries.set_tables(
            Box::leak(volumes.into_boxed_slice()),
            Box::leak(occluders.into_boxed_slice()),
        );
        queries.build(&frame, facets, None, true);
        queries
    }

    /// The built queries and camera for `eye` and `look` in WoW axes, the query tables, the
    /// portal view state and (when given) the facet map the gather walk reads.
    #[allow(clippy::type_complexity)] // one test rig's whole input set
    fn queries_at(
        eye: [f32; 3],
        look: [f32; 3],
        volumes: Vec<crate::occlusion::VolumeDef>,
        occluders: Vec<crate::occlusion::WorldOccluderDef>,
        portal: &crate::wmo_portal::SortPortalView,
        facets: Option<&crate::terrain_stream::FacetMap>,
    ) -> (
        crate::occlusion::OcclusionQueries,
        GlobalTransform,
        Projection,
    ) {
        use bevy::camera::PerspectiveProjection;
        let t =
            Transform::from_translation(wow_to_bevy(eye)).looking_to(wow_to_bevy(look), Vec3::Y);
        let gt = GlobalTransform::from(t);
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let queries = opened_queries(&gt, &proj, facets, volumes, occluders, portal);
        (queries, gt, proj)
    }

    /// The sort-table cull (`0x7935a0`) on one surface through the real system.
    fn cull_built(
        queries: crate::occlusion::OcclusionQueries,
        gt: GlobalTransform,
        proj: Projection,
        bounds: LiquidBounds,
        owner: (u32, u32),
        portal: crate::wmo_portal::SortPortalView,
    ) -> Visibility {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(crate::view::ViewDistance {
            farclip: 1000.0,
            setting: 1000.0,
            horizon_scale: 3.0,
        });
        app.insert_resource(portal);
        app.insert_resource(queries);
        let surface = app
            .world_mut()
            .spawn((
                LiquidSurface,
                bounds,
                LiquidOwnerChunk {
                    chunk_x: owner.0,
                    chunk_y: owner.1,
                },
                Visibility::Inherited,
            ))
            .id();
        app.world_mut().spawn((crate::view::WorldCamera, gt, proj));
        app.world_mut()
            .run_system_once(cull_liquid_surfaces)
            .expect("the liquid cull runs");
        *app.world()
            .entity(surface)
            .get::<Visibility>()
            .expect("visibility")
    }

    /// The sort-table cull's ADT liquid layers (`0x7935a0`) on one surface through the real
    /// system: `eye` and `look` in WoW axes, the owner chunk, the facet map, the query tables and
    /// the portal view state.
    #[allow(clippy::too_many_arguments)] // one test rig's whole input set
    fn cull_one(
        eye: [f32; 3],
        look: [f32; 3],
        bounds: LiquidBounds,
        owner: (u32, u32),
        facets: Option<&crate::terrain_stream::FacetMap>,
        volumes: Vec<crate::occlusion::VolumeDef>,
        occluders: Vec<crate::occlusion::WorldOccluderDef>,
        portal: crate::wmo_portal::SortPortalView,
    ) -> Visibility {
        let (queries, gt, proj) = queries_at(eye, look, volumes, occluders, &portal, facets);
        cull_built(queries, gt, proj, bounds, owner, portal)
    }

    fn liquid_box(x: f32, z: f32) -> LiquidBounds {
        let lo = Vec3::new(x, -10.0, z);
        let hi = Vec3::new(x + 10.0, 10.0, z + 10.0);
        let center = (lo + hi) * 0.5;
        LiquidBounds {
            lo,
            hi,
            center,
            radius: (hi - center).length(),
        }
    }

    fn big_box_wall(x: f32) -> crate::occlusion::VolumeDef {
        let verts: &'static [[f32; 3]] = Box::leak(
            [
                [x, -200.0, -300.0],
                [x, 432.0, -300.0],
                [x, 432.0, 300.0],
                [x, -200.0, 300.0],
            ]
            .to_vec()
            .into_boxed_slice(),
        );
        crate::occlusion::VolumeDef {
            map_id: 0,
            flags: 0,
            verts,
        }
    }

    fn side_wall(x: f32, top_z: f32) -> crate::occlusion::WorldOccluderDef {
        let verts: &'static [[f32; 3]] =
            Box::leak(vec![[x, -100.0, top_z], [x, 100.0, top_z]].into_boxed_slice());
        crate::occlusion::WorldOccluderDef {
            map_id: 0,
            depth: 0.0,
            verts,
        }
    }

    /// The sort-table cull of an ADT liquid layer (`0x7935a0`): its box against the frustum
    /// (`0x7936f8`), the buffer box query (`0x793707`) and the volumes query on its sphere
    /// (`0x79371b`); a sealed sort table (`0x79aa67`) draws none, an empty volume list occludes
    /// nothing.
    #[test]
    fn the_liquid_cull_tests_the_frustum_the_buffer_box_and_the_volumes() {
        let map = flat_map(-50.0);
        let owner = (511, 509);
        let eye = [-1.0, 0.0, 0.0];
        let look = [1.0, 0.0, 0.0];
        let default_portal = crate::wmo_portal::SortPortalView::default();
        let open = cull_one(
            eye,
            look,
            liquid_box(70.0, 0.0),
            owner,
            Some(&map),
            Vec::new(),
            Vec::new(),
            default_portal,
        );
        assert_eq!(
            open,
            Visibility::Inherited,
            "empty volumes and buffer: drawn"
        );

        let behind = cull_one(
            eye,
            look,
            liquid_box(-80.0, 0.0),
            owner,
            Some(&map),
            Vec::new(),
            Vec::new(),
            default_portal,
        );
        assert_eq!(
            behind,
            Visibility::Hidden,
            "behind the camera: frustum rejects"
        );

        let buffered = cull_one(
            eye,
            look,
            liquid_box(70.0, 0.0),
            owner,
            Some(&map),
            Vec::new(),
            vec![side_wall(60.0, 50.0)],
            default_portal,
        );
        assert_eq!(
            buffered,
            Visibility::Hidden,
            "a low layer behind a ridge: buffer rejects"
        );

        let high = cull_one(
            eye,
            look,
            liquid_box(70.0, 60.0),
            owner,
            Some(&map),
            Vec::new(),
            vec![side_wall(60.0, 50.0)],
            default_portal,
        );
        assert_eq!(
            high,
            Visibility::Inherited,
            "a layer above the ridge clears it"
        );

        let occluded = cull_one(
            eye,
            look,
            liquid_box(70.0, 0.0),
            owner,
            Some(&map),
            vec![big_box_wall(60.0)],
            Vec::new(),
            default_portal,
        );
        assert_eq!(
            occluded,
            Visibility::Hidden,
            "a layer behind a volume: volumes reject"
        );

        let sealed = crate::wmo_portal::SortPortalView {
            inside: true,
            view_depth: -1.0,
            rect: [0.0; 4],
        };
        let none = cull_one(
            eye,
            look,
            liquid_box(70.0, 0.0),
            owner,
            Some(&map),
            Vec::new(),
            Vec::new(),
            sealed,
        );
        assert_eq!(
            none,
            Visibility::Hidden,
            "a cleared sort table draws no liquid"
        );

        let doorway = crate::wmo_portal::SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.25, 0.25, 0.75, 0.75],
        };
        let outside = cull_one(
            eye,
            look,
            liquid_box(70.0, 60.0),
            owner,
            Some(&map),
            Vec::new(),
            Vec::new(),
            doorway,
        );
        assert_eq!(
            outside,
            Visibility::Hidden,
            "outside the portal view rect: the narrowed frustum rejects"
        );
    }

    /// `0x7c5b20` runs on every chunk passing the frustum rect (`0x7d6ce1`), independent of
    /// `0x7c3e70`'s terrain-box frustum (`0x7c3e7e`): a loaded chunk whose terrain box is far
    /// below the frustum but whose liquid layer is in view has its layer bucketed and drawn.
    #[test]
    fn a_liquid_layer_of_a_chunk_whose_terrain_box_is_outside_the_frustum_is_drawn() {
        let chunk = chunk_with_liquids(-500.0, &[20.0]);
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoModels);
        let portal = crate::wmo_portal::SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 20.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            None,
            "the terrain box fails 0x7c3e7e and the chunk is not gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "0x7c5b20 buckets the layer on its own liquid bounds and layer-box tests"
        );
        let vis = cull_built(queries, gt, proj, bounds, (511, 509), portal);
        assert_eq!(
            vis,
            Visibility::Inherited,
            "the layer is in view: the liquid is drawn despite its chunk's terrain box being outside"
        );
    }

    /// `0x7c5b20`'s layer box test and near-corner bucket (`0x7c5bdf`, `0x7c5b4d`, `0x7c5bec`-
    /// `0x7c5c23`) from a camera pitched down onto the water: the chunk's terrain box far below
    /// the view is not gathered, the layer box is in the pitched frustum and is drawn at the
    /// bucket the horizontal facing plane gives.
    #[test]
    fn a_liquid_layer_is_drawn_when_the_camera_pitches_down_onto_it() {
        let chunk = chunk_with_liquids(-500.0, &[5.0]);
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoModels);
        let portal = crate::wmo_portal::SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 5.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 30.0],
            [67.0, 0.0, 5.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            None,
            "the terrain box is far below the pitched frustum and is not gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "the layer box is inside the pitched view; the horizontal facing plane gives bucket 2"
        );
        let vis = cull_built(queries, gt, proj, bounds, (511, 509), portal);
        assert_eq!(
            vis,
            Visibility::Inherited,
            "pitched down onto the water: the layer is drawn"
        );
    }

    /// `0x7c5b20`'s liquid-bounds and layer-box tests (`0x7c5b3d`, `0x7c5bdf`) hide a chunk's
    /// liquid though `0x7c3e70` gathered its terrain box: the surface's own box is inside the sort
    /// frustum, so only the walk's liquid gate can drop it.
    #[test]
    fn a_chunk_whose_liquid_box_is_outside_the_frustum_is_hidden() {
        let chunk = chunk_with_liquids(0.0, &[-500.0]);
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoModels);
        let portal = crate::wmo_portal::SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 20.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the terrain box is in view and was gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            None,
            "the layer box at z -500 fails 0x7c5b3d/0x7c5bdf: it is in no bucket"
        );
        let vis = cull_built(queries, gt, proj, bounds, (511, 509), portal);
        assert_eq!(
            vis,
            Visibility::Hidden,
            "an unbucketed layer is drawn by no sort-table bucket"
        );
    }

    /// At a fixed camera the layer's bucket is the one `0x7c5b20` computes with the gather's own
    /// arithmetic (`0x792df0`, the near-corner vertex `0xcd8f38` at `0x7c5b4d`): the chunk's
    /// terrain box and layer both at x 66.7..100 from an eye at x = -1 facing +x give bucket 2,
    /// and the layer reads bucket 2's heights: an occluder segment 31 yd off fills bucket 0, so
    /// bucket 0's snapshot does not hold it and bucket 2's does, hiding the layer.
    #[test]
    fn a_liquid_layer_reads_the_bucket_it_is_linked_into_at_a_fixed_camera() {
        let map = flat_map(-50.0);
        let bounds = layer_bounds(&map, 511, 509, 5.0);
        let portal = crate::wmo_portal::SortPortalView::default();
        let verts: &'static [[f32; 3]] =
            Box::leak(vec![[30.0, -20.0, 20.0], [30.0, 20.0, 20.0]].into_boxed_slice());
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            vec![crate::occlusion::WorldOccluderDef {
                map_id: 0,
                depth: 0.0,
                verts,
            }],
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the gather buckets the chunk's near corner into bucket 2"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            Some(2),
            "0x7c5b20 buckets the layer with the same near-corner arithmetic"
        );
        assert!(
            !queries.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, 0),
            "bucket 0 is culled before its own fill"
        );
        assert!(
            queries.buffer_box_occludes_in_bucket(bounds.lo, bounds.hi, 0, 2),
            "bucket 2's snapshot holds the wall filled at bucket 0"
        );
        let vis = cull_built(queries, gt, proj, bounds, (511, 509), portal);
        assert_eq!(
            vis,
            Visibility::Hidden,
            "the layer reads bucket 2's heights and the wall hides it"
        );
    }

    /// `0x7c5b20`'s liquid-bounds test (`0x7c5b3d`, built by `0x7c5530` from the layers' stored
    /// `+0x28`/`+0x2c`) reads the stored height range, never the vertex heights: a layer whose
    /// vertices sit at 0 but whose stored range is -500 is in no bucket, though its terrain box
    /// was gathered, so its surface is hidden.
    #[test]
    fn a_liquid_layer_is_bucketed_by_its_stored_height_range() {
        let mut chunk = chunk_mesh(15, 13);
        chunk.liquid_grids = vec![benilla_formats::ChunkLiquidGrid {
            kind: 1,
            min_height: -500.0,
            max_height: -500.0,
            cells: Some([0; 64]),
            x_offset: 0,
            y_offset: 0,
            width: 8,
            height: 8,
            exists: Vec::new(),
            heights: vec![0.0; 81],
        }];
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoModels);
        let portal = crate::wmo_portal::SortPortalView::default();
        let bounds = layer_bounds(&map, 511, 509, 0.0);
        let (queries, gt, proj) = queries_at(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            Vec::new(),
            Vec::new(),
            &portal,
            Some(&map),
        );
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the terrain box is in view and was gathered"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            None,
            "0x7c5b3d/0x7c5bdf test the stored range at -500, not the vertex heights at 0"
        );
        let vis = cull_built(queries, gt, proj, bounds, (511, 509), portal);
        assert_eq!(
            vis,
            Visibility::Hidden,
            "an unbucketed layer is drawn by no sort-table bucket"
        );
    }

    /// `0x7cde80` and `0x7ce520` take the box and sphere z from the layer's stored `+0x28`/`+0x2c`
    /// range, not the mesh vertices: a layer at vertex height 5 whose stored range is -4..30
    /// spawns with that box and the sphere about it.
    #[test]
    fn an_adt_layers_cull_box_and_sphere_use_its_stored_height_range() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        // `spawn_liquids` builds each sheet's collider on the async compute pool.
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Mesh>()
        .init_asset::<LiquidMaterial>();
        let mut sheet = one_sheet([100.0, 100.0, 5.0]);
        sheet.height_range = Some([-4.0, 30.0]);
        let sheets = [sheet];
        let assets = adt_assets();
        let square = [0.0, 0.0, 33.333, 33.333];
        let mut spawned = Vec::new();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>| {
                    let mut ents = Vec::new();
                    spawn_liquids(
                        &mut commands,
                        sheets.iter().map(|lq| (lq, square, (2, 3))),
                        Some(&assets),
                        &mut meshes,
                        &mut ents,
                    );
                    ents
                },
            )
            .map(|ents| spawned = ents)
            .expect("the spawn system ran");
        let bounds = *app
            .world()
            .entity(spawned[0])
            .get::<LiquidBounds>()
            .expect("the layer's cull bounds");
        let lo = Vec3::new(0.0, 0.0, -4.0);
        let hi = Vec3::new(33.333, 33.333, 30.0);
        let center = (lo + hi) * 0.5;
        assert_eq!((bounds.lo, bounds.hi), (lo, hi));
        assert_eq!(bounds.center, center);
        assert!((bounds.radius - (hi - center).length()).abs() < 1e-5);
    }

    /// A chunk's layers are filed in its list order, so the first one over a body answers though
    /// it is the higher (`0x7a0820`).
    #[test]
    fn an_adt_chunks_first_layer_answers_over_a_later_lower_one() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Mesh>()
        .init_asset::<LiquidMaterial>();
        let sheets = [one_sheet([0.0, 0.0, 40.0]), one_sheet([0.0, 0.0, 4.0])];
        let assets = adt_assets();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>| {
                    spawn_liquids(
                        &mut commands,
                        sheets.iter().map(|lq| (lq, [0.0; 4], (2, 3))),
                        Some(&assets),
                        &mut meshes,
                        &mut Vec::new(),
                    );
                },
            )
            .expect("the spawn system ran");
        let world = app.world_mut();
        let mut spawned = world.query::<&crate::liquid::WaterChunkInfo>();
        let claim = crate::liquid::LiquidClaim::Outdoors;
        let hit = crate::liquid::liquid_at(spawned.iter(world), [4.0, 4.0, 0.0], claim);
        assert_eq!(hit.map(|h| h.surface_z), Some(40.0));
    }

    /// The smallest MCLQ sheet `spawn_liquids` builds: 2×2 vertices at `at`.
    fn one_sheet(at: [f32; 3]) -> LiquidMesh {
        let [x, y, z] = at;
        LiquidMesh {
            grid: [2, 2],
            wet: vec![true],
            shared: vec![false],
            positions: vec![
                [x, y, z],
                [x + 8.0, y, z],
                [x, y + 8.0, z],
                [x + 8.0, y + 8.0, z],
            ],
            uvs: vec![[0.0, 0.0]; 4],
            depths: vec![1.0; 4],
            indices: vec![0, 1, 2, 1, 3, 2],
            liquid_type: 1,
            material_id: None,
            height_range: Some([z, z]),
            kind: LiquidKind::Still,
        }
    }

    /// Only the ADT still-water material, without which `spawn_liquids` spawns nothing.
    fn adt_assets() -> LiquidAssets {
        LiquidAssets {
            materials: HashMap::from([(
                LiquidKey {
                    sheet: 0,
                    path: LiquidPath::Adt,
                    slide: [0; 2],
                },
                LiquidEntry {
                    material: Handle::default(),
                },
            )]),
            type_sheets: HashMap::new(),
            kind_sheets: HashMap::from([(LiquidKind::Still, 0)]),
            types: LiquidTypes::default(),
        }
    }

    /// The reference's exterior test (`0x793d20`): an exterior group's pool is exterior, and so is
    /// an interior group's pool whose type carries `LiquidType.Flags & 0x200`. An exterior pool on a
    /// depth swatch draws the swatch.
    #[test]
    fn a_wmo_pool_is_interior_only_in_an_interior_group_without_the_exterior_flag() {
        let pool = |exterior, swatch| TypeSettings {
            exterior,
            swatch,
            ..TypeSettings::default()
        };
        assert_eq!(
            LiquidPath::wmo(true, pool(false, false)),
            LiquidPath::WmoInterior
        );
        assert_eq!(
            LiquidPath::wmo(true, pool(true, false)),
            LiquidPath::WmoExterior
        );
        assert_eq!(
            LiquidPath::wmo(false, pool(false, false)),
            LiquidPath::WmoExterior
        );
        assert_eq!(
            LiquidPath::wmo(false, pool(true, false)),
            LiquidPath::WmoExterior
        );
        assert_eq!(LiquidPath::wmo(true, pool(true, true)), LiquidPath::Adt);
        assert_eq!(LiquidPath::wmo(false, pool(false, true)), LiquidPath::Adt);
    }

    /// An interior water pool draws as 17 (`0x793d20`); ocean, magma and slime, any exterior pool,
    /// and an id past the base twenty keep their own type.
    #[test]
    fn an_interior_water_pool_draws_as_wmo_water_interior() {
        for id in [1, 5, 9, 13, 17] {
            assert_eq!(drawn_type(LiquidPath::WmoInterior, id), 17, "type {id}");
            assert_eq!(drawn_type(LiquidPath::WmoExterior, id), id, "type {id}");
        }
        for id in [0, 2, 3, 4, 14, 19, 20, 21, 41, 181] {
            assert_eq!(drawn_type(LiquidPath::WmoInterior, id), id, "type {id}");
        }
    }

    /// The sheet matrix is `RotZ(θ)·s` in row-vector order: a quarter turn at scale ½ sends
    /// `(1, 0)` to `(0, ½)` and `(0, 1)` to `(−½, 0)`.
    #[test]
    fn the_sheet_matrix_rotates_and_scales_uvs_row_vector_first() {
        let row = LiquidTypeRow {
            flags: 0,
            class: 1,
            sound_id: 0,
            light_id: 0,
            vertex_format: None,
            depth_ramp: None,
            sheet: None,
            depth_texture: None,
            sheet_scale: 0.5,
            sheet_rotation: std::f32::consts::FRAC_PI_2,
            depth_v_scale: 1.0,
            slide_rates: [0.0; 2],
        };
        let pool = TypeSettings::from_row(&row);
        let close =
            |[a, b]: [f32; 2], [c, d]: [f32; 2]| (a - c).abs() < 1e-6 && (b - d).abs() < 1e-6;
        assert!(close(pool.sheet_uv([1.0, 0.0]), [0.0, 0.5]));
        assert!(close(pool.sheet_uv([0.0, 1.0]), [-0.5, 0.0]));
        assert_eq!(TypeSettings::default().sheet_uv([3.0, 4.0]), [3.0, 4.0]);
    }

    /// A type draws its own row's sheet (Outland's green magma, 15), but only for the kind it was
    /// built for; a type with no sheet of its own, or a kind it was not built for, takes the kind's.
    #[test]
    fn a_liquid_type_draws_its_own_sheet() {
        const BASE_LAVA: usize = 0;
        const GREEN_LAVA: usize = 1;
        const BASE_WATER: usize = 2;
        let assets = LiquidAssets {
            materials: HashMap::new(),
            type_sheets: HashMap::from([(
                15,
                TypeSheet {
                    kind: LiquidKind::Magma,
                    sheet: GREEN_LAVA,
                    slide: [40_000, 0],
                },
            )]),
            kind_sheets: HashMap::from([
                (LiquidKind::Magma, BASE_LAVA),
                (LiquidKind::Still, BASE_WATER),
            ]),
            types: LiquidTypes::default(),
        };
        let still = |sheet| Some((sheet, [0; 2]));
        assert_eq!(
            assets.sheet(15, LiquidKind::Magma),
            Some((GREEN_LAVA, [40_000, 0]))
        );
        assert_eq!(assets.sheet(3, LiquidKind::Magma), still(BASE_LAVA));
        assert_eq!(assets.sheet(15, LiquidKind::Still), still(BASE_WATER));
        assert_eq!(
            assets.sheet(15, LiquidKind::Slime),
            None,
            "no slime sheet loaded"
        );
    }

    /// An ADT surface is exterior scene and none of the kinds another cull owns, so the liquid cull
    /// is its one `Visibility` writer.
    #[test]
    fn an_adt_liquid_surface_is_tagged_exterior_scene() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        // `spawn_liquids` builds each sheet's collider on the async compute pool.
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Mesh>()
        .init_asset::<LiquidMaterial>();
        let sheets = [one_sheet([100.0, 100.0, 5.0])];
        let assets = adt_assets();
        let mut spawned = Vec::new();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>| {
                    let mut ents = Vec::new();
                    spawn_liquids(
                        &mut commands,
                        sheets
                            .iter()
                            .map(|lq| (lq, [0.0, 0.0, 33.333, 33.333], (2, 3))),
                        Some(&assets),
                        &mut meshes,
                        &mut ents,
                    );
                    ents
                },
            )
            .map(|ents| spawned = ents)
            .expect("the spawn system ran");
        assert_eq!(spawned.len(), 1, "one sheet in, one surface out");
        let e = app.world().entity(spawned[0]);
        assert!(
            e.contains::<crate::exterior_cull::ExteriorScene>(),
            "an open-world liquid surface is exterior scene"
        );
        assert!(
            e.contains::<LiquidSurface>(),
            "and a liquid surface, whose cull hides it"
        );
        // The kinds another cull owns.
        assert!(!e.contains::<crate::model_render::ModelPart>());
        assert!(!e.contains::<crate::wmo_portal::WmoGroupVis>());
        assert!(!e.contains::<crate::world_unit::WorldUnit>());
        assert!(!e.contains::<crate::wdl::WdlTile>());
    }
}

/// The slide, colour and fog-block rules against the real client files.
#[cfg(test)]
mod real_data {
    use super::{body_color, slide, LiquidKind, LiquidPath, TypeSettings};
    use benilla_formats::{parse_wmo_root, wmo_group_liquid_mesh, WmoLiquidRule};

    /// Daggercap Bay's cave pool is the one interior-group pool of type 14 (WMO Ocean) in the
    /// install, so it draws exterior on the ocean swatch; Drak'Tharon's interior water (13) stays interior.
    #[test]
    fn the_daggercap_cave_pool_draws_exterior_on_the_ocean_swatch() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let types = benilla_formats::load_liquid_types(&chain).expect("LiquidType loads");
        let mut pool_path = |root_path: &str, gi: usize| -> (u32, LiquidPath) {
            let bytes = chain.read_file(root_path).expect("root readable");
            let root = parse_wmo_root(&bytes).expect("parse root");
            let stem = root_path.strip_suffix(".wmo").expect("a .wmo path");
            let gb = chain
                .read_file(&format!("{stem}_{gi:03}.wmo"))
                .expect("group readable");
            let lq = wmo_group_liquid_mesh(&gb, WmoLiquidRule::for_root(&root)).expect("a pool");
            let interior = root.group_infos().get(gi).expect("group info").interior;
            (
                lq.liquid_type,
                LiquidPath::wmo(
                    interior,
                    types
                        .get(lq.liquid_type)
                        .map_or_else(TypeSettings::default, TypeSettings::from_row),
                ),
            )
        };
        assert_eq!(
            pool_path("world\\wmo\\northrend\\howlingfjord\\daggercapcave.wmo", 0),
            (14, LiquidPath::Adt),
            "the cave's ocean is exterior water on the ocean swatch; the interior arm adds its \
             white MOMT colour and saturates it",
        );
        assert_eq!(
            pool_path("world\\wmo\\dungeon\\draktharon\\draktharon.wmo", 2),
            (13, LiquidPath::WmoInterior),
            "interior WMO water keeps the interior arm",
        );
    }

    /// Every lava and slime pool of four shipped buildings: its type, how it slides, its colour and
    /// the size of its pattern. All of them slide along once in 10 s and take a grey from their
    /// material but for Undercity's one exterior pool (7), which is white.
    #[test]
    fn a_buildings_lava_and_slime_slide_and_take_their_materials_colour() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let types = benilla_formats::load_liquid_types(&chain).expect("LiquidType loads");
        for (stem, kind, liquid_type, pools, white) in [
            (
                "world\\wmo\\khazmodan\\cities\\ironforge\\ironforge",
                LiquidKind::Magma,
                19,
                11,
                None,
            ),
            (
                "world\\wmo\\dungeon\\az_blackrock\\blackrock",
                LiquidKind::Magma,
                19,
                2,
                None,
            ),
            (
                "world\\wmo\\lorderon\\undercity\\undercity",
                LiquidKind::Slime,
                20,
                38,
                Some(7),
            ),
            (
                "world\\wmo\\dungeon\\ld_stratholme\\stratholme_raid",
                LiquidKind::Slime,
                20,
                51,
                None,
            ),
        ] {
            let bytes = chain.read_file(&format!("{stem}.wmo")).expect("the root");
            let root = parse_wmo_root(&bytes).expect("parse root");
            let (rule, table) = (WmoLiquidRule::for_root(&root), root.material_diff_colors());
            let mut found = 0;
            for (gi, group) in root.group_infos().iter().enumerate() {
                let Ok(gb) = chain.read_file(&format!("{stem}_{gi:03}.wmo")) else {
                    continue;
                };
                let Some(lq) = wmo_group_liquid_mesh(&gb, rule) else {
                    continue;
                };
                if !lq.kind.is_fullbright() {
                    continue; // Ironforge's water
                }
                found += 1;
                assert_eq!(
                    (lq.kind, lq.liquid_type),
                    (kind, liquid_type),
                    "{stem} {gi}"
                );
                let row = types.get(lq.liquid_type).expect("a LiquidType row");
                assert_eq!(slide(row), [0, 10_000], "{stem} {gi}");
                let path = LiquidPath::wmo(group.interior, TypeSettings::from_row(row));
                let color = body_color(path, &lq, &table);
                if white == Some(gi) {
                    assert_eq!(color, None, "{stem} {gi}");
                } else {
                    let [r, g, b] = color.expect("a material colour").map(|c| c * 255.0);
                    assert!((126.5..150.5).contains(&r), "{stem} {gi}: {r}");
                    assert_eq!([r, r], [g, b], "{stem} {gi}: grey");
                }
                // The repeats one cell of the Great Forge and of Undercity's largest pool span.
                let cell = match (liquid_type, gi) {
                    (19, 65) if pools == 11 => [0.265_625, 0.296_875],
                    (20, 0) if pools == 38 => [0.441_406_25; 2],
                    _ => continue,
                };
                // The first drawn cell's corners: `[tl, bl, br, tl, br, tr]`.
                let uv = |n: usize| lq.uvs[lq.indices[n] as usize];
                let size = |n: usize| {
                    let (a, b) = (uv(0), uv(n));
                    (a[0] - b[0]).hypot(a[1] - b[1])
                };
                assert_eq!([size(1), size(5)], cell, "{stem} {gi}");
            }
            assert_eq!(found, pools, "{stem}");
        }
    }

    /// A WMO pool's fog block follows its group's `MOGI & 0x48 == 0` class: Undercity's 38 liquid
    /// groups are interior but for group 7, and Stormwind's 22 are all exterior.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn a_wmo_pools_fog_block_follows_its_groups_interior_class() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        // Which groups of a WMO carry liquid, and whether each is an interior group.
        let liquid_groups = |chain: &mut benilla_formats::Chain, root_path: &str| {
            let bytes = chain.read_file(root_path).expect("root readable");
            let root = parse_wmo_root(&bytes).expect("parse root");
            let rule = WmoLiquidRule::for_root(&root);
            let stem = root_path
                .strip_suffix(".wmo")
                .unwrap_or(root_path)
                .to_string();
            (0..root.group_count() as usize)
                .filter_map(|gi| {
                    let gb = chain.read_file(&format!("{stem}_{gi:03}.wmo")).ok()?;
                    wmo_group_liquid_mesh(&gb, rule)?;
                    Some((gi, root.group_infos().get(gi).is_some_and(|g| g.interior)))
                })
                .collect::<Vec<_>>()
        };

        let uc = liquid_groups(&mut chain, "world\\wmo\\lorderon\\undercity\\undercity.wmo");
        let exterior: Vec<usize> = uc.iter().filter(|(_, i)| !i).map(|(g, _)| *g).collect();
        assert_eq!(uc.len(), 38, "Undercity's liquid group count moved: {uc:?}");
        assert_eq!(
            exterior,
            vec![7],
            "exactly one Undercity liquid group is exterior (the flag is per group, not per building)",
        );

        let sw = liquid_groups(
            &mut chain,
            "world\\wmo\\azeroth\\buildings\\stormwind\\stormwind.wmo",
        );
        assert_eq!(sw.len(), 22, "Stormwind's liquid group count moved: {sw:?}");
        assert!(
            sw.iter().all(|(_, interior)| !interior),
            "Stormwind's canals and fountains are open to the sky — none takes the interior fog: {sw:?}",
        );
    }
}
