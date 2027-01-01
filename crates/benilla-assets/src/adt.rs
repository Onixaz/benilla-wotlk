//! ADT terrain tile loader: the decoded MCNK chunks with a [`ChunkShading`] each, the tile's three
//! `texture_2d_array`s (ground layers, per-chunk alpha, per-chunk MCSH shadow), the raw doodad and
//! WMO placements, and the 4×4 pre-built cell meshes + AABBs. Building the CPU meshes here keeps
//! vertex packing and AABB computation off the main thread while letting the app pace `meshes.add`
//! GPU uploads a few cells per frame. Every vertex carries its chunk's array indices, `COLOR` the 4
//! layers and `UV1` the alpha (`.x`) and shadow (`.y`, `-1` none), so a whole tile shares one
//! material.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use benilla_formats::{
    adt_to_tile_mesh, blp_bytes_to_mip_chain, blp_bytes_to_native_chain, Chain, ChunkMesh, Doodad,
    SoundEmitter, TerrainLiquid, WdtReader, WmoInstance, WowVersion, ALPHA_MAP_SIZE,
    SHADOW_MAP_SIZE,
};
use bevy::asset::io::Reader;
use bevy::asset::{Asset, AssetLoader, LoadContext, RenderAssetUsages};
use bevy::camera::primitives::{Aabb, MeshAabb};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::tasks::AsyncComputeTaskPool;

use crate::coords::wow_to_bevy;
use crate::terrain::{
    alpha_array_image, env_cube_array_image, layer_array_image, pack_layers, shadow_array_image,
    split_cube_strip, EnvCube, RawLayer, LAYER_TEX_SIZE,
};

/// A tile's 16×16 chunks furnish as 4×4 cells of 4×4 chunks, one mesh and one draw each.
pub const ADT_CELL_SPAN: usize = 4;
/// Number of terrain cells per ADT tile (`16`).
pub const ADT_CELLS_PER_TILE: usize = (16 / ADT_CELL_SPAN) * (16 / ADT_CELL_SPAN);

/// One pre-built terrain cell mesh and its AABB, computed off-thread in [`AdtLoader`] and moved
/// into `Assets<Mesh>` on the main thread under the furnisher's per-frame upload budget.
pub struct PrebuiltCell {
    pub mesh: Mesh,
    pub aabb: Option<Aabb>,
}

/// A loaded ADT tile; its 16 cell meshes are pre-built off-thread ([`Self::take_prebuilt_cell`]).
#[derive(Asset, TypePath)]
pub struct AdtTile {
    /// The array indices of each entry of `chunks`; a hole-emptied chunk carries the default.
    pub shading: Vec<ChunkShading>,
    /// `texture_2d_array` of the tile's ground textures, authored mips verbatim.
    pub layer_array: Handle<Image>,
    /// `texture_2d_array` of per-chunk alpha (blend-weight) maps.
    pub alpha_array: Handle<Image>,
    /// `texture_2d_array` of per-chunk MCSH baked shadow maps.
    pub shadow_array: Handle<Image>,
    /// `cube_array` of the reflection base layers' cubes (MCLY `0x400`).
    pub env_cubes: Handle<Image>,
    /// True when at least one chunk on this tile uses a reflection-cube base layer (`MCLY 0x400`).
    pub has_env_cubes: bool,
    /// True when a drawn chunk has a layer that slides (MCLY `0x40`).
    pub has_sliding_layers: bool,
    /// True when a drawn chunk has a layer that slides or takes no light (MCLY `0x40`, `0x80`).
    pub has_flagged_layers: bool,
    /// M2 doodad placements (raw WoW coords).
    pub doodads: Vec<Doodad>,
    /// WMO building placements (raw WoW coords).
    pub wmos: Vec<WmoInstance>,
    /// The decoded MCNK chunks, kept resident: the app derives the walkable ground, the MCLQ liquids and
    /// the ground clutter from them.
    pub chunks: Vec<ChunkMesh>,
    /// MFBO, the tile's flight bounds: nine ceiling heights, then nine floor heights.
    pub flight_bounds: Option<[[i16; 9]; 2]>,
    /// The chunks' MCSE sounds (raw WoW coords).
    pub sound_emitters: Vec<SoundEmitter>,
    /// The map's WDT big-alpha bit: the layers blend as a weighted sum, not one over another.
    pub big_alpha: bool,
    /// Pre-built 4×4 cell meshes (`ADT_CELLS_PER_TILE` slots), taken once as the furnisher paces
    /// GPU uploads on the main thread.
    prebuilt_cells: Mutex<Vec<Option<PrebuiltCell>>>,
}

impl AdtTile {
    /// A tile carrying `chunks` and no textures or pre-built cells: a headless rig's terrain
    /// stand-in. The loader builds the drawn tile with the textures and cells it reads.
    pub fn from_chunks(chunks: Vec<ChunkMesh>) -> Self {
        Self {
            shading: Vec::new(),
            layer_array: Handle::default(),
            alpha_array: Handle::default(),
            shadow_array: Handle::default(),
            env_cubes: Handle::default(),
            has_env_cubes: false,
            has_sliding_layers: false,
            has_flagged_layers: false,
            doodads: Vec::new(),
            wmos: Vec::new(),
            chunks,
            flight_bounds: None,
            sound_emitters: Vec::new(),
            big_alpha: false,
            prebuilt_cells: Mutex::new(Vec::new()),
        }
    }

    /// Takes the off-thread pre-built mesh and AABB for cell `cell` (`0..ADT_CELLS_PER_TILE`).
    pub fn take_prebuilt_cell(&self, cell: usize) -> Option<PrebuiltCell> {
        self.prebuilt_cells
            .lock()
            .ok()
            .and_then(|mut cells| cells.get_mut(cell).and_then(Option::take))
    }
}

/// A terrain vertex's MCCV colour, normalized, on a vertex-colour map alone (`0x7bfcb2` picks the
/// `PNC` format there); `TerrainExtension::specialize` seats it at shader location 14.
pub const ATTRIBUTE_TERRAIN_MCCV: bevy::mesh::MeshVertexAttribute =
    bevy::mesh::MeshVertexAttribute::new(
        "Terrain_Mccv",
        988_540_921,
        bevy::render::render_resource::VertexFormat::Unorm8x4,
    );

/// One drawn chunk's array indices, uniform over its vertices.
#[derive(Clone, Copy)]
pub struct ChunkShading {
    /// Up to 4 layer-array indices (vertex `COLOR`); an unused slot repeats slot 0 and never shows,
    /// as its alpha weight is 0.
    pub layers: [u32; 4],
    /// The alpha-array index (vertex `UV1.x`); 0 when the chunk has no map.
    pub alpha: u32,
    /// The shadow-array index (vertex `UV1.y`); `-1.0` when there is no MCSH map.
    pub shadow: f32,
    /// The env cube-array index of a reflection base layer, baked as `COLOR.x = -1 - index`.
    pub env: Option<u32>,
    /// The layers' MCLY flag bits 0 to 7, 0 for an unused slot, baked into `COLOR` with the indices
    /// ([`Self::color`]).
    pub flags: [u8; 4],
}

/// MCLY `0x40`: the layer slides.
const LAYER_SLIDES: u8 = 0x40;
/// MCLY `0x80`: the layer takes no light.
const LAYER_UNLIT: u8 = 0x80;
/// What a layer's flags are scaled by in `COLOR`, above any array index; `terrain.wgsl` takes them
/// apart with the same number.
const LAYER_FLAG_SCALE: f32 = 4096.0;

impl Default for ChunkShading {
    fn default() -> Self {
        Self {
            layers: [0; 4],
            alpha: 0,
            shadow: -1.0,
            env: None,
            flags: [0; 4],
        }
    }
}

impl ChunkShading {
    /// Does a layer slide?
    fn slides(&self) -> bool {
        self.flags.iter().any(|f| f & LAYER_SLIDES != 0)
    }

    /// Does a layer slide or take no light?
    fn flagged(&self) -> bool {
        self.flags
            .iter()
            .any(|f| f & (LAYER_SLIDES | LAYER_UNLIT) != 0)
    }

    /// The vertex `COLOR`: each layer's array index with its flags above it, both negated for a
    /// reflection base layer. Exact in an `f32`: the largest is under 2^20. The direction and speed
    /// bits do nothing without `0x40` (`0x7d2ea5`), so a layer with neither flag keeps its bare
    /// index, which is all a tile without a flagged layer reads.
    fn color(&self) -> [f32; 4] {
        std::array::from_fn(|slot| {
            let bits = self.flags[slot];
            let bits = if bits & (LAYER_SLIDES | LAYER_UNLIT) != 0 {
                bits
            } else {
                0
            };
            let flags = f32::from(bits) * LAYER_FLAG_SCALE;
            match self.env {
                Some(i) if slot == 0 => -1.0 - i as f32 - flags,
                _ => self.layers[slot] as f32 + flags,
            }
        })
    }
}

/// One drawn MCNK chunk's mesh in Bevy space and absolute world coords; `None` for a chunk the hole
/// mask emptied. The reference's exterior cull tests one AABB per 33.333 yd chunk. The mesh is
/// `RENDER_WORLD` only, so the caller takes its `Aabb` first (`Mesh::compute_aabb`): the exterior
/// cull fails open without one.
pub fn chunk_to_mesh(chunk: &ChunkMesh, shading: &ChunkShading) -> Option<Mesh> {
    chunks_to_mesh(&[(chunk, shading)])
}

/// [`chunk_to_mesh`] over several chunks of one tile as one mesh, the terrain cell: the indices
/// the shader reads are per vertex and the tile shares one material, so the merge draws the same
/// pixels in one draw. `None` when every chunk is a hole.
pub fn chunks_to_mesh(parts: &[(&ChunkMesh, &ChunkShading)]) -> Option<Mesh> {
    let live: Vec<&(&ChunkMesh, &ChunkShading)> =
        parts.iter().filter(|(c, _)| c.indices.len() >= 3).collect();
    if live.is_empty() {
        return None;
    }
    let total: usize = live.iter().map(|(c, _)| c.positions.len()).sum();
    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(total);
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(total);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(total);
    let mut uv1: Vec<[f32; 2]> = Vec::with_capacity(total);
    let mut colors: Vec<[f32; 4]> = Vec::with_capacity(total);
    // A cell's chunks share one map, so all carry MCCV or none does.
    let tinted = live.iter().any(|(c, _)| !c.vertex_colors.is_empty());
    let mut mccv: Vec<[u8; 4]> = Vec::with_capacity(if tinted { total } else { 0 });
    let mut indices: Vec<u32> = Vec::with_capacity(live.iter().map(|(c, _)| c.indices.len()).sum());
    for (chunk, shading) in live {
        let base = u32::try_from(positions.len()).expect("a cell's vertex count fits u32");
        let chunk_positions: Vec<[f32; 3]> = chunk
            .positions
            .iter()
            .map(|p| wow_to_bevy(*p).to_array())
            .collect();
        if chunk.normals.len() == chunk.positions.len() {
            normals.extend(chunk.normals.iter().map(|n| wow_to_bevy(*n).to_array()));
        } else {
            normals.extend(computed_normals(&chunk_positions, &chunk.indices));
        }
        let col = shading.color();
        let n = chunk_positions.len();
        uv1.extend(std::iter::repeat_n(
            [shading.alpha as f32, shading.shadow],
            n,
        ));
        colors.extend(std::iter::repeat_n(col, n));
        if tinted {
            if chunk.vertex_colors.len() == n {
                mccv.extend_from_slice(&chunk.vertex_colors);
            } else {
                mccv.extend(std::iter::repeat_n(benilla_formats::MCCV_NEUTRAL, n));
            }
        }
        uvs.extend_from_slice(&chunk.uvs);
        indices.extend(chunk.indices.iter().map(|i| i + base));
        positions.extend(chunk_positions);
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, uv1);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    if tinted {
        mesh.insert_attribute(
            ATTRIBUTE_TERRAIN_MCCV,
            bevy::mesh::VertexAttributeValues::Unorm8x4(mccv),
        );
    }
    mesh.insert_indices(Indices::U32(indices));
    Some(mesh)
}

/// Loads a `*.adt` tile into an [`AdtTile`], its liquid typed by the install's liquid tables.
#[derive(Default, TypePath)]
pub struct AdtLoader {
    liquid: Arc<TerrainLiquid>,
    /// Shared MPQ chain for parallel layer BLP reads across [`AsyncComputeTaskPool`]; `None` falls
    /// back to sequential [`LoadContext::read_asset_bytes`].
    chain: Option<Arc<Chain>>,
    /// Each map's WDT big-alpha and vertex-colour bits, read once per map.
    wdt_flags: std::sync::Mutex<HashMap<String, (bool, bool)>>,
}

impl AdtLoader {
    pub fn new(liquid: Arc<TerrainLiquid>) -> Self {
        Self::with_chain(liquid, None)
    }

    pub fn with_chain(liquid: Arc<TerrainLiquid>, chain: Option<Arc<Chain>>) -> Self {
        AdtLoader {
            liquid,
            chain,
            wdt_flags: Default::default(),
        }
    }

    /// The map's WDT `(big alpha, vertex colours)` bits; a WDT that cannot be read leaves the
    /// 4-bit decode and no colours.
    async fn wdt_flags(&self, ctx: &mut LoadContext<'_>, map: &str) -> (bool, bool) {
        if let Some(&f) = self.wdt_flags.lock().unwrap().get(map) {
            return f;
        }
        let url = format!("mpq://World/Maps/{map}/{map}.wdt");
        let f = match ctx.read_asset_bytes(url).await {
            Ok(bytes) => WdtReader::new(std::io::Cursor::new(bytes), WowVersion::Classic)
                .read()
                .map_or((false, false), |w| (w.big_alpha(), w.vertex_colors())),
            Err(_) => (false, false),
        };
        self.wdt_flags.lock().unwrap().insert(map.to_owned(), f);
        f
    }
}

impl AssetLoader for AdtLoader {
    type Asset = AdtTile;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        ctx: &mut LoadContext<'_>,
    ) -> Result<AdtTile, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let to_io = |e: anyhow::Error| std::io::Error::other(format!("{e:#}"));
        // `world/maps/<map>/<map>_x_y.adt`: the directory names the map.
        let map = ctx
            .path()
            .path()
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        let (big_alpha, vertex_colors) = self.wdt_flags(ctx, &map).await;
        let tile = adt_to_tile_mesh(
            &bytes,
            &self.liquid,
            self.liquid.map_id(&map),
            big_alpha,
            vertex_colors,
        )
        .map_err(to_io)?;

        // Prefetch unique layer BLPs in parallel across the async compute pool (leaving
        // `ComputeTaskPool` free for main-thread ECS schedules) when the shared MPQ chain is
        // wired; insertion into `layers` still follows exact first-seen chunk/slot order below.
        let mut prefetched_layers: HashMap<String, Option<RawLayer>> =
            match (self.chain.as_ref(), AsyncComputeTaskPool::try_get()) {
                (Some(chain), Some(pool)) => {
                    let mut unique: Vec<String> = Vec::new();
                    let mut seen: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    for chunk in tile.chunks.iter() {
                        if chunk.indices.len() < 3 {
                            continue;
                        }
                        for name in chunk.layer_textures.iter().take(4) {
                            let key = normalize_path(name);
                            if seen.insert(key.clone()) {
                                unique.push(key);
                            }
                        }
                    }
                    if unique.len() >= 2 {
                        let decoded: Vec<(String, Option<RawLayer>)> = pool.scope(|s| {
                            for key in unique {
                                s.spawn(async move {
                                    let layer = read_layer_from_chain(chain, &key);
                                    (key, layer)
                                });
                            }
                        });
                        decoded.into_iter().collect()
                    } else {
                        HashMap::new()
                    }
                }
                _ => HashMap::new(),
            };

        // Layer array: a solid-green fallback at index 0, then each unique layer texture, packed
        // once the whole tile is read.
        let mut layers: Vec<RawLayer> = Vec::new();
        let mut layer_index: HashMap<String, u32> = HashMap::new();

        let mut alpha_buf: Vec<u8> = Vec::new();
        let mut alpha_count = 0u32;
        let mut shadow_buf: Vec<u8> = Vec::new();
        let mut shadow_count = 0u32;

        // Reflection cubes by texture, `None` for one that is not a 6:1 strip or not at the first
        // cube's edge (one array has one size).
        let mut cubes: Vec<EnvCube> = Vec::new();
        let mut cube_index: HashMap<String, Option<u32>> = HashMap::new();

        let mut shading: Vec<ChunkShading> = Vec::with_capacity(tile.chunks.len());

        for chunk in tile.chunks.iter() {
            // A hole-emptied chunk takes no alpha or shadow slot either.
            if chunk.indices.len() < 3 {
                shading.push(ChunkShading::default());
                continue;
            }
            let mut li = [0u32; 4];
            for (slot, name) in chunk.layer_textures.iter().take(4).enumerate() {
                let key = normalize_path(name);
                li[slot] = if let Some(&i) = layer_index.get(&key) {
                    i
                } else {
                    let loaded = match prefetched_layers.remove(&key) {
                        Some(opt) => opt,
                        None => read_layer(ctx, &key).await,
                    };
                    if let Some(layer) = loaded {
                        // +1: index 0 is the fallback layer, which is not in `layers`.
                        let index = layers.len() as u32 + 1;
                        layers.push(layer);
                        layer_index.insert(key, index);
                        index
                    } else {
                        0
                    }
                };
            }
            for slot in chunk.layer_textures.len().min(4)..4 {
                li[slot] = li[0];
            }
            let flags = std::array::from_fn(|slot| {
                let flags = chunk.layer_flags.get(slot);
                flags.copied().unwrap_or(0)
            });
            let mut env = None;
            if let Some(name) = chunk.layer_textures.first().filter(|_| chunk.env_base) {
                let key = normalize_path(name);
                env = match cube_index.get(&key) {
                    Some(&i) => i,
                    None => {
                        let i = read_env_cube(ctx, &key)
                            .await
                            .filter(|c| cubes.first().is_none_or(|f| f.face == c.face))
                            .map(|c| {
                                cubes.push(c);
                                cubes.len() as u32 - 1
                            });
                        cube_index.insert(key, i);
                        i
                    }
                };
            }

            let ai = match &chunk.alpha_map {
                Some(rgba) => {
                    alpha_buf.extend_from_slice(rgba);
                    alpha_count += 1;
                    alpha_count - 1
                }
                None => 0,
            };
            let si: f32 = match &chunk.shadow {
                Some(map) => {
                    shadow_buf.extend_from_slice(map);
                    shadow_count += 1;
                    (shadow_count - 1) as f32
                }
                None => -1.0,
            };
            shading.push(ChunkShading {
                layers: li,
                alpha: ai,
                shadow: si,
                env,
                flags,
            });
        }

        // A `texture_2d_array` needs ≥1 layer even when a tile carries no alpha / shadow maps.
        if alpha_count == 0 {
            alpha_buf = vec![0u8; (ALPHA_MAP_SIZE * ALPHA_MAP_SIZE * 4) as usize];
            alpha_count = 1;
        }
        if shadow_count == 0 {
            shadow_buf = vec![0u8; (SHADOW_MAP_SIZE * SHADOW_MAP_SIZE) as usize];
            shadow_count = 1;
        }

        let layer_count = layers.len() as u32 + 1;
        let packed = pack_layers([107, 133, 82, 0], layers);
        // Per tile, so a log shows which tiles fell back to the decoded format.
        debug!(
            "adt {}: layer array {layer_count} x {:?}, {} KiB",
            ctx.path(),
            packed.format,
            packed.data.len() >> 10
        );
        let layer_array = layer_array_image(LAYER_TEX_SIZE, layer_count, packed);
        let alpha_array = alpha_array_image(ALPHA_MAP_SIZE, alpha_count, alpha_buf);
        let shadow_array = shadow_array_image(SHADOW_MAP_SIZE, shadow_count, shadow_buf);
        let env_cubes = env_cube_array_image(&cubes);

        // Pre-build the 4×4 terrain cell meshes and AABBs off-thread; the main thread only paces
        // `meshes.add` GPU uploads and entity spawns.
        let mut prebuilt_cells = Vec::with_capacity(ADT_CELLS_PER_TILE);
        for cell in 0..ADT_CELLS_PER_TILE {
            let (cy, cx) = (cell / (16 / ADT_CELL_SPAN), cell % (16 / ADT_CELL_SPAN));
            let parts: Vec<_> = (0..ADT_CELL_SPAN)
                .flat_map(|dy| {
                    (0..ADT_CELL_SPAN)
                        .map(move |dx| (cy * ADT_CELL_SPAN + dy) * 16 + cx * ADT_CELL_SPAN + dx)
                })
                .filter_map(|i| Some((tile.chunks.get(i)?, shading.get(i)?)))
                .collect();
            let built = chunks_to_mesh(&parts).map(|mesh| {
                let aabb = mesh.compute_aabb();
                PrebuiltCell { mesh, aabb }
            });
            prebuilt_cells.push(built);
        }

        Ok(AdtTile {
            has_sliding_layers: shading.iter().any(ChunkShading::slides),
            has_flagged_layers: shading.iter().any(ChunkShading::flagged),
            shading,
            layer_array: ctx.add_labeled_asset("layer_array".to_string(), layer_array),
            alpha_array: ctx.add_labeled_asset("alpha_array".to_string(), alpha_array),
            shadow_array: ctx.add_labeled_asset("shadow_array".to_string(), shadow_array),
            env_cubes: ctx.add_labeled_asset("env_cubes".to_string(), env_cubes),
            has_env_cubes: !cubes.is_empty(),
            doodads: tile.doodads,
            wmos: tile.wmos,
            chunks: tile.chunks,
            flight_bounds: tile.flight_bounds,
            sound_emitters: tile.sound_emitters,
            big_alpha,
            prebuilt_cells: Mutex::new(prebuilt_cells),
        })
    }

    fn extensions(&self) -> &[&str] {
        &["adt"]
    }
}

/// Read a layer texture with its blocks intact directly from the shared MPQ chain, preferring the
/// `_s` specular variant (sheen mask in alpha); the base BLP alone is flagged `matte`.
fn read_layer_from_chain(chain: &Chain, key: &str) -> Option<RawLayer> {
    if let Some(spec) = key.strip_suffix(".blp").map(|stem| format!("{stem}_s.blp")) {
        if let Ok(bytes) = chain.read(&spec) {
            if let Ok(chain) = blp_bytes_to_native_chain(&bytes) {
                return Some(RawLayer {
                    chain,
                    matte: false,
                });
            }
        }
    }
    let bytes = chain.read(key).ok()?;
    let chain = blp_bytes_to_native_chain(&bytes).ok()?;
    Some(RawLayer { chain, matte: true })
}

/// Read a layer texture with its blocks intact, preferring the `_s` specular variant (sheen mask in
/// alpha); the base BLP alone is flagged `matte`.
async fn read_layer(ctx: &mut LoadContext<'_>, key: &str) -> Option<RawLayer> {
    if let Some(spec) = key.strip_suffix(".blp").map(|stem| format!("{stem}_s.blp")) {
        if let Ok(bytes) = ctx.read_asset_bytes(mpq_url(&spec)).await {
            if let Ok(chain) = blp_bytes_to_native_chain(&bytes) {
                return Some(RawLayer {
                    chain,
                    matte: false,
                });
            }
        }
    }
    let bytes = ctx.read_asset_bytes(mpq_url(key)).await.ok()?;
    let chain = blp_bytes_to_native_chain(&bytes).ok()?;
    Some(RawLayer { chain, matte: true })
}

/// A reflection base layer's texture as a cube: read plain, never as its `_s` variant, as the
/// reference loads an MTXF-flagged texture (`0x7d6980`).
async fn read_env_cube(ctx: &mut LoadContext<'_>, key: &str) -> Option<EnvCube> {
    let bytes = ctx.read_asset_bytes(mpq_url(key)).await.ok()?;
    split_cube_strip(&blp_bytes_to_mip_chain(&bytes).ok()?)
}

/// An internal path as an `mpq://` URL.
fn mpq_url(key: &str) -> String {
    format!("mpq://{}", key.replace('\\', "/"))
}

/// Normalize an internal asset path so case and slash variants share one layer-array index.
fn normalize_path(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

/// Normals for the rare chunk without authored MCNR.
fn computed_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let (va, vb, vc) = (
            Vec3::from(positions[a]),
            Vec3::from(positions[b]),
            Vec3::from(positions[c]),
        );
        let n = (vb - va).cross(vc - va);
        acc[a] += n;
        acc[b] += n;
        acc[c] += n;
    }
    acc.into_iter()
        .map(|n| n.normalize_or_zero().to_array())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `terrain.wgsl`'s unpacking of one `COLOR` lane: `(array index, flags)`, the index of a
    /// reflection base layer as `-1 - index`.
    fn unpack(lane: f32) -> (i32, i32) {
        let packed = lane.round() as i32;
        let index = packed.abs() % 4096;
        (if packed < 0 { -index } else { index }, packed.abs() / 4096)
    }

    /// Every flag byte leaves the array index whole, for the largest index a tile can have (256
    /// chunks of four layers and the fallback) and for a reflection base layer, whether the tile
    /// has a flagged layer elsewhere (unpacked) or not (read bare). The byte itself comes back with
    /// `0x40` or `0x80` in it, and as 0 without: 12340 tests those two bits alone (`0x7d2ea5`,
    /// `0x7d2e10`).
    #[test]
    fn a_layers_flags_and_index_survive_the_vertex_colour() {
        for flags in 0..=u8::MAX {
            let shading = ChunkShading {
                layers: [0, 1, 7, 1024],
                flags: [flags; 4],
                ..default()
            };
            let f = if flags < 0x40 { 0 } else { i32::from(flags) };
            assert_eq!(
                shading.color().map(unpack),
                [(0, f), (1, f), (7, f), (1024, f)]
            );
            let cube = ChunkShading {
                env: Some(3),
                ..shading
            };
            assert_eq!(unpack(cube.color()[0]), (-4, f));
            assert_eq!(unpack(cube.color()[1]), (1, f));
            if !cube.flagged() {
                assert_eq!(shading.color(), [0.0, 1.0, 7.0, 1024.0], "{flags:#x}");
                assert_eq!(cube.color(), [-4.0, 1.0, 7.0, 1024.0], "{flags:#x}");
            }
        }
        let src = include_str!("shaders/terrain.wgsl");
        assert!(src.contains("const LAYER_FLAG_SCALE: i32 = 4096;"));
    }

    /// A layer without `0x40` and `0x80` leaves the bare index, which a tile without a flagged layer
    /// reads without unpacking, whatever its direction and speed bits are.
    #[test]
    fn a_layer_without_flags_is_its_index() {
        let shading = ChunkShading {
            layers: [2, 5, 2, 2],
            flags: [0x02, 0x0a, 0x18, 0x3f],
            ..default()
        };
        assert_eq!(shading.color(), [2.0, 5.0, 2.0, 2.0]);
        assert!(!shading.slides() && !shading.flagged());
    }

    /// 24 chunks of `Northrend_29_26.adt` have direction bits without `0x40` on their fourth layer
    /// (MCLY `0x302`, BT_ColdarraRockF), and no layer there slides or is unlit. The loaded tile's
    /// vertices name layers of its array alone, as its material doesn't unpack them.
    #[test]
    fn a_real_tiles_lone_direction_bits_leave_its_indices_bare() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        crate::register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Mesh>();
        crate::register_asset_loaders(&mut app);
        let handle: Handle<AdtTile> = app
            .world()
            .resource::<AssetServer>()
            .load("mpq://World/Maps/Northrend/Northrend_29_26.adt");
        // A generous ceiling: a parallel gate run starves the IO pool.
        for _ in 0..15_000 {
            app.update();
            if app.world().resource::<Assets<AdtTile>>().contains(&handle) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let tiles = app.world().resource::<Assets<AdtTile>>();
        let tile = tiles.get(&handle).expect("Northrend_29_26.adt loads");
        assert!(!tile.has_flagged_layers && !tile.has_sliding_layers);

        let mut lone = 0;
        for (chunk, shading) in tile.chunks.iter().zip(&tile.shading) {
            if chunk.layer_flags.get(3) == Some(&0x02) {
                assert!(chunk.layer_textures[3].contains("BT_ColdarraRockF"));
                assert_eq!(shading.color(), shading.layers.map(|i| i as f32));
                lone += 1;
            }
        }
        assert_eq!(lone, 24);

        let images = app.world().resource::<Assets<Image>>();
        let array = images.get(&tile.layer_array).expect("the layer array");
        let depth = array.texture_descriptor.size.depth_or_array_layers as f32;
        for cell in 0..ADT_CELLS_PER_TILE {
            let mesh = tile.take_prebuilt_cell(cell).expect("the cell").mesh;
            let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
                mesh.attribute(Mesh::ATTRIBUTE_COLOR)
            else {
                panic!("cell {cell} has no layer indices");
            };
            let in_array = |lane: &f32| (0.0..depth).contains(lane);
            assert!(colors.iter().flatten().all(in_array), "cell {cell}");
        }
    }

    /// `0x40` alone starts a slide and `0x80` alone puts out the light (`0x7d2ea5`, `0x7d2e10`):
    /// the direction and speed bits by themselves do nothing.
    #[test]
    fn a_tile_knows_its_sliding_and_unlit_layers() {
        let with = |f: u8| ChunkShading {
            flags: [0, 0, f, 0],
            ..default()
        };
        assert!(!with(0x3f).flagged() && !with(0x3f).slides());
        assert!(with(0x40).flagged() && with(0x40).slides());
        assert!(with(0x80).flagged() && !with(0x80).slides());
    }
}
