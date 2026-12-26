//! Ground clutter (`GroundEffect*.dbc`): the terrain streamer registers each chunk that can carry
//! tufts at tile load, and a chunk is scattered and meshed only inside the detail-doodad horizon,
//! `groundEffectDist` (the world's detail-doodad distance, read by the chunk render prep at
//! `0x7d3fe0`), the reference's per-chunk detail-doodad build and unlink.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::image::Image;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::view::WorldCamera;
use benilla_assets::coords::wow_to_bevy;
use benilla_assets::materials::WowModelMaterial;
use benilla_assets::LockRecover;
use benilla_assets::{AdtTile, AssetSet, WorldAssets};
use benilla_formats::{
    load_detail_model, load_ground_effect_catalog, scatter_ground_doodads, ChunkMesh,
    DetailModelSize, GroundDoodadPlacement, GroundEffectCatalog, ModelBlend, RenderSubmesh,
    SHADOW_MAP_SIZE,
};

/// Loads the ground-effect catalog at startup and runs the per-chunk build and teardown.
pub(crate) struct ClutterPlugin;

impl Plugin for ClutterPlugin {
    fn build(&self, app: &mut App) {
        // Inserted at build, not in `setup_clutter`: `benilla-app`'s Startup CVar loader applies a
        // saved `groundEffectDensity` onto it.
        app.init_resource::<ClutterConfig>()
            .add_systems(Startup, setup_clutter.after(AssetSet::Open))
            .add_systems(
                Update,
                (
                    remesh_on_cutout_change,
                    stream_chunk_clutter,
                    evict_clutter_geometry,
                    scope_clutter_geometry,
                )
                    .chain()
                    // The world at the camera (`0x7831a0` at `0x4faadf`).
                    .in_set(crate::schedule::WorldWork::Update),
            );
    }
}

/// Drop the built meshes when the cutout value moves (a density write must not re-mesh): the ref is
/// baked into the material. The reference's `detailDoodadAlpha` is a console command, not a CVar,
/// so it never persists.
fn remesh_on_cutout_change(
    mut commands: Commands,
    cfg: Res<ClutterConfig>,
    mut chunks: Query<&mut ClutterChunk>,
    mut last: Local<Option<f32>>,
) {
    let Some(prev) = last.replace(cfg.alpha_ref) else {
        return;
    };
    if prev == cfg.alpha_ref {
        return;
    }
    let mut n = 0;
    for mut cc in &mut chunks {
        for e in cc.built.drain(..) {
            commands.entity(e).try_despawn();
            n += 1;
        }
    }
    info!(
        "clutter: detailDoodadAlpha {} — dropped {n} built mesh(es) to re-cut",
        (cfg.alpha_ref * 255.0).round() as u32
    );
}

/// Drop the decoded clutter geometry on a map change; the new map decodes its own models.
fn evict_clutter_geometry(
    mut changes: MessageReader<crate::world_map::MapChange>,
    geometry: Option<ResMut<ClutterGeometry>>,
) {
    if changes.is_empty() {
        return;
    }
    changes.clear();
    if let Some(mut g) = geometry {
        g.0.clear();
    }
}

/// Expire the decoded clutter geometry by distance within a map.
fn scope_clutter_geometry(
    mut scope: crate::art_scope::ArtScope,
    geometry: Option<ResMut<ClutterGeometry>>,
) {
    if let Some(mut g) = geometry {
        scope.apply(&mut g.0, crate::art_scope::ArtSlot::ClutterGeo);
    }
}

/// Startup: load the ground-effect catalog and insert the geometry cache.
fn setup_clutter(mut commands: Commands, world_assets: Option<ResMut<WorldAssets>>) {
    let Some(world_assets) = world_assets else {
        return;
    };
    commands.insert_resource(ClutterGeometry::default());
    let mut chain = world_assets.chain.lock_recover();
    match load_ground_effect_catalog(&mut chain) {
        Ok(catalog) => {
            info!("ground-effect catalog: {} effects", catalog.len());
            commands.insert_resource(GroundClutter { catalog });
        }
        Err(e) => warn!("ground-effect catalog unavailable, no ground clutter: {e:#}"),
    }
}

/// The `effectId → (models, density)` catalog; absent, and no clutter, when the DBCs fail to load.
#[derive(Resource)]
pub(crate) struct GroundClutter {
    pub(crate) catalog: GroundEffectCatalog,
}

/// The detail-doodad alpha-test ref, `detailDoodadAlpha` = 128/255, lower than the model key.
pub(crate) const DETAIL_DOODAD_ALPHA_REF: f32 = 128.0 / 255.0;

/// `groundEffectDist`'s registered 70 yd (the detail-doodad distance's static `70.0`); clutter
/// fades out over its last quarter.
pub(crate) const DETAIL_DOODAD_FADE_FAR: f32 = 70.0;

/// `groundEffectDist`'s range, the change callback's (`0x78db10`): a write outside is refused.
pub const GROUND_EFFECT_DIST_RANGE: std::ops::RangeInclusive<f32> = 0.0..=140.0;

/// `groundEffectDensity`'s range, the change callback's (`0x78dab0`): a write outside is refused.
pub const GROUND_EFFECT_DENSITY_RANGE: std::ops::RangeInclusive<f32> = 16.0..=256.0;

/// Ground-clutter tunables. `density` scales the scatter's 16 cells per chunk, so
/// `groundEffectDensity` is `density × 16`, and a change re-scatters loaded tiles, as the
/// reference's setter dirties its pools (`0x780710`). `fade_far` is `groundEffectDist`. Seeded
/// from `$WOW_CLUTTER_DENSITY` (a multiple of 16 cells), `$WOW_CLUTTER_ALPHA` and
/// `$WOW_CLUTTER_FADE`; density 0 is no clutter.
#[derive(Resource, Clone, Copy)]
pub struct ClutterConfig {
    pub density: f32,
    pub alpha_ref: f32,
    pub fade_far: f32,
}

impl ClutterConfig {
    /// The ground cover as `groundEffectDensity`, cells visited per chunk.
    pub fn cells(&self) -> f32 {
        self.density * benilla_formats::FRILL_DENSITY as f32
    }

    /// Set the ground cover from a `groundEffectDensity` the caller has range-checked.
    pub fn set_cells(&mut self, cells: f32) {
        self.density = cells / benilla_formats::FRILL_DENSITY as f32;
    }
}

impl Default for ClutterConfig {
    fn default() -> Self {
        let env = |k: &str| std::env::var(k).ok().and_then(|s| s.parse::<f32>().ok());
        Self {
            // 24 cells, the first-run pass's value on a modern GPU's hardware row (the
            // `groundEffectDensity` row in `benilla-app`'s CVar table).
            density: env("WOW_CLUTTER_DENSITY").unwrap_or(1.5).max(0.0),
            alpha_ref: env("WOW_CLUTTER_ALPHA")
                .unwrap_or(DETAIL_DOODAD_ALPHA_REF)
                .clamp(0.0, 1.0),
            fade_far: env("WOW_CLUTTER_FADE")
                .unwrap_or(DETAIL_DOODAD_FADE_FAR)
                .max(1.0),
        }
    }
}

/// Decoded clutter models by path: each detail M2 is decoded once, then merged per chunk.
#[derive(Resource, Default)]
pub(crate) struct ClutterGeometry(pub(crate) benilla_assets::SpatialCache<String, ClutterModel>);

/// A decoded detail model: its submeshes, and its size, which decides how many tufts a chunk has
/// room for. A model that does not load has neither, and draws no tufts.
#[derive(Default)]
pub(crate) struct ClutterModel {
    subs: Vec<RenderSubmesh>,
    size: Option<DetailModelSize>,
}

impl ClutterGeometry {
    /// The model at `path`, decoded on its first use. A failure is cached too: such a model warns
    /// once while its area stays resident.
    fn model(&mut self, assets: &WorldAssets, path: &str) -> &ClutterModel {
        self.0.or_insert_with(path.to_string(), || {
            match load_detail_model(&assets.chain.lock_recover(), path) {
                Ok((subs, size)) => ClutterModel {
                    subs,
                    size: Some(size),
                },
                Err(e) => {
                    warn!("ground clutter model {path} not loaded: {e:#}");
                    ClutterModel::default()
                }
            }
        })
    }
}

/// One MCNK chunk's clutter, scattered on its first build and meshed only while inside the
/// detail-doodad horizon.
#[derive(Component)]
pub(crate) struct ClutterChunk {
    /// The chunk's terrain box grown by a tuft's height, in Bevy space. The gate measures to its
    /// nearest point, not its centre, so a chunk on relief is not built late.
    bounds: (Vec3, Vec3),
    /// The chunk the tufts scatter from.
    source: ClutterSource,
    /// Placements by model path, each model merged into one mesh per submesh; `None` until the
    /// first build scatters them.
    models: Option<Vec<(String, Vec<ShadedPlacement>)>>,
    /// The built meshes, children of this entity; empty when not built.
    built: Vec<Entity>,
}

/// Where a [`ClutterChunk`] scatters from: its tile's ADT, its index there, the tile's grid
/// position (the scatter's seed) and the density it was registered at.
struct ClutterSource {
    tile: AssetId<AdtTile>,
    chunk: usize,
    tile_x: u32,
    tile_y: u32,
    density: f32,
}

/// Slack (yd) past the fade reach, so a chunk is built before any of its grass can show.
const CLUTTER_BUILD_MARGIN: f32 = 8.0;

/// Hysteresis (yd) between build and teardown, so a chunk at the boundary does not thrash.
const CLUTTER_TEARDOWN_HYSTERESIS: f32 = 6.0;

/// How far a tuft reaches above the terrain (yd); the chunk's box is grown by it.
const CLUTTER_TUFT_HEIGHT: f32 = 3.0;

/// Most chunks built per frame, so an arrival in a dense area spreads over a few frames.
const CLUTTER_BUILDS_PER_FRAME: usize = 8;

/// The reference's per-tuft detail-doodad diffuse, picked from the chunk's MCSH map at the
/// placement: `0xFFFFFFFF` lit, `0xFFC0C0C0` shadowed. Baked into the vertex colour.
const MCSH_LIT: f32 = 1.0;
const MCSH_SHADOWED: f32 = 192.0 / 255.0; // 0xC0 / 0xFF

/// The MCSH tint at a world position; lit when the chunk has no MCSH or the point falls outside.
/// MCSH is 64×64, row-major, rows running south and columns east from the chunk's NW corner.
fn mcsh_tint_at(chunk: &ChunkMesh, world: [f32; 3]) -> f32 {
    let Some(shadow) = chunk.shadow.as_ref() else {
        return MCSH_LIT;
    };
    let nw_x = chunk.positions[0][0];
    let nw_y = chunk.positions[0][1];
    let south = (nw_x - world[0]) / benilla_formats::TILE_SIZE * 16.0; // 0..1 across the chunk
    let east = (nw_y - world[1]) / benilla_formats::TILE_SIZE * 16.0;
    if !(0.0..=1.0).contains(&south) || !(0.0..=1.0).contains(&east) {
        return MCSH_LIT;
    }
    let n = SHADOW_MAP_SIZE as usize;
    let row = ((south * n as f32) as usize).min(n - 1);
    let col = ((east * n as f32) as usize).min(n - 1);
    if shadow[row * n + col] >= 128 {
        MCSH_SHADOWED
    } else {
        MCSH_LIT
    }
}

/// A placed tuft as its mesh takes it, in Bevy space.
struct ShadedPlacement {
    origin: Vec3,
    /// The model's WoW-space axes in Bevy space, times the tuft's scale.
    axes: Mat3,
    /// The baked MCSH tint.
    tint: f32,
    /// The normal of the terrain triangle under the tuft, on every vertex.
    ground_normal: [f32; 3],
}

impl ShadedPlacement {
    fn new(placement: &GroundDoodadPlacement, tint: f32) -> Self {
        let [x, y, z] = placement.axes().map(wow_to_bevy);
        Self {
            origin: wow_to_bevy(placement.position),
            axes: Mat3::from_cols(x, y, z) * placement.scale,
            tint,
            ground_normal: wow_to_bevy(placement.normal).to_array(),
        }
    }

    /// Where a model vertex, in the model's WoW space, stands.
    fn vertex(&self, p: [f32; 3]) -> [f32; 3] {
        (self.origin + self.axes * Vec3::from_array(p)).to_array()
    }
}

/// Register a tile's [`ClutterChunk`]s, one per chunk that can carry tufts. Scattering waits for
/// the chunk's first build, since only chunks inside the horizon are built, and the scatter is
/// seeded per chunk, so it places the same tufts whenever it runs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scatter_tile_clutter(
    commands: &mut Commands,
    tile: AssetId<AdtTile>,
    chunks: &[ChunkMesh],
    tile_x: u32,
    tile_y: u32,
    catalog: &GroundEffectCatalog,
    density: f32,
    entities: &mut Vec<Entity>,
) {
    if density <= 0.0 {
        return;
    }
    for (index, chunk) in chunks.iter().enumerate() {
        // `scatter_ground_doodads` places nothing on a short chunk or one whose layers resolve no
        // effect, so those need no entity.
        let has_effect = chunk
            .layer_effect_ids
            .iter()
            .take(chunk.layer_textures.len())
            .any(|&eid| catalog.effect(eid).is_some());
        if chunk.positions.len() < 145 || !has_effect {
            continue;
        }
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for p in &chunk.positions {
            let v = wow_to_bevy(*p);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        hi.y += CLUTTER_TUFT_HEIGHT;
        entities.push(
            commands
                .spawn(ClutterChunk {
                    bounds: (lo, hi),
                    source: ClutterSource {
                        tile,
                        chunk: index,
                        tile_x,
                        tile_y,
                        density,
                    },
                    models: None,
                    built: Vec::new(),
                })
                .id(),
        );
    }
}

/// One chunk's tufts by model path, tint and normal baked. It decodes the models the chunk's cells
/// name, whose sizes the scatter needs; the build after it draws the same ones.
fn scatter_chunk(
    chunk: &ChunkMesh,
    catalog: &GroundEffectCatalog,
    source: &ClutterSource,
    geometry: &mut ClutterGeometry,
    assets: &WorldAssets,
) -> Vec<(String, Vec<ShadedPlacement>)> {
    // The scatter asks for every tuft, so the cache, which takes an owned key, is asked once.
    let mut sizes: HashMap<&str, Option<DetailModelSize>> = HashMap::new();
    let placements = scatter_ground_doodads(
        chunk,
        catalog,
        source.tile_x,
        source.tile_y,
        source.density,
        |path| {
            sizes
                .entry(path)
                .or_insert_with(|| geometry.model(assets, path).size.clone())
                .clone()
        },
    );
    let mut by_model: HashMap<&str, Vec<ShadedPlacement>> = HashMap::new();
    for placement in &placements {
        let tint = mcsh_tint_at(chunk, placement.position);
        by_model
            .entry(placement.model)
            .or_default()
            .push(ShadedPlacement::new(placement, tint));
    }
    by_model
        .into_iter()
        .map(|(path, tufts)| (path.to_string(), tufts))
        .collect()
}

/// Build one chunk's clutter: each model's instances merged into one mesh per submesh, every tuft's
/// transform, tint and ground normal baked in, spawned as children of `chunk_entity`.
fn build_chunk_clutter(
    chunk_entity: Entity,
    models: &[(String, Vec<ShadedPlacement>)],
    alpha_ref: f32,
    fade_far: f32,
    geometry: &mut ClutterGeometry,
    assets: &mut WorldAssets,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    materials: &mut Assets<WowModelMaterial>,
    commands: &mut Commands,
) -> Vec<Entity> {
    let mut out = Vec::new();
    for (model_path, placements) in models {
        let subs = &geometry.model(assets, model_path).subs;
        for sub in subs {
            let vcount = sub.positions.len() * placements.len();
            let mut positions = Vec::with_capacity(vcount);
            let mut uvs = Vec::with_capacity(vcount);
            // The ground normal under each tuft, never the blade's own M2 normal.
            let mut normals = Vec::with_capacity(vcount);
            let mut colors = Vec::with_capacity(vcount);
            let mut indices = Vec::with_capacity(sub.indices.len() * placements.len());
            for sp in placements {
                let base = positions.len() as u32;
                // One tint per tuft. The reference makes the grey the lit material (colour material
                // on ambient and diffuse), `clamp(grey × light) × texture`; the shader multiplies
                // it outside the clamp, `texture × grey × clamp(light)`, so under light above 1.0 a
                // shadowed tuft comes out darker than the reference's.
                let tint = [sp.tint, sp.tint, sp.tint, 1.0];
                for (i, p) in sub.positions.iter().enumerate() {
                    positions.push(sp.vertex(*p));
                    uvs.push(sub.uvs[i]);
                    normals.push(sp.ground_normal);
                    colors.push(tint);
                }
                indices.extend(sub.indices.iter().map(|idx| base + idx));
            }
            let mut mesh = Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
            // The MCSH tint, under the `VERTEX_COLORS` def the shader's clutter path reads.
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
            mesh.insert_indices(Indices::U32(indices));
            let mesh = meshes.add(mesh);
            // The detail-doodad pass owns the render state, never the batch: the reference sets one
            // for every tuft (ALPHAREF `detailDoodadAlpha`, cull off, depth write on), and its
            // per-slot draw binds only the texture.
            let material = assets.model_material(
                sub.texture.as_deref(),
                ModelBlend::AlphaTest, // the pass's cutout, not the batch's authored blend
                true,                  // cull off for every tuft, like the reference's pass
                Some(alpha_ref),       // the detail-doodad alpha-test ref, not the general key
                Some(fade_far),        // the detail-doodad distance fade
                false,                 // not WMO: keeps the ground-normal N·L path
                false,                 // not a doodad fade twin: clutter fades on its own path
                (sub.wrap_x, sub.wrap_y), // the M2 texture record's own address mode
                images,
                materials,
            );
            out.push(
                commands
                    .spawn((Mesh3d(mesh), MeshMaterial3d(material), Transform::IDENTITY))
                    .id(),
            );
        }
    }
    if !out.is_empty() {
        // Parent at apply time: a tile unload in between despawns the chunk, and `add_children`
        // on a dead parent panics, so the orphans are despawned instead.
        let children = out.clone();
        commands.queue(
            move |world: &mut World| match world.get_entity_mut(chunk_entity) {
                Ok(mut parent) => {
                    parent.add_children(&children);
                }
                Err(_) => {
                    for e in children {
                        if let Ok(child) = world.get_entity_mut(e) {
                            child.despawn();
                        }
                    }
                }
            },
        );
    }
    out
}

/// Squared distance from a point to an axis-aligned box, zero inside.
fn box_distance_squared(p: Vec3, (lo, hi): (Vec3, Vec3)) -> f32 {
    (lo - p).max(p - hi).max(Vec3::ZERO).length_squared()
}

/// The fade horizon's reach along the frustum's corner ray, as a multiple of it: the fade is on
/// view depth (the reference's camera-space texgen), the gate on a distance that ignores heading.
fn frustum_corner_reach(fov_y: f32, aspect: f32) -> f32 {
    let tan_v = (fov_y * 0.5).tan();
    let tan_h = tan_v * aspect;
    (1.0 + tan_v * tan_v + tan_h * tan_h).sqrt()
}

/// Build a chunk's clutter when its box comes within the fade reach, and tear it down past it,
/// where the fade is already zero. The reference builds and unlinks per chunk at 70 yd, by the
/// nearest view depth of the chunk's bounding sphere.
pub(crate) fn stream_chunk_clutter(
    mut commands: Commands,
    cam: Query<(&GlobalTransform, Option<&Projection>), With<WorldCamera>>,
    mut chunks: Query<(Entity, &mut ClutterChunk)>,
    cfg: Res<ClutterConfig>,
    adts: Res<Assets<AdtTile>>,
    clutter: Option<Res<GroundClutter>>,
    geometry: Option<ResMut<ClutterGeometry>>,
    assets: Option<ResMut<WorldAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
) {
    // Both are absent without an install, and a hard `ResMut` would fail validation and panic.
    let (Some(mut geometry), Some(mut assets), Some(clutter)) = (geometry, assets, clutter) else {
        return;
    };
    let Some((cam_tf, projection)) = cam.iter().next() else {
        return;
    };
    let cam_pos = cam_tf.translation();
    // Without a perspective projection, the world camera's fovy stands in, at Bevy's default aspect.
    let reach = cfg.fade_far
        * match projection {
            Some(Projection::Perspective(p)) => frustum_corner_reach(p.fov, p.aspect_ratio),
            _ => frustum_corner_reach(
                crate::view::CAM_FOVY,
                PerspectiveProjection::default().aspect_ratio,
            ),
        };
    let build_d2 = (reach + CLUTTER_BUILD_MARGIN).powi(2);
    let drop_d2 = (reach + CLUTTER_BUILD_MARGIN + CLUTTER_TEARDOWN_HYSTERESIS).powi(2);
    // The late-build tripwire: a chunk built already inside the horizon pops in where it is seen.
    let visible_d2 = cfg.fade_far.powi(2);

    // Pass 1: tear down what has left; collect the rest nearest first, for the per-frame cap.
    let mut wanted: Vec<(f32, Entity)> = Vec::new();
    for (ent, mut cc) in &mut chunks {
        let d2 = box_distance_squared(cam_pos, cc.bounds);
        if cc.built.is_empty() {
            if d2 <= build_d2 {
                wanted.push((d2, ent));
            }
        } else if d2 > drop_d2 {
            for e in cc.built.drain(..) {
                commands.entity(e).try_despawn();
            }
        }
    }
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let backlog = wanted.len().saturating_sub(CLUTTER_BUILDS_PER_FRAME);

    // Pass 2: spend the frame's budget on the nearest of them.
    let (mut late, mut late_nearest) = (0usize, f32::MAX);
    for &(d2, ent) in wanted.iter().take(CLUTTER_BUILDS_PER_FRAME) {
        let Ok((_, mut cc)) = chunks.get_mut(ent) else {
            continue;
        };
        if cc.models.is_none() {
            // The ADT leaves with its tile, which despawns this chunk in the same frame.
            let Some(chunk) = adts
                .get(cc.source.tile)
                .and_then(|adt| adt.chunks.get(cc.source.chunk))
            else {
                continue;
            };
            let models = scatter_chunk(chunk, &clutter.catalog, &cc.source, &mut geometry, &assets);
            if models.is_empty() {
                // Nothing to build, ever: the chunk leaves rather than take a build slot each frame.
                commands.entity(ent).try_despawn();
                continue;
            }
            cc.models = Some(models);
        }
        if d2 < visible_d2 {
            late += 1;
            late_nearest = late_nearest.min(d2.sqrt());
        }
        let built = build_chunk_clutter(
            ent,
            cc.models.as_deref().unwrap_or_default(),
            cfg.alpha_ref,
            cfg.fade_far,
            &mut geometry,
            &mut assets,
            &mut meshes,
            &mut images,
            &mut materials,
            &mut commands,
        );
        cc.built = built;
    }
    // With a backlog the cap made it late, the expected burst behind a login or teleport's loading
    // cover; with none the distance gate let a visible chunk through late, a defect.
    if late > 0 {
        if backlog > 0 {
            debug!(
                "clutter: {late} chunk(s) built inside the {:.0} yd horizon (nearest \
                 {late_nearest:.1} yd) — {backlog} more queued behind the \
                 {CLUTTER_BUILDS_PER_FRAME}/frame cap (the expected login/teleport burst)",
                cfg.fade_far,
            );
        } else {
            warn!(
                "clutter: {late} chunk(s) built INSIDE the {:.0} yd horizon (nearest \
                 {late_nearest:.1} yd) — grass appeared where it could already be seen, and with \
                 no build backlog, so the DISTANCE GATE let it through late",
                cfg.fade_far,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tuft's vertices stand where the placement's axes put them, through the change to Bevy
    /// space: upright, a yaw about the up axis; leaning, on the ground's normal and mirrored.
    #[test]
    fn a_tufts_vertices_follow_its_axes() {
        let mut tuft = GroundDoodadPlacement {
            model: "",
            position: [100.0, 200.0, 30.0],
            yaw: std::f32::consts::FRAC_PI_2,
            scale: 1.25,
            normal: [0.6, 0.0, 0.8],
            leans: false,
        };
        let at = |t: &GroundDoodadPlacement, p| {
            let v = Vec3::from_array(ShadedPlacement::new(t, 1.0).vertex(p));
            benilla_assets::coords::bevy_to_wow(v)
        };
        let near = |a: [f32; 3], b: [f32; 3]| {
            assert!(
                (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4),
                "{a:?} is not {b:?}"
            );
        };
        // A quarter turn takes the model's north to the west, and its west to the south.
        near(at(&tuft, [2.0, 0.0, 0.0]), [100.0, 202.5, 30.0]);
        near(at(&tuft, [0.0, 2.0, 0.0]), [97.5, 200.0, 30.0]);
        near(at(&tuft, [0.0, 0.0, 2.0]), [100.0, 200.0, 32.5]);
        // Leaning on ground that falls to the north: up is the normal, and west is still west.
        tuft.leans = true;
        near(at(&tuft, [2.0, 0.0, 0.0]), [100.0, 202.5, 30.0]);
        near(at(&tuft, [0.0, 2.0, 0.0]), [102.0, 200.0, 28.5]);
        near(at(&tuft, [0.0, 0.0, 2.0]), [101.5, 200.0, 32.0]);
        let shaded = ShadedPlacement::new(&tuft, 1.0);
        near(
            benilla_assets::coords::bevy_to_wow(Vec3::from_array(shaded.ground_normal)),
            [0.6, 0.0, 0.8],
        );
    }

    /// The fade ramp `wow_model.wgsl` evaluates, mirrored as a pin on its constants.
    fn ramp(z: f32, far: f32) -> f32 {
        let near = far * 0.75;
        let u = (z - near) / (far - near);
        ((254.0 - 256.0 * u) / 255.0).clamp(0.0, 252.0 / 255.0)
    }

    /// The reference's 64-texel clamp/linear ramp (the 70 yd distance anchors it):
    /// `alpha = (254 − 256u)/255` capped at `252/255`, so the plateau ends at 52.63672 yd, zero
    /// falls at 69.86328 yd, and the 128/255 cutout erases opaque grass at 61.11328 yd.
    #[test]
    fn the_ramp_hits_the_reference_landmarks() {
        assert!(
            (ramp(0.0, 70.0) - 252.0 / 255.0).abs() < 1e-6,
            "near plateau"
        );
        assert!(
            (ramp(52.63672, 70.0) - 252.0 / 255.0).abs() < 1e-5,
            "plateau ends at 52.63672, not 52.5"
        );
        assert!(
            ramp(52.7, 70.0) < 252.0 / 255.0,
            "past the plateau it falls"
        );
        assert!(ramp(69.86328, 70.0) < 1e-5, "zero at 69.86328, not 70");
        assert_eq!(ramp(70.0, 70.0), 0.0);
        let slope = ramp(60.0, 70.0) - ramp(61.0, 70.0);
        assert!((slope - 0.0573670).abs() < 1e-6, "slope per yard");
        assert!(ramp(61.11328, 70.0) < DETAIL_DOODAD_ALPHA_REF + 1e-5);
        assert!(ramp(61.11, 70.0) > DETAIL_DOODAD_ALPHA_REF);
    }

    #[test]
    fn box_distance_measures_the_nearest_point() {
        let b = (Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0));
        assert_eq!(box_distance_squared(Vec3::ZERO, b), 0.0);
        assert_eq!(box_distance_squared(Vec3::new(4.0, 0.0, 0.0), b), 9.0);
        // A tall chunk: the point is 3 yd from its top face but 5 yd from its centre.
        let tall = (Vec3::new(-1.0, -4.0, -1.0), Vec3::new(1.0, 4.0, 1.0));
        assert_eq!(box_distance_squared(Vec3::new(4.0, 4.0, 0.0), tall), 9.0);
    }

    #[test]
    fn the_corner_reach_widens_with_the_aspect() {
        let fov = PerspectiveProjection::default().fov;
        let wide = frustum_corner_reach(fov, 16.0 / 9.0);
        let ultrawide = frustum_corner_reach(fov, 21.0 / 9.0);
        assert!((wide - 1.309).abs() < 0.01, "16:9 reach was {wide}");
        assert!(
            (ultrawide - 1.451).abs() < 0.01,
            "21:9 reach was {ultrawide}"
        );
        assert!(ultrawide > wide);
        // Dead ahead is the degenerate case: no width, no extra reach.
        assert!((frustum_corner_reach(0.0, 0.0) - 1.0).abs() < 1e-6);
    }
}
