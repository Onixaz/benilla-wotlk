//! Ground clutter (`GroundEffect*.dbc`): the terrain streamer registers each chunk that can carry
//! tufts at tile load, and a chunk is scattered and meshed only inside the detail-doodad horizon,
//! `groundEffectDist` (the world's detail-doodad distance, read by the chunk render prep at
//! `0x7d3fe0`), the reference's per-chunk detail-doodad build and unlink.

use std::collections::HashSet;
use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::{Aabb, MeshAabb};
use bevy::camera::visibility::NoAutoAabb;
use bevy::image::Image;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::view::WorldCamera;
use benilla_assets::coords::wow_to_bevy;
use benilla_assets::materials::WowModelMaterial;
use benilla_assets::LockRecover;
use benilla_assets::{clutter_fade, AdtTile, AssetSet, WorldAssets};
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
                    update_clutter_materials,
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

/// Give the built tufts a new `groundEffectDist` or cutout in place, so no frame is without them:
/// their materials hold both, where the reference's pass reads them each time it draws (`0x7b1ac6`
/// and `0x7b2fcb`, `0x7b2d9f`). The reference's `detailDoodadAlpha` is a console command, not a
/// CVar, so it never persists.
fn update_clutter_materials(
    cfg: Res<ClutterConfig>,
    chunks: Query<&ClutterChunk>,
    assets: Option<ResMut<WorldAssets>>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    mut last: Local<Option<(f32, f32)>>,
) {
    let now = (cfg.fade_far, cfg.alpha_ref);
    let Some(prev) = last.replace(now) else {
        return;
    };
    if prev == now {
        return;
    }
    let shared: HashSet<AssetId<WowModelMaterial>> = chunks
        .iter()
        .flat_map(|cc| &cc.built)
        .map(|(_, material)| material.id())
        .collect();
    for &id in &shared {
        let Some(material) = materials.get_mut(id) else {
            continue;
        };
        material.extension.clutter_fade = clutter_fade(cfg.fade_far);
        // An untextured batch is opaque and has no cutout.
        if let AlphaMode::Mask(cutoff) = &mut material.base.alpha_mode {
            *cutoff = cfg.alpha_ref;
        }
    }
    // The cache's keys name the old values, so a later build must not find these materials.
    if let Some(mut assets) = assets {
        assets.model_materials.clear();
    }
    info!(
        "clutter: groundEffectDist {}, detailDoodadAlpha {} — {} material(s) changed",
        cfg.fade_far,
        (cfg.alpha_ref * 255.0).round() as u32,
        shared.len()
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

/// Decoded clutter models by path: each detail M2 is decoded once, and shared with the chunks that
/// have tufts of it.
#[derive(Resource, Default)]
pub(crate) struct ClutterGeometry(
    pub(crate) benilla_assets::SpatialCache<String, Arc<ClutterModel>>,
);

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
    fn model(&mut self, assets: &WorldAssets, path: &str) -> Arc<ClutterModel> {
        let model = self.0.or_insert_with(path.to_string(), || {
            match load_detail_model(&assets.chain.lock_recover(), path) {
                Ok((subs, size)) => Arc::new(ClutterModel {
                    subs,
                    size: Some(size),
                }),
                Err(e) => {
                    warn!("ground clutter model {path} not loaded: {e:#}");
                    Arc::default()
                }
            }
        });
        model.clone()
    }
}

/// One MCNK chunk's clutter, scattered on its first build and on the first after a density change,
/// and meshed only while inside the detail-doodad horizon.
#[derive(Component)]
pub(crate) struct ClutterChunk {
    /// The chunk's terrain box grown by a tuft's height, in Bevy space. The gate measures to its
    /// nearest point, not its centre, so a chunk on relief is not built late.
    bounds: (Vec3, Vec3),
    /// The chunk the tufts scatter from.
    source: ClutterSource,
    /// The tufts in their batches; `None` until a build scatters them at the source's density.
    tufts: Option<ChunkTufts>,
    /// The built meshes, children of this entity, with their materials; empty when not built.
    /// While `tufts` is `None` they are the tufts of the density before.
    built: Vec<(Entity, Handle<WowModelMaterial>)>,
}

impl ClutterChunk {
    /// Scatter again at `density`. The built tufts stay until [`stream_chunk_clutter`] has the
    /// new ones, in the next frame, so the chunk is never bare in between.
    pub(crate) fn rescatter(&mut self, density: f32) {
        self.source.density = density;
        self.tufts = None;
    }

    /// Whether a build would change what the chunk draws. One that places no tuft never does.
    fn needs_build(&self) -> bool {
        self.tufts
            .as_ref()
            .is_none_or(|tufts| self.built.is_empty() && !tufts.is_empty())
    }

    fn drop_built(&mut self, commands: &mut Commands) {
        for (mesh, _) in self.built.drain(..) {
            commands.entity(mesh).try_despawn();
        }
    }
}

/// Where a [`ClutterChunk`] scatters from: its tile's ADT, its index there, the tile's grid
/// position (the scatter's seed) and the density.
#[derive(Clone, Copy)]
struct ClutterSource {
    tile: AssetId<AdtTile>,
    chunk: usize,
    tile_x: u32,
    tile_y: u32,
    density: f32,
}

/// A chunk's tufts in 12340's batches (`0x7b31e0`): the batches in the order they opened, the tufts
/// of each in the order the scatter placed them, as 12340 writes a batch's geometry (`0x7b1b50`).
/// Each batch becomes one mesh. The order the renderer draws the meshes in is its own, not 12340's.
#[derive(Default)]
struct ChunkTufts {
    /// The models the tufts are of.
    models: Vec<Arc<ClutterModel>>,
    /// Each tuft with its model's index in `models`; no batch is empty.
    batches: Vec<Vec<(usize, ShadedPlacement)>>,
}

impl ChunkTufts {
    fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
}

/// Slack (yd) past the fade reach, so a chunk is built before any of its grass can show.
const CLUTTER_BUILD_MARGIN: f32 = 8.0;

/// Hysteresis (yd) between build and teardown, so a chunk at the boundary does not thrash.
const CLUTTER_TEARDOWN_HYSTERESIS: f32 = 6.0;

/// How far a tuft reaches above the terrain (yd); the chunk's box is grown by it.
const CLUTTER_TUFT_HEIGHT: f32 = 3.0;

/// Most chunks built per frame, so an arrival in a dense area spreads over a few frames. A new
/// distance or density isn't held to it.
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
                    tufts: None,
                    built: Vec::new(),
                })
                .id(),
        );
    }
}

/// A model by its chain path, as the catalog spells it.
type NamedModel<'c> = (&'c str, Arc<ClutterModel>);

/// The models of the layers a chunk's cells name, each decoded on its first use: all the scatter
/// can place, so that it needs neither the cache nor the archives.
fn chunk_models<'c>(
    chunk: &ChunkMesh,
    catalog: &'c GroundEffectCatalog,
    geometry: &mut ClutterGeometry,
    assets: &WorldAssets,
) -> Vec<NamedModel<'c>> {
    let mut models: Vec<NamedModel> = Vec::new();
    for (layer, &effect_id) in chunk.layer_effect_ids.iter().enumerate() {
        let mut cells = chunk.pred_tex.iter().zip(&chunk.no_effect_doodad);
        if !cells.any(|(&named, &off)| usize::from(named) == layer && !off) {
            continue;
        }
        let doodads = catalog.effect(effect_id).map(|effect| &effect.doodads);
        for doodad in doodads.into_iter().flatten().flatten() {
            if models.iter().all(|(path, _)| *path != doodad.model) {
                models.push((doodad.model.as_str(), geometry.model(assets, &doodad.model)));
            }
        }
    }
    models
}

/// One chunk's tufts in their batches, tint and normal baked, from the models [`chunk_models`]
/// gives.
fn scatter_chunk(
    chunk: &ChunkMesh,
    catalog: &GroundEffectCatalog,
    source: &ClutterSource,
    models: &[NamedModel],
) -> ChunkTufts {
    // A chunk has a handful of models, so a search costs less than a hash of the path.
    let find = |path: &str| models.iter().position(|(p, _)| *p == path);
    let placements = scatter_ground_doodads(
        chunk,
        catalog,
        source.tile_x,
        source.tile_y,
        source.density,
        |path| models[find(path)?].1.size.as_ref(),
    );
    let mut batches: Vec<Vec<(usize, ShadedPlacement)>> = Vec::new();
    for placement in &placements {
        let Some(at) = find(placement.model) else {
            continue;
        };
        if batches.len() <= placement.batch {
            batches.resize_with(placement.batch + 1, Vec::new);
        }
        let tint = mcsh_tint_at(chunk, placement.position);
        batches[placement.batch].push((at, ShadedPlacement::new(placement, tint)));
    }
    batches.retain(|b| !b.is_empty());
    ChunkTufts {
        models: models.iter().map(|(_, model)| model.clone()).collect(),
        batches,
    }
}

/// One draw of a chunk's clutter: a batch's tufts of one texture and address mode in one mesh.
struct ClutterPart {
    texture: Option<String>,
    wrap: (bool, bool),
    mesh: Mesh,
    aabb: Aabb,
}

/// What a batch is drawn with. The detail-doodad pass owns the rest of the render state.
fn draw_key(sub: &RenderSubmesh) -> (Option<&str>, (bool, bool)) {
    (sub.texture.as_deref(), (sub.wrap_x, sub.wrap_y))
}

/// A chunk's tufts in one mesh per batch, as the reference draws each batch of one texture
/// (`0x7b31e0`) in one call, with every tuft's transform, tint and ground normal baked in: each
/// mesh holds its batch's tufts in the scatter's order (`0x7b1b50`). The list comes in the
/// batches' order, but the renderer draws the meshes in its own order (by material and mesh), not
/// in 12340's (chunks near to far, a chunk's batches in turn: `0x79a790`, `0x7b36b0`). A batch
/// whose models have submeshes of another [`draw_key`] takes one mesh per key, in the order they
/// come.
fn chunk_parts(tufts: &ChunkTufts) -> Vec<ClutterPart> {
    let mut parts = Vec::new();
    for batch in &tufts.batches {
        let subs = |&(model, _): &(usize, ShadedPlacement)| tufts.models[model].subs.iter();
        let mut keys = Vec::new();
        for sub in batch.iter().flat_map(subs) {
            if !keys.contains(&draw_key(sub)) {
                keys.push(draw_key(sub));
            }
        }
        for key in keys {
            // Each tuft in the batch's order, and its submeshes of this key in theirs.
            let of_key = || {
                batch.iter().flat_map(move |tuft| {
                    subs(tuft)
                        .filter(move |sub| draw_key(sub) == key)
                        .map(move |sub| (sub, &tuft.1))
                })
            };
            let vcount: usize = of_key().map(|(sub, _)| sub.positions.len()).sum();
            let icount: usize = of_key().map(|(sub, _)| sub.indices.len()).sum();
            let mut positions = Vec::with_capacity(vcount);
            let mut uvs = Vec::with_capacity(vcount);
            // The ground normal under each tuft, never the blade's own M2 normal.
            let mut normals = Vec::with_capacity(vcount);
            let mut colors = Vec::with_capacity(vcount);
            let mut indices = Vec::with_capacity(icount);
            for (sub, sp) in of_key() {
                let count = sub.positions.len();
                let base = positions.len() as u32;
                // One tint per tuft. The reference makes the grey the lit material (colour
                // material on ambient and diffuse), `clamp(grey × light) × texture`; the shader
                // multiplies it outside the clamp, `texture × grey × clamp(light)`, so under
                // light above 1.0 a shadowed tuft comes out darker than the reference's.
                let tint = [sp.tint, sp.tint, sp.tint, 1.0];
                positions.extend(sub.positions.iter().map(|p| sp.vertex(*p)));
                uvs.extend_from_slice(&sub.uvs[..count]);
                normals.extend(std::iter::repeat_n(sp.ground_normal, count));
                colors.extend(std::iter::repeat_n(tint, count));
                indices.extend(sub.indices.iter().map(|idx| base + idx));
            }
            // Nothing reads it back: the renderer takes the buffers instead of copying them.
            let mut mesh = Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::RENDER_WORLD,
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
            // The MCSH tint, under the `VERTEX_COLORS` def the shader's clutter path reads.
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
            mesh.insert_indices(Indices::U32(indices));
            parts.push(ClutterPart {
                texture: key.0.map(str::to_string),
                wrap: key.1,
                aabb: mesh.compute_aabb().unwrap_or_default(),
                mesh,
            });
        }
    }
    parts
}

/// A chunk to build: what the main thread gathers for it, and what [`Self::run`] makes of that on
/// any thread.
struct ChunkBuild<'a> {
    entity: Entity,
    /// The squared distance to the camera.
    d2: f32,
    /// What to scatter from, for a chunk without tufts at its density.
    scatter: Option<(&'a ChunkMesh, ClutterSource, Vec<NamedModel<'a>>)>,
    tufts: ChunkTufts,
    parts: Vec<ClutterPart>,
}

impl ChunkBuild<'_> {
    fn run(&mut self, catalog: &GroundEffectCatalog) {
        if let Some((chunk, source, models)) = &self.scatter {
            self.tufts = scatter_chunk(chunk, catalog, source, models);
        }
        self.parts = chunk_parts(&self.tufts);
    }
}

/// Spawn one chunk's built clutter as children of `chunk_entity`.
fn spawn_chunk_clutter(
    chunk_entity: Entity,
    parts: Vec<ClutterPart>,
    cfg: &ClutterConfig,
    assets: &mut WorldAssets,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    materials: &mut Assets<WowModelMaterial>,
    commands: &mut Commands,
) -> Vec<(Entity, Handle<WowModelMaterial>)> {
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        // The detail-doodad pass owns the render state, never the batch: the reference sets one
        // for every tuft (ALPHAREF `detailDoodadAlpha`, cull off, depth write on), and its
        // per-slot draw binds only the texture.
        let material = assets.model_material(
            part.texture.as_deref(),
            ModelBlend::AlphaTest, // the pass's cutout, not the batch's authored blend
            true,                  // cull off for every tuft, like the reference's pass
            Some(cfg.alpha_ref),   // the detail-doodad alpha-test ref, not the general key
            Some(cfg.fade_far),    // the detail-doodad distance fade
            false,                 // not WMO: keeps the ground-normal N·L path
            false,                 // not a doodad fade twin: clutter fades on its own path
            part.wrap,             // the M2 texture record's own address mode
            images,
            materials,
        );
        let entity = commands
            .spawn((
                Mesh3d(meshes.add(part.mesh)),
                MeshMaterial3d(material.clone()),
                Transform::IDENTITY,
                part.aabb,
                NoAutoAabb,
                // The shadow maps' shader drops clutter too, but only vertex by vertex.
                NotShadowCaster,
            ))
            .id();
        out.push((entity, material));
    }
    if !out.is_empty() {
        // Parent at apply time: a tile unload in between despawns the chunk, and `add_children`
        // on a dead parent panics, so the orphans are despawned instead.
        let children: Vec<Entity> = out.iter().map(|&(part, _)| part).collect();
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
    mut seen: Local<[Option<(f32, f32)>; 2]>,
) {
    // Both are absent without an install, and a hard `ResMut` would fail validation and panic.
    let (Some(mut geometry), Some(mut assets), Some(clutter)) = (geometry, assets, clutter) else {
        return;
    };
    let Some((cam_tf, projection)) = cam.iter().next() else {
        return;
    };
    // The reference fills every chunk in view in the frame after a new distance or density
    // (`0x79a946`, then `0x7d3fe0` at `0x799e97`). `rescatter_clutter` runs in `PostUpdate`, so a
    // density reaches the chunks one run after the config: the cap is off for both runs.
    let now = (cfg.density, cfg.fade_far);
    let fill = seen.iter().flatten().any(|&s| s != now);
    *seen = [seen[1], Some(now)];
    let cap = if fill {
        usize::MAX
    } else {
        CLUTTER_BUILDS_PER_FRAME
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
        if d2 <= build_d2 {
            if cc.needs_build() {
                wanted.push((d2, ent));
            }
        } else if d2 > drop_d2 && !cc.built.is_empty() {
            cc.drop_built(&mut commands);
        }
    }
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let backlog = wanted.len().saturating_sub(cap);

    // Pass 2: spend the frame's budget on the nearest of them. Gather on this thread, scatter and
    // merge on all, spawn on this one in the same order.
    let catalog = &clutter.catalog;
    let mut builds: Vec<ChunkBuild> = Vec::new();
    for &(d2, entity) in wanted.iter().take(cap) {
        let Ok((_, mut cc)) = chunks.get_mut(entity) else {
            continue;
        };
        let scatter = if cc.tufts.is_none() {
            // The ADT leaves with its tile, which despawns this chunk in the same frame.
            let Some(chunk) = adts
                .get(cc.source.tile)
                .and_then(|adt| adt.chunks.get(cc.source.chunk))
            else {
                continue;
            };
            let models = chunk_models(chunk, catalog, &mut geometry, &assets);
            Some((chunk, cc.source, models))
        } else {
            None
        };
        builds.push(ChunkBuild {
            entity,
            d2,
            scatter,
            tufts: cc.tufts.take().unwrap_or_default(),
            parts: Vec::new(),
        });
    }
    crate::fanout::for_each_chunk_mut(&mut builds, 1, |builds| {
        for build in builds {
            build.run(catalog);
        }
    });
    let (mut late, mut late_nearest) = (0usize, f32::MAX);
    for build in builds {
        let Ok((_, mut cc)) = chunks.get_mut(build.entity) else {
            continue;
        };
        let empty = build.tufts.is_empty();
        cc.tufts = Some(build.tufts);
        if empty {
            cc.drop_built(&mut commands);
            continue;
        }
        if !fill && build.d2 < visible_d2 {
            late += 1;
            late_nearest = late_nearest.min(build.d2.sqrt());
        }
        let built = spawn_chunk_clutter(
            build.entity,
            build.parts,
            &cfg,
            &mut assets,
            &mut meshes,
            &mut images,
            &mut materials,
            &mut commands,
        );
        // The old tufts leave in the frame the new ones come.
        cc.drop_built(&mut commands);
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
    use crate::terrain_stream::{rescatter_clutter, TerrainStreamer};
    use benilla_assets::materials::WowModelExt;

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
            batch: 0,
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

    /// A material as clutter's, at 1 yd and the default cutout.
    fn clutter_material(app: &mut App) -> Handle<WowModelMaterial> {
        app.world_mut()
            .resource_mut::<Assets<WowModelMaterial>>()
            .add(WowModelMaterial {
                base: StandardMaterial {
                    alpha_mode: AlphaMode::Mask(DETAIL_DOODAD_ALPHA_REF),
                    ..default()
                },
                extension: WowModelExt {
                    clutter_fade: clutter_fade(1.0),
                    model_flags: Vec4::ZERO,
                    sun_scale: Vec4::ZERO,
                    tint: Vec4::ONE,
                    sidn: Vec4::ZERO,
                    anim_slots: Vec4::ZERO,
                    wmo_unified: Vec4::ZERO,
                    combiner: Vec4::ZERO,
                    stage1: Vec4::ZERO,
                    texture2: None,
                    light_buf: noop_buffer(),
                },
            })
    }

    /// A buffer of a device that renders nothing.
    fn noop_buffer() -> bevy::render::render_resource::Buffer {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        device
            .create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
            .into()
    }

    /// A new `groundEffectDist` or cutout reaches the built tufts' materials in the same frame and
    /// leaves the meshes and the tufts' places alone; a density change leaves the materials alone.
    #[test]
    fn a_new_distance_or_cutout_changes_the_built_materials_in_place() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .insert_resource(ClutterConfig {
                density: 1.5,
                alpha_ref: DETAIL_DOODAD_ALPHA_REF,
                fade_far: 1.0,
            })
            .add_systems(Update, update_clutter_materials);
        let material = clutter_material(&mut app);
        let mesh = app.world_mut().spawn_empty().id();
        let chunk = app
            .world_mut()
            .spawn(ClutterChunk {
                bounds: (Vec3::ZERO, Vec3::ONE),
                source: ClutterSource {
                    tile: AssetId::default(),
                    chunk: 0,
                    tile_x: 0,
                    tile_y: 0,
                    density: 1.5,
                },
                tufts: Some(ChunkTufts::default()),
                built: vec![(mesh, material.clone())],
            })
            .id();
        // The built material's distance and cutout, in the frame of `change`.
        let mut after = |change: fn(&mut ClutterConfig)| {
            change(&mut app.world_mut().resource_mut::<ClutterConfig>());
            app.update();
            assert!(app.world().get_entity(mesh).is_ok(), "the mesh stays");
            let cc = app.world().get::<ClutterChunk>(chunk).expect("the chunk");
            assert_eq!(cc.built, [(mesh, material.clone())]);
            assert!(cc.tufts.is_some(), "the scatter is kept");
            let materials = app.world().resource::<Assets<WowModelMaterial>>();
            let m = materials.get(&material).expect("the material");
            assert_eq!(
                m.extension.clutter_fade,
                clutter_fade(m.extension.clutter_fade.y)
            );
            let AlphaMode::Mask(cutoff) = m.base.alpha_mode else {
                panic!("the cutout is gone");
            };
            (m.extension.clutter_fade.y, cutoff)
        };
        const REF: f32 = DETAIL_DOODAD_ALPHA_REF;
        assert_eq!(after(|_| ()), (1.0, REF));
        assert_eq!(after(|c| c.fade_far = 140.0), (140.0, REF), "further");
        assert_eq!(after(|c| c.fade_far = 70.4), (70.4, REF), "nearer");
        assert_eq!(after(|c| c.alpha_ref = 1.0), (70.4, 1.0), "the cutout");
        assert_eq!(after(|c| c.density = 4.0), (70.4, 1.0), "the density");
    }

    /// A tile with a row of flat chunks, 40 yd apart from the camera on, grassy all over with an
    /// effect and models of the install.
    struct Field {
        app: App,
        /// Nearest first.
        chunks: Vec<Entity>,
        _tile: Handle<AdtTile>,
    }

    impl Field {
        /// All chunks built. The tile came in at density 0, without chunks, and the first density
        /// is a new setting.
        fn new(data: &std::path::Path, count: usize) -> Self {
            let mut chain = benilla_formats::open_chain(data).expect("the patch chain");
            let catalog = load_ground_effect_catalog(&mut chain).expect("the ground effects");
            let effect = (1..100_000)
                .find(|&id| catalog.effect(id).is_some())
                .expect("an effect with a model");
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
                .init_asset::<WowModelMaterial>()
                .init_asset::<Mesh>()
                .init_asset::<Image>()
                .init_asset::<AdtTile>()
                .init_resource::<ClutterGeometry>()
                .insert_resource(WorldAssets::open(chain, noop_buffer()))
                .insert_resource(GroundClutter { catalog })
                .insert_resource(ClutterConfig {
                    density: 0.0,
                    alpha_ref: DETAIL_DOODAD_ALPHA_REF,
                    fade_far: 10_000.0,
                })
                .add_systems(
                    Update,
                    (update_clutter_materials, stream_chunk_clutter).chain(),
                )
                // After the build, as in the app.
                .add_systems(PostUpdate, rescatter_clutter);
            let tile = app
                .world_mut()
                .resource_mut::<Assets<AdtTile>>()
                .add(AdtTile::from_chunks(
                    (0..count).map(|i| flat_chunk(i, effect)).collect(),
                ));
            app.insert_resource(TerrainStreamer::with_tile(tile.clone()));
            app.world_mut()
                .spawn((WorldCamera, GlobalTransform::IDENTITY));
            app.update();
            app.world_mut().resource_mut::<ClutterConfig>().density = 1.5;
            // The chunks are registered at the end of the first frame and built in the second.
            app.update();
            app.update();
            let world = app.world_mut();
            let mut chunks: Vec<(usize, Entity)> = world
                .query::<(Entity, &ClutterChunk)>()
                .iter(world)
                .map(|(e, cc)| (cc.source.chunk, e))
                .collect();
            chunks.sort_unstable();
            assert_eq!(chunks.len(), count);
            Self {
                app,
                chunks: chunks.into_iter().map(|(_, e)| e).collect(),
                _tile: tile,
            }
        }

        fn config(&mut self) -> Mut<'_, ClutterConfig> {
            self.app.world_mut().resource_mut::<ClutterConfig>()
        }

        fn look_from(&mut self, at: Vec3) {
            let world = self.app.world_mut();
            let mut cameras = world.query_filtered::<&mut GlobalTransform, With<WorldCamera>>();
            *cameras.single_mut(world).expect("the camera") = GlobalTransform::from_translation(at);
        }

        fn frames(&mut self, count: usize) -> Vec<usize> {
            for _ in 0..count {
                self.app.update();
            }
            self.drawn()
        }

        /// The vertices each chunk draws; 0 is a bare chunk. Its children are its built meshes
        /// alone, so old and new tufts never stand together.
        fn drawn(&self) -> Vec<usize> {
            let world = self.app.world();
            let meshes = world.resource::<Assets<Mesh>>();
            let vertices = |part: Entity| {
                let mesh = world.get::<Mesh3d>(part).expect("a built mesh");
                meshes.get(&mesh.0).expect("its mesh").count_vertices()
            };
            self.chunks
                .iter()
                .map(|&chunk| {
                    let built = &world.get::<ClutterChunk>(chunk).expect("the chunk").built;
                    let children = world.get::<Children>(chunk).map_or(0, |c| c.len());
                    assert_eq!(children, built.len(), "old and new tufts at once");
                    built.iter().map(|&(part, _)| vertices(part)).sum::<usize>()
                })
                .collect()
        }

        /// The distance each built mesh fades at.
        fn fades(&self) -> Vec<f32> {
            let world = self.app.world();
            let materials = world.resource::<Assets<WowModelMaterial>>();
            self.chunks
                .iter()
                .flat_map(|&chunk| &world.get::<ClutterChunk>(chunk).expect("the chunk").built)
                .map(|(_, m)| materials.get(m).expect("live").extension.clutter_fade.y)
                .collect()
        }
    }

    /// Out of reach of every distance the tests set.
    const AWAY: Vec3 = Vec3::new(1e6, 0.0, 0.0);

    fn flat_chunk(index: usize, effect: u32) -> ChunkMesh {
        const UNIT: f32 = benilla_formats::TILE_SIZE / 128.0;
        let positions = (0..145).map(|k| {
            let (row, col) = (k / 17, k % 17);
            // The nine corners of a row, then its eight centres half a cell on.
            let half = if col < 9 { 0.0 } else { 0.5 };
            let (south, east) = (row as f32 + half, (col % 9) as f32 + half);
            [-south * UNIT - 40.0 * index as f32, -east * UNIT, 0.0]
        });
        ChunkMesh {
            positions: positions.collect(),
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: vec![String::new()],
            layer_effect_ids: vec![effect],
            layer_flags: vec![0],
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x: index as u32,
            index_y: 0,
            area_id: 0,
            impassable: false,
            liquids: Vec::new(),
            liquid_grids: Vec::new(),
            mcvt: Vec::new(),
            base_z: 0.0,
            flags: 0,
            doodad_refs: Vec::new(),
            wmo_refs: Vec::new(),
        }
    }

    /// The frame of a density change draws the old tufts and the next one the new ones, in every
    /// chunk: never none, never both, and no cap.
    #[test]
    fn a_new_density_keeps_the_old_tufts_until_the_new_ones_come() {
        const N: usize = 2 * CLUTTER_BUILDS_PER_FRAME + 3;
        let data = benilla_formats::wow_data_or_skip!();
        let mut field = Field::new(&data, N);
        let old = field.drawn();
        assert!(old.iter().all(|&n| n > 0), "all built: {old:?}");
        field.config().density = 4.0;
        assert_eq!(field.frames(1), old, "the frame of the change");
        let new = field.frames(1);
        let denser = new.iter().zip(&old).all(|(n, o)| n > o);
        assert!(denser, "{new:?} after {old:?}");
        assert_eq!(field.frames(1), new, "settled");

        // A new density each frame, as an addon may set: no chunk is ever bare.
        for density in [2.0, 3.0, 4.0, 6.0, 8.0] {
            field.config().density = density;
            assert!(field.frames(1).iter().all(|&n| n > 0), "density {density}");
        }
        // A density that places nothing takes the old tufts away, and the next one brings tufts.
        field.config().density = 0.0;
        assert!(field.frames(2).iter().all(|&n| n == 0));
        field.config().density = 1.5;
        assert_eq!(field.frames(2), old);
    }

    /// A longer distance fills all it reaches in its own frame.
    #[test]
    fn a_longer_distance_fills_its_reach_in_one_frame() {
        const N: usize = 2 * CLUTTER_BUILDS_PER_FRAME + 3;
        let data = benilla_formats::wow_data_or_skip!();
        let mut field = Field::new(&data, N);
        let all = field.drawn();
        field.config().fade_far = 1.0;
        let near = field.frames(3);
        assert!(near[0] > 0 && near[1..].iter().all(|&n| n == 0), "{near:?}");
        field.config().fade_far = 10_000.0;
        assert_eq!(field.frames(1), all);
    }

    /// Without a new setting a frame builds no more chunks than the cap, nearest first.
    #[test]
    fn an_arrival_builds_a_few_chunks_a_frame() {
        const CAP: usize = CLUTTER_BUILDS_PER_FRAME;
        let data = benilla_formats::wow_data_or_skip!();
        let mut field = Field::new(&data, 2 * CAP + 3);
        let all = field.drawn();
        field.look_from(AWAY);
        assert!(field.frames(2).iter().all(|&n| n == 0), "out of reach");
        field.look_from(Vec3::ZERO);
        for built in [CAP, 2 * CAP] {
            let now = field.frames(1);
            assert_eq!(now[..built], all[..built]);
            assert!(now[built..].iter().all(|&n| n == 0), "{built}: {now:?}");
        }
        assert_eq!(field.frames(1), all);
    }

    /// A chunk built after a new distance fades at it, also when an earlier material was made for
    /// that distance and changed since.
    #[test]
    fn a_chunk_built_after_a_new_distance_fades_at_it() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut field = Field::new(&data, 2);
        field.config().fade_far = 20_000.0;
        field.frames(1);
        let fades = field.fades();
        assert!(!fades.is_empty() && fades.iter().all(|&far| far == 20_000.0));
        // Every tuft goes, and with them what a change in place could reach.
        field.look_from(AWAY);
        field.frames(1);
        assert!(field.fades().is_empty());
        field.config().fade_far = 10_000.0;
        field.frames(1);
        field.look_from(Vec3::ZERO);
        field.frames(1);
        let fades = field.fades();
        assert!(!fades.is_empty() && fades.iter().all(|&far| far == 10_000.0));
    }

    /// A batch is one mesh, its tufts in the batch's order whatever their model, as 12340 writes a
    /// batch (`0x7b1b50`), and the list of meshes comes in the batches' order; a batch of two
    /// texture keys takes two, and so on. The box holds all of a mesh's tufts.
    #[test]
    fn a_chunk_has_one_mesh_for_each_batch_in_12340s_order() {
        let model = |texture: &str, wrap_x: bool, size: f32| {
            Arc::new(ClutterModel {
                subs: vec![RenderSubmesh {
                    positions: vec![[0.0; 3], [size, 0.0, 0.0], [0.0, 0.0, size]],
                    uvs: vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0]],
                    indices: vec![0, 1, 2],
                    texture: Some(texture.to_string()),
                    wrap_x,
                    ..default()
                }],
                size: None,
            })
        };
        let tuft = |model: usize, x: f32| {
            let at = ShadedPlacement {
                origin: Vec3::new(x, 0.0, 0.0),
                axes: Mat3::IDENTITY,
                tint: MCSH_LIT,
                ground_normal: [0.0, 1.0, 0.0],
            };
            (model, at)
        };
        let tufts = ChunkTufts {
            models: vec![
                model("a", false, 1.0),
                model("b", false, 1.0),
                model("a", false, 2.0),
                model("a", true, 1.0),
                model("c", false, 1.0),
            ],
            batches: vec![
                vec![tuft(0, 0.0), tuft(2, 10.0), tuft(0, 20.0)],
                vec![tuft(1, 0.0)],
                vec![tuft(0, 30.0), tuft(3, 40.0), tuft(4, 50.0)],
            ],
        };
        let parts = chunk_parts(&tufts);
        let firsts = |part: &ClutterPart| {
            let Some(bevy::mesh::VertexAttributeValues::Float32x3(p)) =
                part.mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("no positions");
            };
            p.iter().step_by(3).map(|v| v[0]).collect::<Vec<_>>()
        };
        let keys: Vec<_> = parts
            .iter()
            .map(|p| (p.texture.as_deref(), p.wrap.0, firsts(p)))
            .collect();
        assert_eq!(
            keys,
            [
                (Some("a"), false, vec![0.0, 10.0, 20.0]),
                (Some("b"), false, vec![0.0]),
                (Some("a"), false, vec![30.0]),
                (Some("a"), true, vec![40.0]),
                (Some("c"), false, vec![50.0]),
            ]
        );
        let Some(Indices::U32(indices)) = parts[0].mesh.indices() else {
            panic!("no indices");
        };
        assert!(indices.iter().copied().eq(0..9), "{indices:?}");
        let aabb = Aabb::from_min_max(Vec3::ZERO, Vec3::new(21.0, 0.0, 2.0));
        assert_eq!(parts[0].aabb, aabb);
    }

    /// A stock chunk whose one texture fills three batches, the tufts of the first and second
    /// mixed in the scatter: each batch is a mesh with its tufts in the scatter's order, every
    /// vertex where the tuft puts it, the list of meshes in the batches' order.
    #[test]
    fn a_stock_chunk_draws_its_batches_in_12340s_order() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("the patch chain");
        let catalog = load_ground_effect_catalog(&mut chain).expect("the ground effects");
        let tile = benilla_formats::load_tile_mesh(&mut chain, "Northrend", 25, 24).expect("tile");
        let chunk = tile
            .chunks
            .iter()
            .find(|c| (c.index_x, c.index_y) == (9, 14))
            .expect("the chunk");
        let assets = WorldAssets::open(chain, noop_buffer());
        let mut geometry = ClutterGeometry::default();
        let models = chunk_models(chunk, &catalog, &mut geometry, &assets);
        let source = ClutterSource {
            tile: AssetId::default(),
            chunk: 0,
            tile_x: 25,
            tile_y: 24,
            density: 1.0,
        };
        let model = |path: &str| models.iter().find(|(p, _)| *p == path).expect("a model");
        let placed = scatter_ground_doodads(chunk, &catalog, 25, 24, 1.0, |path| {
            model(path).1.size.clone()
        });
        let tufts = scatter_chunk(chunk, &catalog, &source, &models);
        let sizes: Vec<usize> = tufts.batches.iter().map(Vec::len).collect();
        assert_eq!(sizes, [43, 41, 22], "12340's batches");
        let parts = chunk_parts(&tufts);
        assert_eq!(parts.len(), 3, "one mesh for each batch");
        for (b, part) in parts.iter().enumerate() {
            let mut want: Vec<[f32; 3]> = Vec::new();
            for t in placed.iter().filter(|t| t.batch == b) {
                let shaded = ShadedPlacement::new(t, 1.0);
                for sub in &model(t.model).1.subs {
                    want.extend(sub.positions.iter().map(|p| shaded.vertex(*p)));
                }
            }
            let Some(bevy::mesh::VertexAttributeValues::Float32x3(got)) =
                part.mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("no positions");
            };
            assert!(got == &want, "batch {b}: the tufts in another order");
        }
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
