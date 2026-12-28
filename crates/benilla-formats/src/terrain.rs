//! ADT terrain to per-chunk triangle meshes, in raw WoW world coords (+X north, +Y west, +Z up).
//!
//! Each MCNK is the reference's 145-vertex centre fan: 81 outer corner verts and 64 inner verts at
//! the cell centres, each inner one with its own authored MCVT height, and four triangles per cell
//! fanning from the centre. The arrays keep MCVT's stride-17 order: outer `(r,c)` at `r·17+c`,
//! inner at `r·17+9+c`. A hole (`MCNK+0x3C`) omits a 2×2-cell block's triangles; its verts stay.

use std::io::Cursor;

use crate::Chain;
use anyhow::{Context, Result};
pub use benilla_adt::SoundEmitter;
use benilla_adt::{parse_adt, CombinedAlphaMap, ParsedAdt};
use benilla_wdt::{version::WowVersion, WdtFile, WdtReader};

/// Edge length (texels) of a chunk's combined alpha map (always 64×64 in vanilla).
pub const ALPHA_MAP_SIZE: u32 = 64;

/// Edge length (texels) of a chunk's MCSH shadow map (always 64×64 in vanilla).
pub const SHADOW_MAP_SIZE: u32 = 64;

/// Yards per ADT tile (1/64 of a map edge).
pub const TILE_SIZE: f32 = 533.333_3;
/// Yards per MCNK chunk (16×16 per tile), also the grid the impassable-chunk wall runs on.
pub const CHUNK_SIZE: f32 = TILE_SIZE / 16.0;
/// Yards between adjacent outer-grid vertices; the liquid mesher shares the lattice.
pub(crate) const UNIT_SIZE: f32 = CHUNK_SIZE / 8.0;

/// World (x, y) of Stormwind, from `TaxiNodes.dbc`.
pub const STORMWIND_XY: (f32, f32) = (-8840.56, 489.7);

/// World coordinate of the map's centre on each axis, the f32 the reference shifts a column by
/// (`0x9e2acc`: `17066.666f`).
const HALF_WORLD: f32 = 17066.666;
/// Unit cells per yard along one axis (`0xa4030c`, `0xa3fd6c`: `0.24f`).
const UNITS_PER_YARD: f32 = 0.24;
/// Chunks per yard along one axis, the area and shadow chunk index (`0xa3fd70`: `0.03f`).
const CHUNKS_PER_YARD: f32 = 0.03;
/// Shadow texels per yard along one axis (`0xa3fd74`: `1.92f`).
const SHADOW_TEXELS_PER_YARD: f32 = 1.92;

/// Ground-texture repeats per chunk, one per cell: the reference's fixed 8, not a setting.
pub const TERRAIN_LAYER_TILES: f32 = 8.0;

/// The vertex colour 12340 gives a chunk without MCCV on a vertex-colour map, `0xff7f7f7f`
/// (`0x7c4620`): the shader's neutral, `127/255 × 2 ≈ 1`.
pub const MCCV_NEUTRAL: [u8; 4] = [127, 127, 127, 255];

/// One MCNK as an indexed triangle mesh in raw WoW coords, plus its texturing data.
#[derive(Debug, Clone)]
pub struct ChunkMesh {
    /// Vertex positions in WoW yards, 145 in stride-17 order.
    pub positions: Vec<[f32; 3]>,
    /// Unit normals from MCNR, authored continuous across chunk borders; empty without MCNR.
    pub normals: Vec<[f32; 3]>,
    /// Texture coords, 0..1 across the chunk; the layers scale them by [`TERRAIN_LAYER_TILES`].
    pub uvs: Vec<[f32; 2]>,
    /// MCCV vertex colours as RGBA, one per vertex, on a map whose WDT sets MPHD bit 1; a chunk
    /// there without MCCV is [`MCCV_NEUTRAL`] throughout. Empty on any other map.
    pub vertex_colors: Vec<[u8; 4]>,
    /// Triangle-list indices: four fan triangles per cell, holed blocks omitted.
    pub indices: Vec<u32>,
    /// Low-res hole bitmap (`MCNK+0x3C`): bit `(cellY>>1)·4 + (cellX>>1)` drops that 2×2 block.
    pub holes: u16,
    pub base_texture: Option<String>,
    /// MTEX filenames of the layers (up to 4), layer 0 first.
    pub layer_textures: Vec<String>,
    /// Per-layer MCLY `effectId`, a `GroundEffectTexture.dbc` id (`0xFFFFFFFF` for none).
    pub layer_effect_ids: Vec<u32>,
    /// Per-layer MCLY flag bits 0 to 7 ([`benilla_adt::MclyFlags::motion_and_light`]).
    pub layer_flags: Vec<u8>,
    /// MCLY layer 0's flag `0x400`: the base layer is a reflection cube, not a planar texture.
    pub env_base: bool,
    /// RGBA alpha map (`ALPHA_MAP_SIZE`²), R/G/B for layers 1/2/3; `None` with a single layer.
    pub alpha_map: Option<Vec<u8>>,
    /// The baked MCSH shadow, a byte per texel over `SHADOW_MAP_SIZE`² (255 shadowed, 0 lit).
    pub shadow: Option<Vec<u8>>,
    /// The raw MCSH bitmap the reference's shadow query reads (`0x7a06a0`).
    pub mcsh: Option<Vec<u8>>,
    /// The MHDR byte `0x30` MCSH reduction shift (`0x7a06a0`), clamped to 6.
    pub shadow_shift: u8,
    /// `predominantTexture` (MCNK `0x40`, 2 bits per cell): the layer whose `effectId` picks each
    /// cell's clutter, `k = row*8 + col`.
    pub pred_tex: [u8; 64],
    /// `noEffectDoodad` (MCNK `0x50`, 1 bit per cell): no clutter on that cell. The ADT header's
    /// names for these two grids mislead; `adt_to_tile_mesh` reassembles them.
    pub no_effect_doodad: [bool; 64],
    /// The chunk's `(IndexX, IndexY)` in its tile, which seeds the reference's clutter PRNG.
    pub index_x: u32,
    pub index_y: u32,
    /// The chunk's `AreaTable.dbc` id (MCNK `+0x34`), the zone or subzone underfoot.
    pub area_id: u32,
    /// MCNK flag bit 1 ([`benilla_adt::MCNK_IMPASSABLE`]): an invisible wall over the whole chunk
    /// at every height, where the reference stops a mover.
    pub impassable: bool,
    /// The chunk's liquid surfaces, its MCLQ blocks then its MH2O instances (`0x7c5690`); a river
    /// mouth has a stream and a sea.
    pub liquids: Vec<crate::liquid::LiquidMesh>,
    /// The chunk's liquids as the movement query links them (`0x7c5690`): every MCLQ block in
    /// slot order, then every MH2O instance in layer order, none dropped.
    pub liquid_grids: Vec<ChunkLiquidGrid>,
    /// MCVT as stored: 145 heights over [`Self::base_z`], which the movement query reads raw
    /// (`chunk+0x11c`).
    pub mcvt: Vec<f32>,
    /// The MCNK header's position z (`+0x70`), the heights' base.
    pub base_z: f32,
    /// The MCNK header's flags word (`+0x00`).
    pub flags: u32,
    /// The MDDF unique ids MCRF names for this chunk, in MCRF order.
    pub doodad_refs: Vec<u32>,
    /// The MODF unique ids MCRF names for this chunk, in MCRF order.
    pub wmo_refs: Vec<u32>,
}

/// One chunk liquid as the movement query reads it (`0x7c5690`): an MCLQ block or an MH2O
/// instance, its LiquidType and its heights as the vertex data reads them.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkLiquidGrid {
    /// The LiquidType id: [`crate::mclq_liquid_type`] for MCLQ, the instance's for MH2O.
    pub kind: u32,
    /// The layer's stored height range (`+0x28`, `+0x2c`): the MCLQ block header's (`0x7c5857`) or
    /// the MH2O instance's (`0x7c5a0f`).
    pub min_height: f32,
    pub max_height: f32,
    /// An MCLQ block's tile bytes, eight a row; `None` for an MH2O instance.
    pub cells: Option<[u8; 64]>,
    /// An MH2O instance's first tile column and row and its width and height in tiles.
    pub x_offset: u8,
    pub y_offset: u8,
    pub width: u8,
    pub height: u8,
    /// An MH2O instance's exists bits, row-major over `width`×`height`.
    pub exists: Vec<bool>,
    /// Each vertex's stored height where the vertex format has one, else 0 (`0x8a3200`,
    /// `0x8a3130`): 81 for MCLQ, `(width + 1)·(height + 1)` for MH2O.
    pub heights: Vec<f32>,
}

impl ChunkMesh {
    /// Whether a raw WoW position is in this chunk's MCSH shadow by the reference's 1.92 texel
    /// index (`0x7a06a0`); `None` off the chunk's footprint, and a chunk with no MCSH is lit.
    pub fn mcsh_shadowed_at(&self, wow: [f32; 3]) -> Option<bool> {
        let nw = *self.positions.first()?;
        let south = (nw[0] - wow[0]) / TILE_SIZE * 16.0;
        let east = (nw[1] - wow[1]) / TILE_SIZE * 16.0;
        if !(0.0..=1.0).contains(&south) || !(0.0..=1.0).contains(&east) {
            return None;
        }
        let row = (stored_diff_index(wow[0], SHADOW_TEXELS_PER_YARD) & 0x3f) as u32;
        let col = (stored_diff_index(wow[1], SHADOW_TEXELS_PER_YARD) & 0x3f) as u32;
        Some(self.mcsh_shadowed_bit(row, col))
    }

    /// Whether MCSH texel `(row, col)` is shadowed; a chunk with no MCSH is lit.
    pub fn mcsh_shadowed_texel(&self, row: usize, col: usize) -> bool {
        let Some(shadow) = self.shadow.as_ref() else {
            return false;
        };
        let n = SHADOW_MAP_SIZE as usize;
        shadow
            .get(row.min(n - 1) * n + col.min(n - 1))
            .copied()
            .unwrap_or(0)
            >= 128
    }

    /// Whether the raw MCSH bitmap texel `(row, col)` is shadowed (`0x7a06a0`, `0x7a07d0`-
    /// `0x7a07e8`): the MHDR byte `0x30` shifts the 0x3f-masked index right, and the bit index
    /// walks dense rows of `64 >> shift` bits (`0x7a07c5`-`0x7a07ce`'s byte stride is 0 from
    /// shift 4, where benilla keeps the rows distinct as `0x7b7930` packs them, docs/DEVIATIONS.md
    /// "Bugs in 12340"); no MCSH is lit.
    pub fn mcsh_shadowed_bit(&self, row: u32, col: u32) -> bool {
        let Some(bits) = self.mcsh.as_ref() else {
            return false;
        };
        let shift = self.shadow_shift.min(6);
        let width = (SHADOW_MAP_SIZE >> shift).max(1);
        let row = ((row & 0x3f) >> shift) as usize;
        let col = ((col & 0x3f) >> shift) as usize;
        let bit = row * width as usize + col;
        (bits.get(bit >> 3).copied().unwrap_or(0) >> (bit & 7)) & 1 != 0
    }

    /// The `GroundEffectTexture` id of cell `(row, col)` (`0x7a0530`): the `effectId` of the cell's
    /// `predominantTexture` layer, `None` in a hole or with no effect.
    pub fn ground_effect_at(&self, row: u32, col: u32) -> Option<u32> {
        let (row, col) = (row.min(7), col.min(7));
        if self.holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
            return None;
        }
        let layer = self.pred_tex[(row * 8 + col) as usize] as usize;
        let effect = self.layer_effect_ids.get(layer).copied()?;
        (effect != u32::MAX).then_some(effect)
    }

    /// The terrain height at the raw WoW column `wow` in cell `(row, col)` of the chunk's 8×8
    /// grid: the reference's cell fan (`0x7ad3b0`), its plane evaluated with no range reject;
    /// `None` only in an MCNK hole. A chunk without the 145-vertex grid walks its triangle list.
    pub fn height_at(&self, wow: [f32; 3], row: u32, col: u32) -> Option<f32> {
        if self.positions.len() == 145 {
            let (row, col) = (row.min(7), col.min(7));
            if self.holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
                return None;
            }
            let tl = (row * 17 + col) as usize;
            let (tr, bl, br, ctr) = (tl + 1, tl + 17, tl + 18, (row * 17 + 9 + col) as usize);
            // The cell's two diagonal half-plane tests around its centre (`0x7ad3b0`), in
            // chunk-local yards: `u` south and `v` east of the cell's north-west corner.
            let nw = self.positions[0];
            let u = -(row as f32) * UNIT_SIZE - (wow[0] - nw[0]);
            let v = -(col as f32) * UNIT_SIZE - (wow[1] - nw[1]);
            let fan = usize::from(u <= v) + 2 * usize::from(u + v >= UNIT_SIZE);
            let (a, b) = match fan {
                0 => (tl, bl),
                1 => (tr, tl),
                2 => (bl, br),
                _ => (br, tr),
            };
            let p = |i: usize| self.positions[i];
            return plane_z_at(&[p(ctr), p(a), p(b)], wow[0], wow[1]);
        }
        self.indices.as_chunks::<3>().0.iter().find_map(|t| {
            let tri = [
                *self.positions.get(t[0] as usize)?,
                *self.positions.get(t[1] as usize)?,
                *self.positions.get(t[2] as usize)?,
            ];
            triangle_z_at(&tri, wow[0], wow[1])
        })
    }
}

/// The `z` of `tri` at column `(x, y)`, `None` outside its XY projection or for a vertical face.
/// Shared by the WMO down-ray and the terrain probe, the two legs of the reference's arbitration.
pub fn triangle_z_at(tri: &[[f32; 3]; 3], x: f32, y: f32) -> Option<f32> {
    let (a, b, c) = (tri[0], tri[1], tri[2]);
    let det = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if det.abs() < 1.0e-9 {
        return None; // vertical / degenerate in XY
    }
    let l1 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / det;
    let l2 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / det;
    let l3 = 1.0 - l1 - l2;
    if l1 < 0.0 || l2 < 0.0 || l3 < 0.0 {
        return None;
    }
    Some(l1 * a[2] + l2 * b[2] + l3 * c[2])
}

/// The `z` of the plane through `tri` at column `(x, y)`, with no containment reject; `None` only
/// for a degenerate projection. The reference's cell leg (`0x7ad3b0`) evaluates its fan plane
/// with no range test.
fn plane_z_at(tri: &[[f32; 3]; 3], x: f32, y: f32) -> Option<f32> {
    let (a, b, c) = (tri[0], tri[1], tri[2]);
    let det = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if det.abs() < 1.0e-9 {
        return None;
    }
    let l1 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / det;
    let l2 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / det;
    let l3 = 1.0 - l1 - l2;
    Some(l1 * a[2] + l2 * b[2] + l3 * c[2])
}

/// One axis's scaled index (`0x7c1660`, `0x7a0490`, `0x7a0530`, `0x7a06a0`): the reference
/// computes `(17066.666f - coord) * scale` on the x87 stack at 53-bit precision (f64 here),
/// stores the product to f32, subtracts 0.5 and rounds ties even (`fistp`). `stored_diff`
/// stores the 17066.666 - coord difference to f32 first, as the x axis of `0x7a0490` (`0x7a04a8`)
/// and `0x7a0530` (`0x7a0550`) and the x axis of `0x7a06a0` (`0x7a06c3`, reloaded `0x7a0719`)
/// do; the other axes keep the difference on the stack.
fn scaled_index_with(coord: f32, scale: f32, stored_diff: bool) -> i32 {
    let diff = f64::from(HALF_WORLD) - f64::from(coord);
    let diff = if stored_diff {
        f64::from(diff as f32)
    } else {
        diff
    };
    let product = (diff * f64::from(scale)) as f32;
    (f64::from(product) - 0.5).round_ties_even() as i32
}

/// One axis's scaled index with the x87 difference left on the stack (`0x7c1660`, and the y axis
/// of `0x7a0490`, `0x7a0530`, `0x7a06a0`).
fn scaled_index(coord: f32, scale: f32) -> i32 {
    scaled_index_with(coord, scale, false)
}

/// One axis's scaled index with the 17066.666 - coord difference stored to f32 first.
fn stored_diff_index(coord: f32, scale: f32) -> i32 {
    scaled_index_with(coord, scale, true)
}

/// One axis's 0.24 unit index (`0x7c1660`): chunk of 8 cells along the axis, difference on stack.
fn unit_index(coord: f32) -> i32 {
    scaled_index(coord, UNITS_PER_YARD)
}

/// The 0.24 unit index pair of `0x7a0530`: the x difference is stored to f32 (`0x7a0550`), the y
/// difference stays on the stack (`0x7a058f`).
fn ground_effect_index(wow: [f32; 3]) -> [i32; 2] {
    [
        stored_diff_index(wow[0], UNITS_PER_YARD),
        scaled_index(wow[1], UNITS_PER_YARD),
    ]
}

/// The 0.03 chunk index pair of `0x7a0490` and `0x7a06a0`: the x difference is stored to f32
/// (`0x7a04a8`, `0x7a06c3`), the y difference stays on the stack (`0x7a04ab`, `0x7a0702`).
fn chunk_index(wow: [f32; 3]) -> [i32; 2] {
    [
        stored_diff_index(wow[0], CHUNKS_PER_YARD),
        scaled_index(wow[1], CHUNKS_PER_YARD),
    ]
}

/// The map tile `(tile_x, tile_y)` the reference's terrain leg reads at `wow` (`0x7c1660`):
/// `u >> 7` on each axis of the 0.24 unit index, tile row from x and column from y.
pub fn terrain_tile_of(wow: [f32; 3]) -> (u32, u32) {
    (
        ((unit_index(wow[1]) >> 7) & 0x3f) as u32,
        ((unit_index(wow[0]) >> 7) & 0x3f) as u32,
    )
}

/// The map tile `(tile_x, tile_y)` the reference's ground-effect leg reads at `wow` (`0x7a0530`):
/// `u >> 7` on each axis of the 0.24 unit index, the x difference stored to f32 first.
pub fn ground_effect_tile_of(wow: [f32; 3]) -> (u32, u32) {
    let [ix, iy] = ground_effect_index(wow);
    (((iy >> 7) & 0x3f) as u32, ((ix >> 7) & 0x3f) as u32)
}

/// The map tile `(tile_x, tile_y)` the reference's area and shadow legs read at `wow`
/// (`0x7a0490`, `0x7a06a0`): `u >> 4` on each axis of the 0.03 chunk index.
pub fn chunk_tile_of(wow: [f32; 3]) -> (u32, u32) {
    let [ix, iy] = chunk_index(wow);
    (((iy >> 4) & 0x3f) as u32, ((ix >> 4) & 0x3f) as u32)
}

/// The tile row (along x) and column (along y) of a full tile slice, from its north-west corner.
fn tile_axes(nw: [f32; 3]) -> [i32; 2] {
    let of = |c: f32| -> i32 {
        ((32.0_f64 * 1600.0 / 3.0 - f64::from(c)) / (1600.0_f64 / 3.0)).round_ties_even() as i32
    };
    [of(nw[0]), of(nw[1])]
}

/// The chunk and cell of a full 256-chunk tile a reference lookup names from one scaled index
/// per axis (`0x7c1660`, `0x7a0490`, `0x7a0530`, `0x7a06a0`): tile `u >> tile_shift`, chunk
/// `(u >> chunk_shift) & 0xf`, cell `u & 7`, in MCIN order (row from x, column from y). A column
/// on the slice tile's outer edge whose index lands in a neighbouring tile clamps to this tile's
/// shared edge cell: a one-tile slice holds no neighbour (`0xce48d0` area table); the world
/// queries resolve the reference's tile there. `None` off the tile or without a full tile.
fn tile_chunk(
    chunks: &[ChunkMesh],
    wow: [f32; 3],
    index: [i32; 2],
    tile_shift: u32,
    chunk_shift: u32,
) -> Option<(&ChunkMesh, u32, u32)> {
    if chunks.len() != 256 {
        return None;
    }
    let nw = *chunks[0].positions.first()?;
    // Tile-edge tolerance (tiles) for a snapped f32 vertex a hair past the seam line.
    const EDGE: f64 = 1.0e-4;
    let dx = (f64::from(nw[0]) - f64::from(wow[0])) / f64::from(TILE_SIZE);
    let dy = (f64::from(nw[1]) - f64::from(wow[1])) / f64::from(TILE_SIZE);
    if !(-EDGE..=1.0 + EDGE).contains(&dx) || !(-EDGE..=1.0 + EDGE).contains(&dy) {
        return None;
    }
    let this_tile = tile_axes(nw);
    let derived = [index[0] >> tile_shift, index[1] >> tile_shift];
    let edge = [dx, dy];
    let mut chunk = [
        ((index[0] >> chunk_shift) & 0xf) as u32,
        ((index[1] >> chunk_shift) & 0xf) as u32,
    ];
    let mut cell = [(index[0] & 7) as u32, (index[1] & 7) as u32];
    for axis in 0..2 {
        match derived[axis] - this_tile[axis] {
            0 => {}
            -1 if edge[axis] <= EDGE => {
                chunk[axis] = 0;
                cell[axis] = 0;
            }
            1 if edge[axis] >= 1.0 - EDGE => {
                chunk[axis] = 15;
                cell[axis] = 7;
            }
            _ => return None,
        }
    }
    let index = (chunk[0] * 16 + chunk[1]) as usize;
    chunks.get(index).map(|c| (c, cell[0], cell[1]))
}

/// The chunk and cell of a full tile for the `0x7c1660` 0.24 unit index.
fn tile_cell(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<(&ChunkMesh, u32, u32)> {
    tile_chunk(chunks, wow, [unit_index(wow[0]), unit_index(wow[1])], 7, 3)
}

/// The chunk and cell of a full tile for the `0x7a0530` 0.24 unit index.
fn ground_effect_cell(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<(&ChunkMesh, u32, u32)> {
    tile_chunk(chunks, wow, ground_effect_index(wow), 7, 3)
}

/// The chunk of a full tile for the 0.03 chunk index (`0x7a0490`, `0x7a06a0`): tile `u >> 4`,
/// chunk `u & 0xf`.
fn chunk_cell(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<&ChunkMesh> {
    tile_chunk(chunks, wow, chunk_index(wow), 4, 0).map(|(chunk, _, _)| chunk)
}

/// A chunk and geometric cell of a partial or multi-tile slice covering `wow`, by footprint,
/// tolerant of a snapped vertex a hair past the seam.
fn walk_cell(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<(&ChunkMesh, u32, u32)> {
    const EDGE: f32 = 1.0e-3;
    chunks.iter().find_map(|c| {
        let nw = *c.positions.first()?;
        let south = (nw[0] - wow[0]) / TILE_SIZE * 16.0;
        let east = (nw[1] - wow[1]) / TILE_SIZE * 16.0;
        if !(-EDGE..=1.0 + EDGE).contains(&south) || !(-EDGE..=1.0 + EDGE).contains(&east) {
            return None;
        }
        let row = ((south.clamp(0.0, 1.0) * 8.0) as u32).min(7);
        let col = ((east.clamp(0.0, 1.0) * 8.0) as u32).min(7);
        Some((c, row, col))
    })
}

/// The `AreaTable` id under a raw WoW position, from one tile's chunks; `None` off the tile. A
/// full tile picks the chunk by the reference's 0.03 chunk index (`0x7a0490`).
pub fn area_id_at(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<u32> {
    let chunk = if chunks.len() == 256 {
        chunk_cell(chunks, wow)?
    } else {
        walk_cell(chunks, wow)?.0
    };
    Some(chunk.area_id)
}

/// Whether a raw WoW position is over an impassable MCNK of one tile. `None` off the tile means
/// unknown, never passable: walls are authored right across tile seams.
pub fn impassable_at(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<bool> {
    let chunk = if chunks.len() == 256 {
        tile_cell(chunks, wow)?.0
    } else {
        walk_cell(chunks, wow)?.0
    };
    Some(chunk.impassable)
}

/// The `GroundEffectTexture` id under a raw WoW position, from one tile's chunks (`0x7a0530`: the
/// cell from the 0.24 unit index, `None` in a hole).
pub fn ground_effect_at(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<u32> {
    let (chunk, row, col) = if chunks.len() == 256 {
        ground_effect_cell(chunks, wow)?
    } else {
        walk_cell(chunks, wow)?
    };
    chunk.ground_effect_at(row, col)
}

/// The terrain height under a raw WoW column from one tile's chunks, `None` off the tile or in a
/// hole: the terrain leg of the reference's down-ray arbitration (`0x7c1660`, `0x7ad3b0`).
pub fn terrain_height_at(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<f32> {
    let (chunk, row, col) = if chunks.len() == 256 {
        tile_cell(chunks, wow)?
    } else {
        walk_cell(chunks, wow)?
    };
    chunk.height_at(wow, row, col)
}

/// Whether a raw WoW position is in MCSH shadow, from one tile's chunks; `None` off the tile, never
/// "lit": a doodad straddling tiles is listed in each, and only its origin's tile answers, as the
/// reference's global world-to-chunk lookup does. It picks a map doodad's static shade, 1.0 lit or
/// 0.5 shadowed; the 2.5 lit value belongs to an entity's light node.
pub fn mcsh_shadowed_at(chunks: &[ChunkMesh], wow: [f32; 3]) -> Option<bool> {
    if chunks.len() == 256 {
        let chunk = chunk_cell(chunks, wow)?;
        // `0x7a06a0`: the texel row comes from x and the column from y, each the 1.92 scale
        // index built from the stored f32 difference (`0x7a077c`, `0x7a0794`) and masked to 0x3f.
        let row = (stored_diff_index(wow[0], SHADOW_TEXELS_PER_YARD) & 0x3f) as u32;
        let col = (stored_diff_index(wow[1], SHADOW_TEXELS_PER_YARD) & 0x3f) as u32;
        return Some(chunk.mcsh_shadowed_bit(row, col));
    }
    chunks.iter().find_map(|c| c.mcsh_shadowed_at(wow))
}

/// A placed M2 doodad (tree, bush, prop): which model, and where, in raw WoW world coords.
#[derive(Debug, Clone)]
pub struct Doodad {
    /// MMDX model path (`.mdx`); `load_m2_mesh` normalizes it to `.m2`.
    pub model: String,
    /// Position in WoW world coords (X north, Y west, Z up), converted from MDDF.
    pub position: [f32; 3],
    /// Euler rotation in degrees (X, Y, Z); Y is the heading about the up axis.
    pub rotation: [f32; 3],
    /// Uniform scale (MDDF stores it ×1024).
    pub scale: f32,
    /// MDDF uniqueId, shared by every tile a doodad straddles; the reference dedups by it.
    pub unique_id: u32,
    /// MDDF flags.
    pub flags: u16,
    /// MDDF scale as stored, ×1024: the movement query builds its own matrix from it (`0x7becd0`).
    pub raw_scale: u16,
    /// MDDF position as stored, before the conversion above.
    pub raw_position: [f32; 3],
}

/// A placed WMO (building): which model, and where, in raw WoW world coords.
#[derive(Debug, Clone)]
pub struct WmoInstance {
    /// MWMO root path (`.wmo`); `load_wmo` loads its group files too.
    pub model: String,
    /// Position in WoW world coords (X north, Y west, Z up), converted from MODF.
    pub position: [f32; 3],
    /// Euler rotation in degrees (X, Y, Z); Y is the heading about the up axis.
    pub rotation: [f32; 3],
    /// MODF uniqueId, the same in every tile a building straddles, deduped by it.
    pub unique_id: u32,
    /// MODF doodad-set index: the set shown beside the always-on set 0.
    pub doodad_set: u16,
    /// MODF name-set index, the placement's `WMOAreaTable.NameSetID`.
    pub name_set: u16,
    /// MODF flags.
    pub flags: u16,
    /// MODF position as stored, before the conversion above.
    pub raw_position: [f32; 3],
}

/// One ADT tile: its chunk meshes, placed doodads and buildings.
#[derive(Debug, Clone)]
pub struct TileMesh {
    pub chunks: Vec<ChunkMesh>,
    pub doodads: Vec<Doodad>,
    pub wmos: Vec<WmoInstance>,
    /// MFBO: nine ceiling heights, then nine floor heights, which the movement query's flight
    /// bounds read (`tile+0xb0`); `None` without the chunk.
    pub flight_bounds: Option<[[i16; 9]; 2]>,
    /// The chunks' MCSE sounds, chunk by chunk (`0x7c6060`).
    pub sound_emitters: Vec<SoundEmitter>,
}

impl TileMesh {
    pub fn vertex_count(&self) -> usize {
        self.chunks.iter().map(|c| c.positions.len()).sum()
    }
}

/// Snap an X/Y world coordinate to the global vertex lattice (`MAP_CENTER − n·UNIT_SIZE`): each
/// MCNK's `f32` corner is off by a millimetre or two, which cracks and z-fights shared edges.
pub(crate) fn snap_to_lattice(coord: f32) -> f32 {
    let map_center = 32.0_f64 * 1600.0 / 3.0; // 64-tile map; TILE_SIZE = 1600/3 yd
    let unit = (1600.0_f64 / 3.0) / 128.0; // 128 vertex-units per tile edge
    let idx = ((map_center - f64::from(coord)) / unit).round();
    (map_center - idx * unit) as f32
}

/// What a tile's liquid reads beyond the ADT: the `LiquidType` rows and the map's id, by its
/// directory, for the MCLQ type rule (`0x7c5690`).
#[derive(Debug, Clone, Default)]
pub struct TerrainLiquid {
    pub types: crate::LiquidTypes,
    /// `Map.dbc` directory, lowercased, to map id.
    map_ids: std::collections::HashMap<String, u32>,
}

impl TerrainLiquid {
    /// Read `LiquidType`, `LiquidMaterial` and `Map` off the chain.
    pub fn load(chain: &Chain) -> Result<Self> {
        let types = crate::load_liquid_types(chain)?;
        let map_ids = crate::maps::map_directories(chain)?
            .into_iter()
            .map(|(id, dir)| (dir.to_ascii_lowercase(), id))
            .collect();
        Ok(TerrainLiquid { types, map_ids })
    }

    /// The table with explicit types and no maps, for tests without an install.
    pub fn from_types(types: crate::LiquidTypes) -> Self {
        TerrainLiquid {
            types,
            map_ids: Default::default(),
        }
    }

    /// The map id of the directory `map` ("Expansion01"), any case; 0 where unknown.
    pub fn map_id(&self, map: &str) -> u32 {
        self.map_ids
            .get(&map.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
    }
}

/// Build per-chunk meshes from one monolithic ADT file's bytes on map `map_id`.
/// `big_alpha` is the map WDT's [`WdtFile::big_alpha`]: uncompressed alpha layers are 8-bit.
/// `vertex_colors` is its [`WdtFile::vertex_colors`]: the chunks carry their MCCV colours.
pub fn adt_to_tile_mesh(
    adt_bytes: &[u8],
    liquid: &TerrainLiquid,
    map_id: u32,
    big_alpha: bool,
    vertex_colors: bool,
) -> Result<TileMesh> {
    let mut cursor = Cursor::new(adt_bytes);
    let parsed = parse_adt(&mut cursor).map_err(|e| anyhow::anyhow!("parsing ADT: {e}"))?;
    let ParsedAdt::Root(root) = parsed;

    let mut chunks = Vec::new();
    for mcnk in &root.mcnk_chunks {
        let Some(mcvt) = &mcnk.heights else {
            continue; // no MCVT height data for this chunk
        };
        if mcvt.heights.len() < 145 {
            continue;
        }
        // The header's `position` is already WoW `[X north, Y west, Z up]`.
        let [wx, wy, wz] = mcnk.header.position;

        // MCNR is one normal per MCVT vertex, disk bytes already WoW `[X, Y, Z]`; `to_normalized`
        // returns `[b0, b2, b1]`, which the destructure below undoes.
        let mcnr = mcnk.normals.as_ref().filter(|n| n.normals.len() >= 145);

        // Each row's 9 outer verts, then its 8 inner ones half a cell in, horizontally only; the
        // last row has no inner verts.
        let mut positions = Vec::with_capacity(145);
        let mut normals = Vec::with_capacity(if mcnr.is_some() { 145 } else { 0 });
        let mut uvs = Vec::with_capacity(145);
        // MCCV is in MCVT order, as the vertices are laid out here.
        let vertex_colors: Vec<[u8; 4]> = match (vertex_colors, &mcnk.vertex_colors) {
            (false, _) => Vec::new(),
            (true, Some(mccv)) => (0..145)
                .map(|i| mccv.rgba(i).unwrap_or(MCCV_NEUTRAL))
                .collect(),
            (true, None) => vec![MCCV_NEUTRAL; 145],
        };
        for row in 0..9u32 {
            for col in 0..9u32 {
                let idx = (row * 17 + col) as usize;
                let h = mcvt.heights[idx];
                positions.push([
                    // X/Y snap so shared edge verts coincide; Z stays the MCVT height.
                    snap_to_lattice(wx - row as f32 * UNIT_SIZE), // WoW X (north): rows step south
                    snap_to_lattice(wy - col as f32 * UNIT_SIZE), // WoW Y (west): columns step east
                    wz + h,                                       // WoW Z (up): height over base
                ]);
                if let Some(mcnr) = mcnr {
                    let [x, z, y] = mcnr.normals[idx].to_normalized();
                    normals.push([x, y, z]);
                }
                uvs.push([col as f32 / 8.0, row as f32 / 8.0]);
            }
            if row < 8 {
                for col in 0..8u32 {
                    let idx = (row * 17 + 9 + col) as usize;
                    let h = mcvt.heights[idx];
                    // Not snapped: no other chunk shares an inner vert.
                    positions.push([
                        wx - (row as f32 * UNIT_SIZE + UNIT_SIZE / 2.0),
                        wy - (col as f32 * UNIT_SIZE + UNIT_SIZE / 2.0),
                        wz + h,
                    ]);
                    if let Some(mcnr) = mcnr {
                        let [x, z, y] = mcnr.normals[idx].to_normalized();
                        normals.push([x, y, z]);
                    }
                    uvs.push([(col as f32 + 0.5) / 8.0, (row as f32 + 0.5) / 8.0]);
                }
            }
        }

        // Four fan triangles per cell, CCW from above (front face up in Bevy under the det +1
        // transform); a set hole bit drops its 2×2 block, and 1.12 has no high-res holes.
        let holes = mcnk.header.holes_low_res;
        let mut indices = Vec::with_capacity(8 * 8 * 12);
        for row in 0..8u32 {
            for col in 0..8u32 {
                if holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
                    continue;
                }
                let tl = row * 17 + col;
                let tr = tl + 1;
                let bl = tl + 17;
                let br = bl + 1;
                let ctr = row * 17 + 9 + col;
                indices.extend_from_slice(&[
                    ctr, tl, bl, // west fan
                    ctr, bl, br, // south fan
                    ctr, br, tr, // east fan
                    ctr, tr, tl, // north fan
                ]);
            }
        }

        // Name, effect id and flags together, so the vecs stay aligned when a layer is dropped.
        let layers: Vec<(String, u32, u8)> = mcnk
            .layers
            .as_ref()
            .map(|mcly| {
                mcly.layers
                    .iter()
                    .filter_map(|layer| {
                        root.textures
                            .get(layer.texture_id as usize)
                            .cloned()
                            .map(|t| (t, layer.effect_id, layer.flags.motion_and_light()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let layer_textures: Vec<String> = layers.iter().map(|(t, ..)| t.clone()).collect();
        let layer_effect_ids: Vec<u32> = layers.iter().map(|(_, e, _)| *e).collect();
        let layer_flags: Vec<u8> = layers.iter().map(|(.., f)| *f).collect();
        let base_texture = layer_textures.first().cloned();
        let env_base = mcnk
            .layers
            .as_ref()
            .and_then(|mcly| mcly.layers.first())
            .is_some_and(|l| {
                l.flags.cube_reflection() && root.textures.get(l.texture_id as usize).is_some()
            });

        // Layers 1..3 into one RGBA map: 8-bit on a big-alpha map, else 4-bit; the last row and
        // column duplicated unless the chunk sets `0x8000` (`0x7b8e20`).
        let fix_alpha = mcnk.header.flags & 0x8000 == 0;
        let alpha_map = (layer_textures.len() > 1).then(|| {
            CombinedAlphaMap::new(mcnk, big_alpha, fix_alpha)
                .as_slice()
                .to_vec()
        });

        // `0x7a06a0`: the header's byte `0x30` lowers the MCSH resolution; a full 64×64 texel
        // reads the reduced texel at `(x >> shift, y >> shift)` in its packed row-major bits.
        let shadow_shift = root.shadow_shift.min(6);
        let shadow_size = (SHADOW_MAP_SIZE as usize >> shadow_shift).max(1);
        let shadow = mcnk.shadow.as_ref().map(|sh| {
            shadow_texels(
                |x, y| {
                    let bit = y * shadow_size + x;
                    let byte = sh.shadow_map.get(bit >> 3).copied().unwrap_or(0);
                    (byte >> (bit & 7)) & 1 != 0
                },
                fix_alpha,
                shadow_shift,
            )
        });
        let mcsh = mcnk.shadow.as_ref().map(|sh| sh.shadow_map.clone());

        // predominantTexture (`0x40..0x4F`) is the header's `pred_tex` then `no_effect_doodad`,
        // and noEffectDoodad (`0x50..0x57`) its `unknown_8bytes`: 2 and 1 bits per cell, LSB first.
        let h = &mcnk.header;
        let mut pt16 = [0u8; 16];
        pt16[..8].copy_from_slice(&h.pred_tex);
        pt16[8..].copy_from_slice(&h.no_effect_doodad);
        let ned8 = h.unknown_8bytes;
        let mut pred_tex = [0u8; 64];
        let mut no_effect_doodad = [false; 64];
        for k in 0..64 {
            pred_tex[k] = (pt16[k / 4] >> (2 * (k % 4))) & 0x3;
            no_effect_doodad[k] = (ned8[k / 8] >> (k % 8)) & 0x1 == 1;
        }

        let types = &liquid.types;
        let mclq = mcnk.liquids.iter().filter_map(|b| {
            let ty = crate::liquid::mclq_liquid_type(b.slot, map_id);
            crate::liquid::build_mclq_mesh(b, h.position, ty, types)
        });
        let mh2o = root
            .mh2o_instances(h.index_x, h.index_y)
            .iter()
            .filter_map(|i| crate::liquid::build_mh2o_mesh(i, h.position, types));
        let liquids: Vec<_> = mclq.chain(mh2o).collect();
        let liquid_grids = mcnk
            .liquids
            .iter()
            .map(|b| {
                let kind = crate::liquid::mclq_liquid_type(b.slot, map_id);
                // `0x8a3200`: a height only under a LiquidMaterial vertex format with one.
                let has = types
                    .get(kind)
                    .and_then(|r| r.vertex_format)
                    .is_some_and(|f| f.has_height());
                ChunkLiquidGrid {
                    kind,
                    min_height: b.min_height,
                    max_height: b.max_height,
                    cells: Some(b.tile_flags),
                    x_offset: 0,
                    y_offset: 0,
                    width: 8,
                    height: 8,
                    exists: Vec::new(),
                    heights: b
                        .vertices
                        .iter()
                        .map(|v| if has { v.height } else { 0.0 })
                        .collect(),
                }
            })
            .chain(
                root.mh2o_instances(h.index_x, h.index_y)
                    .iter()
                    .map(|i| ChunkLiquidGrid {
                        kind: u32::from(i.liquid_type),
                        min_height: i.min_height,
                        max_height: i.max_height,
                        cells: None,
                        x_offset: i.x_offset,
                        y_offset: i.y_offset,
                        width: i.width,
                        height: i.height,
                        exists: i.exists.clone(),
                        heights: (0..i.vertex_count()).map(|k| i.height_at(k)).collect(),
                    }),
            )
            .collect();

        chunks.push(ChunkMesh {
            positions,
            normals,
            uvs,
            vertex_colors,
            indices,
            holes,
            base_texture,
            layer_textures,
            layer_effect_ids,
            layer_flags,
            env_base,
            alpha_map,
            shadow,
            mcsh,
            shadow_shift,
            pred_tex,
            no_effect_doodad,
            index_x: h.index_x,
            index_y: h.index_y,
            area_id: h.area_id,
            impassable: h.impassable(),
            liquids,
            liquid_grids,
            mcvt: mcvt.heights[..145].to_vec(),
            base_z: wz,
            flags: h.flags,
            doodad_refs: mcnk
                .refs
                .iter()
                .take(h.doodad_refs as usize)
                .filter_map(|&i| root.doodad_placements.get(i as usize))
                .map(|d| d.unique_id)
                .collect(),
            wmo_refs: mcnk
                .refs
                .iter()
                .skip(h.doodad_refs as usize)
                .filter_map(|&i| root.wmo_placements.get(i as usize))
                .map(|w| w.unique_id)
                .collect(),
        });
    }

    if chunks.is_empty() {
        anyhow::bail!("ADT produced no terrain chunks (no MCVT height data?)");
    }

    // MDDF positions are corner-origin: X = 32·TILE − mddf.z, Y = 32·TILE − mddf.x, Z = mddf.y.
    const MAP_CENTER: f32 = 32.0 * TILE_SIZE;
    let doodads = root
        .doodad_placements
        .iter()
        .filter_map(|d| {
            let model = root.models.get(d.name_id as usize)?.clone();
            Some(Doodad {
                model,
                position: [
                    MAP_CENTER - d.position[2],
                    MAP_CENTER - d.position[0],
                    d.position[1],
                ],
                rotation: d.rotation,
                scale: d.scale as f32 / 1024.0,
                unique_id: d.unique_id,
                flags: d.flags,
                raw_scale: d.scale,
                raw_position: d.position,
            })
        })
        .collect();

    let wmos = static_wmos(&root.wmos, &root.wmo_placements);

    let sound_emitters = root.mcnk_chunks.iter().flat_map(|c| &c.emitters);

    Ok(TileMesh {
        chunks,
        doodads,
        wmos,
        sound_emitters: sound_emitters.copied().collect(),
        flight_bounds: root.flight_bounds,
    })
}

/// MODF flag `0x1`: a destructible building's placement, drawn by its GameObject instead.
const MODF_DESTROYABLE: u16 = 0x1;

/// The tile's static WMOs, MODF positions converted as MDDF's. A destroyable placement is never
/// built as a map object (`0x7c6150`): its destructible GameObject draws the building in every
/// damage state, and a static copy would stand intact over the broken models.
fn static_wmos(names: &[String], placements: &[benilla_adt::WmoPlacement]) -> Vec<WmoInstance> {
    const MAP_CENTER: f32 = 32.0 * TILE_SIZE;
    placements
        .iter()
        .filter(|w| w.flags & MODF_DESTROYABLE == 0)
        .filter_map(|w| {
            let model = names.get(w.name_id as usize)?.clone();
            Some(WmoInstance {
                model,
                position: [
                    MAP_CENTER - w.position[2],
                    MAP_CENTER - w.position[0],
                    w.position[1],
                ],
                rotation: w.rotation,
                unique_id: w.unique_id,
                doodad_set: w.doodad_set,
                name_set: w.name_set,
                flags: w.flags,
                raw_position: w.position,
            })
        })
        .collect()
}

/// Read a map's WDT from the chain and parse it (vanilla/Classic layout).
fn read_wdt(chain: &mut Chain, map: &str) -> Result<WdtFile> {
    let path = format!("World\\Maps\\{map}\\{map}.wdt");
    let bytes = chain
        .read_file(&path)
        .with_context(|| format!("reading {path}"))?;
    WdtReader::new(Cursor::new(bytes), WowVersion::Classic)
        .read()
        .map_err(|e| anyhow::anyhow!("parsing WDT {path}: {e}"))
}

fn tile_exists(wdt: &WdtFile, x: u32, y: u32) -> bool {
    wdt.get_tile(x as usize, y as usize)
        .is_some_and(|t| t.has_adt)
}

/// The existing ADT tile at a world (x, y) on `map`, else the first one spiralling out 4 tiles.
pub fn find_tile_near(
    chain: &mut Chain,
    map: &str,
    world_x: f32,
    world_y: f32,
) -> Result<(u32, u32)> {
    let wdt = read_wdt(chain, map)?;
    let (tx, ty) = benilla_wdt::world_to_tile(world_x, world_y);
    if tile_exists(&wdt, tx, ty) {
        return Ok((tx, ty));
    }
    for r in 1..=4i32 {
        for dy in -r..=r {
            for dx in -r..=r {
                let (nx, ny) = (tx as i32 + dx, ty as i32 + dy);
                if (0..64).contains(&nx)
                    && (0..64).contains(&ny)
                    && tile_exists(&wdt, nx as u32, ny as u32)
                {
                    return Ok((nx as u32, ny as u32));
                }
            }
        }
    }
    anyhow::bail!("no existing ADT tile near world ({world_x}, {world_y}) on map {map}")
}

/// A map's tile index (its WDT), parsed once for streaming.
pub struct MapTiles {
    map: String,
    wdt: WdtFile,
}

impl MapTiles {
    /// Parse the map's WDT from the chain.
    pub fn load(chain: &mut Chain, map: &str) -> Result<Self> {
        let wdt = read_wdt(chain, map)?;
        Ok(Self {
            map: map.to_string(),
            wdt,
        })
    }

    /// The map name (for `load_tile_mesh`).
    pub fn map(&self) -> &str {
        &self.map
    }

    /// The tile `(x, y)` containing a world `(x, y)`.
    pub fn tile_at(&self, world_x: f32, world_y: f32) -> (u32, u32) {
        benilla_wdt::world_to_tile(world_x, world_y)
    }

    /// Every existing ADT tile within `radius` tiles of a world `(x, y)`, nearest first.
    pub fn existing_in_radius(&self, world_x: f32, world_y: f32, radius: u32) -> Vec<(u32, u32)> {
        let (cx, cy) = benilla_wdt::world_to_tile(world_x, world_y);
        let r = radius as i32;
        let mut out: Vec<(i32, (u32, u32))> = Vec::new();
        for dy in -r..=r {
            for dx in -r..=r {
                let (tx, ty) = (cx as i32 + dx, cy as i32 + dy);
                if (0..64).contains(&tx)
                    && (0..64).contains(&ty)
                    && tile_exists(&self.wdt, tx as u32, ty as u32)
                {
                    out.push((dx * dx + dy * dy, (tx as u32, ty as u32)));
                }
            }
        }
        out.sort_by_key(|(d, _)| *d);
        out.into_iter().map(|(_, t)| t).collect()
    }
}

/// Read and mesh one ADT tile from the chain.
pub fn load_tile_mesh(chain: &mut Chain, map: &str, tile_x: u32, tile_y: u32) -> Result<TileMesh> {
    let liquid = TerrainLiquid::load(chain)?;
    load_tile_mesh_with(chain, &liquid, map, tile_x, tile_y)
}

/// [`load_tile_mesh`] with the liquid tables already read.
pub fn load_tile_mesh_with(
    chain: &mut Chain,
    liquid: &TerrainLiquid,
    map: &str,
    tile_x: u32,
    tile_y: u32,
) -> Result<TileMesh> {
    let wdt = read_wdt(chain, map)?;
    let path = format!("World\\Maps\\{map}\\{map}_{tile_x}_{tile_y}.adt");
    let bytes = chain
        .read_file(&path)
        .with_context(|| format!("reading {path}"))?;
    adt_to_tile_mesh(
        &bytes,
        liquid,
        liquid.map_id(map),
        wdt.big_alpha(),
        wdt.vertex_colors(),
    )
}

/// Load every existing ADT tile within `radius` tiles of the world (x, y) on `map`.
pub fn load_tiles_around(
    chain: &mut Chain,
    map: &str,
    world_x: f32,
    world_y: f32,
    radius: u32,
) -> Result<Vec<((u32, u32), TileMesh)>> {
    let wdt = read_wdt(chain, map)?;
    let liquid = TerrainLiquid::load(chain)?;
    let (cx, cy) = benilla_wdt::world_to_tile(world_x, world_y);
    let r = radius as i32;

    let mut out = Vec::new();
    for dy in -r..=r {
        for dx in -r..=r {
            let (tx, ty) = (cx as i32 + dx, cy as i32 + dy);
            if !(0..64).contains(&tx) || !(0..64).contains(&ty) {
                continue;
            }
            let (tx, ty) = (tx as u32, ty as u32);
            if !tile_exists(&wdt, tx, ty) {
                continue;
            }
            // An unparseable tile is skipped, not fatal.
            if let Ok(mesh) = load_tile_mesh_with(chain, &liquid, map, tx, ty) {
                out.push(((tx, ty), mesh));
            }
        }
    }

    if out.is_empty() {
        anyhow::bail!("no loadable tiles within {radius} of world ({world_x}, {world_y}) on {map}");
    }
    Ok(out)
}

/// An MCSH map as a byte per texel (255 shadowed). Without `0x8000` (`fix`) the last row and
/// column repeat the one before, as the unfixed unpack does at both mips (`0x7b85a0`,
/// `0x7b8620`, through `0x7b84a0`); a `0x8000` chunk keeps its own last texel. A reduced map
/// (`0x7a06a0`'s header byte `0x30`, `shift`) has `64 >> shift` texels a row.
/// `0x7a07c5`-`0x7a07ce`'s byte row stride `8 >> shift` is zero from shift 4 (every row reads
/// row 0), while the expansion `0x7b7930` packs `64 >> shift` texels a row; benilla keeps the
/// rows distinct (docs/DEVIATIONS.md, "Bugs in 12340").
fn shadow_texels(shadowed: impl Fn(usize, usize) -> bool, fix: bool, shift: u8) -> Vec<u8> {
    let n = SHADOW_MAP_SIZE as usize;
    let size = (n >> shift).max(1);
    let mut out = vec![0u8; n * n];
    for y in 0..n {
        for x in 0..n {
            let (rx, ry) = (x >> shift, y >> shift);
            let (sx, sy) = if fix {
                (
                    rx.min(size.saturating_sub(2)),
                    ry.min(size.saturating_sub(2)),
                )
            } else {
                (rx.min(size - 1), ry.min(size - 1))
            };
            if shadowed(sx, sy) {
                out[y * n + x] = 255;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A destroyable MODF placement (flag `0x1`, the Isle of Conquest gates and the Wintergrasp
    /// walls) builds no static WMO; every other placement does, at the MDDF transform.
    #[test]
    fn a_destroyable_placement_builds_no_static_wmo() {
        let place = |name_id, flags, unique_id| benilla_adt::WmoPlacement {
            name_id,
            unique_id,
            position: [100.0, 50.0, 200.0],
            rotation: [0.0, 90.0, 0.0],
            extents: [[0.0; 3]; 2],
            flags,
            doodad_set: 0,
            name_set: 0,
        };
        let names = vec!["gate.wmo".to_string(), "keep.wmo".to_string()];
        let wmos = static_wmos(
            &names,
            &[
                place(0, 0x1, 7),
                place(1, 0x0, 8),
                place(1, 0x8, 9),
                place(5, 0, 10),
            ],
        );
        let ids: Vec<u32> = wmos.iter().map(|w| w.unique_id).collect();
        assert_eq!(
            ids,
            [8, 9],
            "the destroyable gate and the unnamed placement build nothing"
        );
        let centre = 32.0 * TILE_SIZE;
        assert_eq!(wmos[0].model, "keep.wmo");
        assert_eq!(wmos[0].position, [centre - 200.0, centre - 100.0, 50.0]);
    }

    /// An unfixed chunk's shadow repeats texel 62 into row and column 63; a `0x8000` chunk keeps
    /// its own 63.
    #[test]
    fn an_unfixed_shadow_repeats_its_last_row_and_column() {
        let n = SHADOW_MAP_SIZE as usize;
        // Shadowed exactly on row 62 and column 62; texel 63 is lit in the source.
        let lines = |x: usize, y: usize| x == 62 || y == 62;
        let fixed = shadow_texels(lines, true, 0);
        let raw = shadow_texels(lines, false, 0);
        for i in 0..n {
            assert_eq!(
                fixed[63 * n + i],
                255,
                "row 63 repeats row 62 at column {i}"
            );
            assert_eq!(
                fixed[i * n + 63],
                255,
                "column 63 repeats column 62 at row {i}"
            );
        }
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                assert_eq!(
                    fixed[y * n + x],
                    raw[y * n + x],
                    "texel ({x}, {y}) untouched"
                );
            }
        }
        assert_eq!(raw[63 * n + 63], 0, "a 0x8000 chunk keeps its own texel 63");
        assert_eq!(raw[63 * n + 10], 0, "and its own row 63");
    }

    /// `0x7a06a0` + the header byte `0x30`: a map reduced by one reads its 32×32 bitmap at
    /// `(x >> 1, y >> 1)`, so reduced texel (5, 7) shadows full texels x 10..=11, y 14..=15.
    #[test]
    fn a_reduced_shadow_map_reads_the_shifted_texel() {
        let n = SHADOW_MAP_SIZE as usize;
        let reduced = shadow_texels(|x, y| x == 5 && y == 7, true, 1);
        for y in 0..n {
            for x in 0..n {
                let want = (10..=11).contains(&x) && (14..=15).contains(&y);
                assert_eq!(reduced[y * n + x] == 255, want, "reduced texel ({x}, {y})");
            }
        }
    }

    /// A chunk with only `positions` and `indices` set.
    fn chunk(positions: Vec<[f32; 3]>, indices: Vec<u32>) -> ChunkMesh {
        ChunkMesh {
            positions,
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices,
            holes: 0,
            base_texture: None,
            layer_textures: Vec::new(),
            layer_effect_ids: Vec::new(),
            layer_flags: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x: 0,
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

    #[test]
    fn height_at_interpolates_inside_and_misses_holes_and_off_footprint() {
        // The north half is one quad rising to z=10 at the middle; the south half is a hole.
        let nw = [0.0, 0.0, 0.0];
        let mid_x = nw[0] - CHUNK_SIZE * 0.5; // half a chunk south
        let far_x = nw[0] - CHUNK_SIZE; // the chunk's south edge
        let far_y = nw[1] - CHUNK_SIZE; // the chunk's east edge
        let positions = vec![
            nw,                   // 0: NW
            [nw[0], far_y, 0.0],  // 1: NE
            [mid_x, nw[1], 10.0], // 2: mid-W (ridge)
            [mid_x, far_y, 10.0], // 3: mid-E (ridge)
            [far_x, nw[1], 0.0],  // 4: SW
            [far_x, far_y, 0.0],  // 5: SE
        ];
        let indices = vec![0, 1, 2, 1, 3, 2];
        let c = chunk(positions, indices);

        // A column in the meshed north half interpolates up the ridge.
        let quarter_x = nw[0] - CHUNK_SIZE * 0.25;
        let z = c
            .height_at([quarter_x, nw[1] - CHUNK_SIZE * 0.5, 0.0], 0, 0)
            .unwrap();
        assert!((z - 5.0).abs() < 0.01, "ridge midpoint ≈ 5, got {z}");
        // A column over the hole has no surface.
        assert_eq!(
            c.height_at([far_x + 1.0, nw[1] - CHUNK_SIZE * 0.5, 0.0], 0, 0),
            None
        );
        // A column past the chunk's east edge is off the footprint entirely.
        assert_eq!(c.height_at([quarter_x, far_y - 5.0, 0.0], 0, 0), None);
    }

    /// 20 of the 43 shipped WDTs author no ADT tiles: their global WMO is the whole map.
    #[test]
    fn real_wdts_split_into_adt_maps_and_wmo_only_maps() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");

        let jail = read_wdt(&mut chain, "StormwindJail").expect("StormwindJail.wdt");
        let g = jail
            .global_wmo()
            .expect("the Stockade is one WMO, no terrain");
        assert_eq!(
            g.model.to_ascii_lowercase(),
            "world\\wmo\\dungeon\\az_stormwindprisons\\stormwindjail.wmo"
        );
        assert_eq!(g.position, [0.0, 0.0, 0.0]);
        assert_eq!(g.rotation, [0.0, 0.0, 0.0]);
        assert!(
            (0..64).all(|y| (0..64).all(|x| !tile_exists(&jail, x, y))),
            "a WMO-only map authors no ADT tiles at all"
        );

        // Deadmines, the control, ships real terrain and no global WMO.
        let deadmines = read_wdt(&mut chain, "DeadminesInstance").expect("DeadminesInstance.wdt");
        assert!(deadmines.global_wmo().is_none());
        let tiles = (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| tile_exists(&deadmines, x, y))
            .count();
        assert_eq!(tiles, 36, "Deadmines ships 36 ADT tiles");

        // Dire Maul is the only shipped map placed at a heading, 180° about the origin.
        let dm = read_wdt(&mut chain, "DireMaul").expect("DireMaul.wdt");
        assert_eq!(
            dm.global_wmo().expect("WMO-only").rotation,
            [0.0, 180.0, 0.0]
        );
    }

    /// Northrend's WDT sets MPHD bit 1 and the old continents' do not; its chunks hand their MCCV
    /// through in MCVT order, and the same tile meshed as a colourless map carries none.
    #[test]
    fn northrend_chunks_carry_their_mccv() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        assert!(read_wdt(&mut chain, "Northrend").unwrap().vertex_colors());
        assert!(!read_wdt(&mut chain, "Azeroth").unwrap().vertex_colors());

        let bytes = chain
            .read_file("World\\Maps\\Northrend\\Northrend_34_20.adt")
            .unwrap();
        let ParsedAdt::Root(root) = parse_adt(&mut Cursor::new(&bytes[..])).unwrap();
        let liquid = TerrainLiquid::load(&chain).unwrap();
        let tile =
            adt_to_tile_mesh(&bytes, &liquid, liquid.map_id("Northrend"), true, true).unwrap();
        let mut darkened = 0;
        for chunk in &tile.chunks {
            assert_eq!(chunk.vertex_colors.len(), chunk.positions.len());
            let mcnk = root
                .mcnk_chunks
                .iter()
                .find(|c| (c.header.index_x, c.header.index_y) == (chunk.index_x, chunk.index_y))
                .unwrap();
            match &mcnk.vertex_colors {
                Some(mccv) => {
                    assert_eq!(
                        chunk.vertex_colors[17],
                        mccv.rgba(17).unwrap(),
                        "MCVT order"
                    );
                    darkened += chunk.vertex_colors.iter().filter(|c| c[0] < 127).count();
                }
                None => assert!(chunk.vertex_colors.iter().all(|&c| c == MCCV_NEUTRAL)),
            }
        }
        assert!(darkened > 0, "Garm's tile paints some ground below neutral");

        let plain =
            adt_to_tile_mesh(&bytes, &liquid, liquid.map_id("Northrend"), true, false).unwrap();
        assert!(plain.chunks.iter().all(|c| c.vertex_colors.is_empty()));
    }

    /// Northrend's WDT sets big alpha and the old continents' do not; there a raw layer is 64×64
    /// bytes, decoded verbatim with no last row and column fix-up, as its chunks set `0x8000`.
    #[test]
    fn northrend_raw_alpha_layers_decode_as_8_bit() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        assert!(read_wdt(&mut chain, "Northrend").unwrap().big_alpha());
        assert!(!read_wdt(&mut chain, "Azeroth").unwrap().big_alpha());

        let bytes = chain
            .read_file("World\\Maps\\Northrend\\Northrend_36_18.adt")
            .unwrap();
        let ParsedAdt::Root(root) = parse_adt(&mut Cursor::new(&bytes[..])).unwrap();
        // A chunk whose layer 1 is stored raw: its 4096 MCAL bytes are the expected R channel.
        let (want, ix, iy) = root
            .mcnk_chunks
            .iter()
            .find_map(|c| {
                let layer = c.layers.as_ref()?.layers.get(1)?;
                let mcal = c.alpha.as_ref()?;
                let at = layer.offset_in_mcal as usize;
                (!layer.flags.alpha_map_compressed() && c.header.flags & 0x8000 != 0)
                    .then(|| mcal.data.get(at..at + 4096))
                    .flatten()
                    .map(|raw| (raw.to_vec(), c.header.index_x, c.header.index_y))
            })
            .expect("a raw 8-bit layer in Northrend_36_18");
        let liquid = TerrainLiquid::load(&chain).unwrap();
        let tile =
            adt_to_tile_mesh(&bytes, &liquid, liquid.map_id("Northrend"), true, true).unwrap();
        let chunk = tile
            .chunks
            .iter()
            .find(|c| (c.index_x, c.index_y) == (ix, iy))
            .unwrap();
        let alpha = chunk.alpha_map.as_ref().unwrap();
        let got: Vec<u8> = alpha.as_chunks::<4>().0.iter().map(|px| px[0]).collect();
        assert_eq!(got, want);
    }

    /// A Storm Peaks frozen lake's chunks carry a reflection base layer; Elwynn's carry none.
    #[test]
    fn frozen_lakes_carry_a_reflection_base_layer() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let lake = load_tile_mesh(&mut chain, "Northrend", 37, 18).expect("Northrend_37_18.adt");
        assert!(lake.chunks.iter().any(|c| c.env_base));
        let elwynn = load_tile_mesh(&mut chain, "Azeroth", 32, 48).expect("Azeroth_32_48.adt");
        assert!(!elwynn.chunks.iter().any(|c| c.env_base));
    }

    /// Lava, slime and an energy rift with their MCLY flags as the files have them, one entry a
    /// layer: `0xc1` slides north-east and `0xee` west, both unlit, `0x80` is unlit alone.
    #[test]
    fn flowing_and_glowing_layers_carry_their_flags() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        for (map, (tx, ty), at, layer, texture, flags) in [
            (
                "Expansion01",
                (28, 39),
                (14, 13),
                2,
                "ShadowOutlandLava01",
                0xc1,
            ),
            (
                "Expansion01",
                (28, 39),
                (3, 13),
                3,
                "ShadowOutlandLava02",
                0x80,
            ),
            ("Expansion01", (29, 38), (2, 0), 2, "LegionEnergyRift", 0xc2),
            ("Expansion01", (43, 19), (15, 13), 3, "GreenSlime", 0xe0),
            (
                "Azeroth",
                (34, 45),
                (4, 0),
                2,
                "BurningSteppsLavatest02",
                0xee,
            ),
        ] {
            let tile = load_tile_mesh(&mut chain, map, tx, ty).expect("the tile");
            let chunk = tile
                .chunks
                .iter()
                .find(|c| (c.index_x, c.index_y) == at)
                .expect("the chunk");
            assert!(chunk.layer_textures[layer].contains(texture), "{texture}");
            assert_eq!(chunk.layer_flags[layer], flags, "{texture}");
            assert_eq!(chunk.layer_flags.len(), chunk.layer_textures.len());
        }
        let elwynn = load_tile_mesh(&mut chain, "Azeroth", 32, 48).expect("Azeroth_32_48.adt");
        assert!(elwynn
            .chunks
            .iter()
            .all(|c| c.layer_flags.iter().all(|f| f & 0xc0 == 0)));
    }

    /// The reference stops a mover 1.46 yd east of `.go xyz -6601.98 -531.87 335.60 0`: the MCNK
    /// there is flagged [`benilla_adt::MCNK_IMPASSABLE`] and the pin's own is not.
    #[test]
    fn the_pin_stands_one_chunk_west_of_an_impassable_band() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");

        // A step east crosses the chunk boundary at y = -533.333, a tile seam too.
        let pin = [-6601.98, -531.87, 335.60];
        let east = [-6601.98, -535.0, 335.60];
        assert_eq!(crate::world_to_tile(pin[0], pin[1]), (32, 44));
        assert_eq!(crate::world_to_tile(east[0], east[1]), (33, 44));

        let here = load_tile_mesh(&mut chain, "Azeroth", 32, 44).expect("Azeroth_32_44.adt");
        let next = load_tile_mesh(&mut chain, "Azeroth", 33, 44).expect("Azeroth_33_44.adt");

        assert_eq!(
            impassable_at(&here.chunks, pin),
            Some(false),
            "the pin's own chunk is walkable — the reporter was standing on it"
        );
        assert_eq!(
            impassable_at(&next.chunks, east),
            Some(true),
            "the chunk 1.46 yd east is the wall"
        );
        // A tile answers only for its own footprint.
        assert_eq!(impassable_at(&here.chunks, east), None);
        assert_eq!(impassable_at(&next.chunks, pin), None);

        // Searing Gorge's rim (area 51) crosses this tile as a ribbon; the pin's tile has none.
        assert_eq!(
            next.chunks.iter().filter(|c| c.impassable).count(),
            48,
            "Azeroth_33_44 authors 48 impassable chunks"
        );
        assert_eq!(here.chunks.iter().filter(|c| c.impassable).count(), 0);
    }
    /// A flat 256-chunk tile `(tile_x, tile_y)` at height `z` over the snapped vertex lattice.
    fn flat_tile(tile_x: u32, tile_y: u32, z: f32) -> Vec<ChunkMesh> {
        let map_center = 32.0_f64 * 1600.0 / 3.0;
        let unit = (1600.0_f64 / 3.0) / 128.0;
        let lattice = |idx: f64| (map_center - idx * unit) as f32;
        let mut chunks = Vec::with_capacity(256);
        for row in 0..16u32 {
            for col in 0..16u32 {
                let base_row = f64::from(tile_y) * 128.0 + f64::from(row) * 8.0;
                let base_col = f64::from(tile_x) * 128.0 + f64::from(col) * 8.0;
                let mut positions = Vec::with_capacity(145);
                for r in 0..9u32 {
                    for c in 0..9u32 {
                        positions.push([
                            lattice(base_row + f64::from(r)),
                            lattice(base_col + f64::from(c)),
                            z,
                        ]);
                    }
                    if r < 8 {
                        for c in 0..8u32 {
                            positions.push([
                                lattice(base_row + f64::from(r) + 0.5),
                                lattice(base_col + f64::from(c) + 0.5),
                                z,
                            ]);
                        }
                    }
                }
                let mut c = chunk(positions, Vec::new());
                c.index_x = row;
                c.index_y = col;
                c.area_id = 12;
                c.layer_effect_ids = vec![7];
                c.shadow = Some(vec![255; (SHADOW_MAP_SIZE * SHADOW_MAP_SIZE) as usize]);
                c.mcsh = Some(vec![0xff; 512]);
                chunks.push(c);
            }
        }
        chunks
    }

    /// `0x7c1660` + `0x7ad3b0`: a flat tile answers on every cell seam, chunk seam and tile
    /// corner; the geometric footprint test misses columns on seam lines.
    #[test]
    fn every_seam_and_corner_of_a_flat_tile_answers() {
        let mut tile = flat_tile(31, 21, 12.0);
        let map_center = 32.0_f64 * 1600.0 / 3.0;
        let unit = (1600.0_f64 / 3.0) / 128.0;
        let coord = |idx: usize| (map_center - idx as f64 * unit) as f32;
        for k in 0..=128usize {
            for j in 0..=128usize {
                let wow = [coord(21 * 128 + k), coord(31 * 128 + j), 0.0];
                let z = terrain_height_at(&tile, wow);
                assert!(
                    z.is_some_and(|z| (z - 12.0).abs() < 1.0e-3),
                    "flat tile height at seam ({k}, {j}) = {wow:?}: {z:?}"
                );
                assert_eq!(area_id_at(&tile, wow), Some(12), "area at ({k}, {j})");
                assert_eq!(
                    impassable_at(&tile, wow),
                    Some(false),
                    "impassable at ({k}, {j})"
                );
                assert_eq!(
                    ground_effect_at(&tile, wow),
                    Some(7),
                    "ground effect at ({k}, {j})"
                );
                assert_eq!(
                    mcsh_shadowed_at(&tile, wow),
                    Some(true),
                    "MCSH shadow at ({k}, {j})"
                );
            }
        }

        // `0x7a0530` + `0x7ad3b0`: a hole in the named cell misses ground effect and height.
        let mut holed = tile.clone();
        holed[0].holes |= hole_bit(0, 0);
        let corner = [coord(21 * 128), coord(31 * 128), 0.0];
        assert_eq!(
            ground_effect_at(&holed, corner),
            None,
            "a hole misses the ground effect"
        );
        assert_eq!(terrain_height_at(&holed, corner), None, "and the height");
        assert_eq!(area_id_at(&holed, corner), Some(12), "area ignores holes");
        assert_eq!(impassable_at(&holed, corner), Some(false));

        // `0x7a06a0`: at (5600, 450) the 1.92 texel index names row 63, column 31.
        for ch in &mut tile {
            ch.mcsh = Some(vec![0; 512]);
        }
        // Dense rows of 64 bits: row 63, column 31 is byte 63 * 8 + 3, bit 7.
        tile[7 * 16 + 2].mcsh.as_mut().unwrap()[507] = 0x80;
        let seam = [coord(21 * 128 + 64), coord(31 * 128 + 20), 0.0];
        assert_eq!(mcsh_shadowed_at(&tile, seam), Some(true), "texel (63, 31)");

        // `0x7a0490`: at (5600, 450) the 0.03 chunk index names chunk (7, 2), while the strict
        // geometric footprint reads chunk (8, 2).
        for ch in &mut tile {
            ch.area_id = ch.index_x * 100 + ch.index_y;
        }
        assert_eq!(area_id_at(&tile, seam), Some(702), "0x7a0490 chunk (7, 2)");

        // `0x7ad3b0`: the named cell's plane answers one f32 step past a seam line, with no
        // containment reject.
        let plane = |x: f32, y: f32| 0.25 * (x - 5600.0) - 0.4 * (y - 450.0) + 150.0;
        let sloped = seam_tile(21, 31, plane);
        for (x, y) in [
            (seam[0].next_down(), seam[1]),
            (seam[0], seam[1].next_down()),
        ] {
            let z = terrain_height_at(&sloped, [x, y, 0.0]);
            assert!(
                z.is_some_and(|z| (z - plane(x, y)).abs() < 0.01),
                "plane past a seam at ({x}, {y}): {z:?} vs {}",
                plane(x, y)
            );
        }
    }

    /// `0x7c1660` + `0x7ad3b0`: Northrend tile 31_21 alone answers ~149.03 yd on the Crystalsong
    /// Forest floor under Dalaran at (5600, 450), a column on a chunk seam.
    #[test]
    fn northrend_tile_31_21_answers_on_the_dalaran_underside_seam() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let tile = load_tile_mesh(&mut chain, "Northrend", 31, 21).expect("Northrend_31_21.adt");
        let z = terrain_height_at(&tile.chunks, [5600.0, 450.0, 0.0])
            .expect("terrain under the Crystalsong floor seam");
        assert!(
            (z - 149.03).abs() < 0.05,
            "Crystalsong Forest floor under Dalaran: {z}"
        );
        assert_eq!(
            area_id_at(&tile.chunks, [5600.0, 450.0, 0.0]),
            Some(tile.chunks[7 * 16 + 2].area_id),
            "the seam chunk's area (`0x7a0490`)"
        );
        // `0x7a0490`: at an interior seam the 0.03 chunk index names chunk (4, 0), where the
        // strict geometric footprint names chunk (5, 0) with a different area.
        let interior = [
            seam_line(21.0 * 128.0 + 40.0),
            seam_line(31.0 * 128.0 + 1.0),
            0.0,
        ];
        assert_ne!(
            tile.chunks[4 * 16].area_id,
            tile.chunks[5 * 16].area_id,
            "the two chunks carry different areas"
        );
        assert_eq!(
            area_id_at(&tile.chunks, interior),
            Some(tile.chunks[4 * 16].area_id),
            "0x7a0490 names chunk (4, 0)"
        );
    }

    /// Height and MCSH alike, sampled off-border across four Elwynn and Stormwind tiles.
    #[test]
    fn the_chunk_index_answers_exactly_like_the_walk() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let walk = |chunks: &[ChunkMesh], wow: [f32; 3]| {
            chunks.iter().find_map(|c| {
                c.indices.as_chunks::<3>().0.iter().find_map(|t| {
                    let tri = [
                        c.positions[t[0] as usize],
                        c.positions[t[1] as usize],
                        c.positions[t[2] as usize],
                    ];
                    triangle_z_at(&tri, wow[0], wow[1])
                })
            })
        };
        let mut hits = 0;
        for (x, y) in [(32u32, 48u32), (31, 48), (30, 48), (31, 47)] {
            let tile = load_tile_mesh(&mut chain, "Azeroth", x, y).expect("Elwynn/Stormwind tile");
            assert_eq!(tile.chunks.len(), 256);
            let nw = tile.chunks[0].positions[0];
            let step = TILE_SIZE / 64.0;
            for i in 0..64 {
                for j in 0..64 {
                    let wow = [
                        nw[0] - (i as f32 + 0.37) * step,
                        nw[1] - (j as f32 + 0.61) * step,
                        0.0,
                    ];
                    let walk_h = walk(&tile.chunks, wow);
                    assert_eq!(
                        terrain_height_at(&tile.chunks, wow),
                        walk_h,
                        "height at {wow:?}"
                    );
                    let walk_s = tile.chunks.iter().find_map(|c| c.mcsh_shadowed_at(wow));
                    assert_eq!(
                        mcsh_shadowed_at(&tile.chunks, wow),
                        walk_s,
                        "shadow at {wow:?}"
                    );
                    hits += usize::from(walk_h.is_some());
                }
            }
        }
        assert!(
            hits > 12000,
            "the sample grid should land on terrain almost everywhere: {hits}"
        );
    }

    /// Vertex coordinate of lattice line `idx` (unit cells from the map's north-west corner).
    fn seam_line(idx: f64) -> f32 {
        (32.0_f64 * 1600.0 / 3.0 - idx * (1600.0_f64 / 3.0) / 128.0) as f32
    }

    /// A full 256-chunk tile, rows from tile `tile_row` along x and columns from `tile_col` along
    /// y, each vertex at `z(x, y)`, chunk `(r, c)` carrying area `r * 100 + c`.
    fn seam_tile(tile_row: u32, tile_col: u32, z: impl Fn(f32, f32) -> f32) -> Vec<ChunkMesh> {
        let mut chunks = Vec::with_capacity(256);
        for r in 0..16u32 {
            for c in 0..16u32 {
                let row0 = f64::from(tile_row * 128 + r * 8);
                let col0 = f64::from(tile_col * 128 + c * 8);
                let mut positions = Vec::with_capacity(145);
                let mut push = |i: f64, j: f64| {
                    let (x, y) = (seam_line(row0 + i), seam_line(col0 + j));
                    positions.push([x, y, z(x, y)]);
                };
                for i in 0..17u32 {
                    let (half, n) = if i % 2 == 0 { (0.0, 9) } else { (0.5, 8) };
                    for j in 0..n {
                        push(f64::from(i / 2) + half, f64::from(j) + half);
                    }
                }
                let mut ch = chunk(positions, Vec::new());
                ch.index_x = r;
                ch.index_y = c;
                ch.area_id = r * 100 + c;
                chunks.push(ch);
            }
        }
        chunks
    }

    /// The hole bit of cell `(row, col)`: four 2×2 cell blocks per chunk row (`0x7ad3b0`, mask
    /// table indexed by x-cell/2 * 4 + y-cell/2).
    fn hole_bit(row: u32, col: u32) -> u16 {
        1 << ((row >> 1) * 4 + (col >> 1))
    }

    /// `0x7c1660`: at (5600, 450), on a chunk seam in x and a cell seam in y, the unit index
    /// picks chunk (7, 2) cell (7, 3), the north side of both seams; a hole there alone misses.
    #[test]
    fn a_seam_column_reads_the_cell_its_unit_index_names() {
        let wow = [5600.0, 450.0, 0.0];
        let mut tile = seam_tile(21, 31, |_, _| 149.03);
        // Holes in every neighbour across both seams: the named cell still answers.
        tile[8 * 16 + 2].holes |= hole_bit(0, 3);
        tile[7 * 16 + 2].holes |= hole_bit(7, 4);
        tile[8 * 16 + 2].holes |= hole_bit(0, 4);
        let z = terrain_height_at(&tile, wow);
        assert!(
            z.is_some_and(|z| (z - 149.03).abs() < 1.0e-3),
            "the named cell is not a hole: {z:?}"
        );
        // `0x7a0490`: the chunk's area from the same seam column.
        assert_eq!(area_id_at(&tile, wow), Some(702));
        tile[7 * 16 + 2].holes |= hole_bit(7, 3);
        assert_eq!(
            terrain_height_at(&tile, wow),
            None,
            "a hole in the named cell is no terrain (`0x7ad3fc`)"
        );
    }

    /// `0x7ad3b0`: the cell's plane answers on every seam line of a sloped tile, and one f32 step
    /// south or east of it, where the unit index still names the north or west cell: the plane
    /// is evaluated with no range reject, so the surface is continuous across every seam.
    #[test]
    fn a_sloped_tile_answers_its_plane_on_every_seam_line() {
        let plane = |x: f32, y: f32| 0.25 * (x - 5600.0) - 0.4 * (y - 450.0) + 150.0;
        let tile = seam_tile(21, 31, plane);
        for k in 0..=128u32 {
            for j in (0..=128u32).step_by(4) {
                for (a, b) in [(k, j), (j, k)] {
                    let x = seam_line(f64::from(21 * 128 + a));
                    let y = seam_line(f64::from(31 * 128 + b));
                    for (x, y) in [(x, y), (x.next_down(), y), (x, y.next_down())] {
                        let z = terrain_height_at(&tile, [x, y, 0.0]);
                        assert!(
                            z.is_some_and(|z| (z - plane(x, y)).abs() < 0.01),
                            "line ({a}, {b}) at ({x}, {y}): {z:?} vs {}",
                            plane(x, y)
                        );
                    }
                }
            }
        }
    }

    /// `0x7ad3b0`: the two diagonal tests pick the fan triangle holding the column; a cell with
    /// a raised centre reads a pyramid whose height falls with the dominant offset.
    #[test]
    fn a_cell_reads_the_fan_triangle_under_the_column() {
        let (row, col) = (3u32, 4u32);
        let cell_n = seam_line(f64::from(21 * 128 + row));
        let cell_w = seam_line(f64::from(31 * 128 + col));
        let half = UNIT_SIZE / 2.0;
        let (cx, cy) = (cell_n - half, cell_w - half);
        let peak = 10.0;
        let mut tile = seam_tile(21, 31, |_, _| 0.0);
        let centre = (row * 17 + 9 + col) as usize;
        tile[0].positions[centre][2] = peak;
        // (south, east) offsets from the centre, each in one fan triangle.
        for (du, dv) in [(0.6, 0.1), (-0.6, 0.2), (0.15, 0.7), (-0.2, -0.65)] {
            let wow = [cx - du * half, cy - dv * half, 0.0];
            let want = peak * (1.0 - f32::max(f32::abs(du), f32::abs(dv)));
            let z = terrain_height_at(&tile, wow);
            assert!(
                z.is_some_and(|z| (z - want).abs() < 0.01),
                "offset ({du}, {dv}): {z:?} vs {want}"
            );
        }
    }

    /// `0x7a0530`: the ground effect comes from the unit index's cell and misses in a hole.
    #[test]
    fn ground_effect_reads_the_named_cell_and_misses_in_a_hole() {
        let wow = [5600.0, 450.0, 0.0];
        let mut tile = seam_tile(21, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.layer_effect_ids = vec![5, 9];
        }
        tile[7 * 16 + 2].pred_tex[7 * 8 + 3] = 1;
        assert_eq!(ground_effect_at(&tile, wow), Some(9));
        tile[7 * 16 + 2].holes |= hole_bit(7, 3);
        assert_eq!(ground_effect_at(&tile, wow), None);
    }

    /// `0x7a06a0`: at the chunk seam x = 5600 the shadow comes from chunk row 7's last texel row,
    /// the texel the 1.92 index names, not from the chunk south of the seam.
    #[test]
    fn mcsh_on_a_chunk_seam_reads_the_texel_its_index_names() {
        let wow = [5600.0, 450.0, 0.0];
        let mut tile = seam_tile(21, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.mcsh = Some(vec![0; 512]);
        }
        // y = 450: texel (17066.666 - 450) * 1.92 - 0.5 -> 31903, & 0x3f = 31; x = 5600: 63.
        // Row 63, column 31 is byte 63 * 8 + 3, bit 7.
        tile[7 * 16 + 2].mcsh.as_mut().unwrap()[507] = 0x80;
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(true));
    }

    /// `0x7c1660` + `0x7ad3b0`: Northrend 31_21 alone reads the Crystalsong floor under Dalaran
    /// on the x = 5600 chunk seam, level with the ground a few centimetres either side of it.
    #[test]
    fn the_crystalsong_floor_answers_on_its_chunk_seam_like_either_side() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let tile = load_tile_mesh(&mut chain, "Northrend", 31, 21).expect("Northrend_31_21.adt");
        let at = |x: f32, y: f32| terrain_height_at(&tile.chunks, [x, y, 0.0]);
        let seam = at(5600.0, 450.0).expect("terrain on the seam");
        assert!((seam - 149.03).abs() < 0.05, "Crystalsong floor: {seam}");
        for (x, y) in [
            (5600.05, 450.0),
            (5599.95, 450.0),
            (5600.0, 450.05),
            (5600.0, 449.95),
        ] {
            let z = at(x, y).expect("terrain beside the seam");
            assert!((z - seam).abs() < 0.05, "({x}, {y}): {z} vs {seam}");
        }
    }

    /// `0x7c1660` stores only the product `(17066.666 - x) * 0.24` to f32, while `0x7a0490`
    /// stores the difference `17066.666 - x` first (`0x7a04a8`): on the chunk seam
    /// x = -8866.667 the height leg gets 6224 (chunk row 10, cell 0) and the area leg gets 777
    /// (chunk row 9).
    #[test]
    fn the_unit_index_rounds_through_the_f32_store() {
        let x = seam_line(6224.0);
        let wow = [x, 450.0, 0.0];
        let mut tile = seam_tile(48, 31, |_, _| 1.0);
        assert_eq!(
            area_id_at(&tile, wow),
            Some(902),
            "chunk row 9 (`0x7a0490` stores the difference)"
        );
        tile[10 * 16 + 2].holes |= hole_bit(0, 3);
        assert_eq!(
            terrain_height_at(&tile, wow),
            None,
            "cell (0, 3) of chunk row 10"
        );
    }

    /// `0x7a0490`, `0x7a0530`, `0x7a06a0`: the x difference is stored to f32 before scaling, so at
    /// x = -8866.667 the ground effect names chunk row 9 cell 7 and the shadow chunk row 9 with
    /// texel row 63.
    #[test]
    fn the_area_ground_effect_and_shadow_store_the_x_difference() {
        let x = seam_line(6224.0);
        let mut tile = seam_tile(48, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.layer_effect_ids = vec![5, 9];
            ch.mcsh = Some(vec![0; 512]);
        }
        // `0x7a0530`: x = -8866.667 stores 17066.666 - x as f32, giving unit index 6223
        // (chunk row 9, cell 7); the unrounded index is 6224 (chunk row 10, cell 0).
        tile[9 * 16 + 2].pred_tex[7 * 8 + 3] = 1;
        assert_eq!(
            ground_effect_at(&tile, [x, 450.0, 0.0]),
            Some(9),
            "chunk row 9, cell (7, 3)"
        );
        // `0x7a06a0`: the 0.03 chunk index is chunk row 9 and the 1.92 texel index row 63 (both
        // built from the stored difference); the unrounded values would be chunk row 10, row 0.
        // Row 63, column 31 is byte 63 * 8 + 3, bit 7.
        tile[9 * 16 + 2].mcsh.as_mut().unwrap()[507] = 0x80;
        assert_eq!(
            mcsh_shadowed_at(&tile, [x, 450.0, 0.0]),
            Some(true),
            "chunk row 9, texel (63, 31)"
        );
    }

    /// `0x7a0490`, `0x7a0530`, `0x7a06a0`: the y difference stays on the x87 stack for the 0.03
    /// chunk and 0.24 unit indices, while the 1.92 texel index uses the stored f32 difference: at
    /// y = -8866.667 both the 0.03 chunk index 778 and the 1.92 column 63 are named.
    #[test]
    fn the_y_axis_keeps_its_003_and_024_difference_unrounded() {
        let y = seam_line(6224.0);
        let mut tile = seam_tile(31, 48, |_, _| 0.0);
        for ch in &mut tile {
            ch.area_id = ch.index_x * 100 + ch.index_y;
            ch.layer_effect_ids = vec![5, 9];
            ch.mcsh = Some(vec![0; 512]);
        }
        // `0x7a0490`: y index 778 (chunk column 10, where rounding the difference gives 777).
        assert_eq!(
            area_id_at(&tile, [450.0, y, 0.0]),
            Some(210),
            "chunk row 2, column 10"
        );
        // `0x7a0530`: y index 6224 (chunk column 10, cell 0), x = 450 chunk row 2, cell 3.
        tile[2 * 16 + 10].pred_tex[3 * 8] = 1;
        assert_eq!(
            ground_effect_at(&tile, [450.0, y, 0.0]),
            Some(9),
            "chunk (2, 10), cell (3, 0)"
        );
        // `0x7a06a0`: chunk (2, 10) from the unrounded 0.03 index; texel row 31 from x = 450,
        // column 63 from the stored 1.92 difference: byte 31 * 8 + 7 = 255, bit 7.
        tile[2 * 16 + 10].mcsh.as_mut().unwrap()[255] = 0x80;
        assert_eq!(
            mcsh_shadowed_at(&tile, [450.0, y, 0.0]),
            Some(true),
            "chunk (2, 10), texel (31, 63)"
        );
    }

    /// `0x7a0490`: the area chunk comes from its own 0.03 chunk index; at x = -1033.3334 that
    /// names chunk row 14 of tile 33, where the 0.24 unit index and the geometric footprint read
    /// row 15.
    #[test]
    fn area_reads_the_chunk_its_003_index_names() {
        let wow = [seam_line(4344.0), 450.0, 0.0];
        let tile = seam_tile(33, 31, |_, _| 0.0);
        assert_eq!(area_id_at(&tile, wow), Some(1402), "chunk row 14, column 2");
    }

    /// `0x7a06a0`: the shadow chunk comes from the 0.03 index and the texel from the 1.92 index;
    /// at x = -1033.3334 that is chunk row 14 and texel row 0.
    #[test]
    fn mcsh_reads_the_chunk_and_texel_its_indices_name() {
        let wow = [seam_line(4344.0), 450.0, 0.0];
        let mut tile = seam_tile(33, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.mcsh = Some(vec![0; 512]);
        }
        // x = seam_line(4344): 1.92 index (17066.666 - x) * 1.92 - 0.5 -> 34752, & 0x3f = 0;
        // y = 450: 31903, & 0x3f = 31; row 0, column 31 is byte 3, bit 7.
        tile[14 * 16 + 2].mcsh.as_mut().unwrap()[3] = 0x80;
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(true), "chunk row 14");
        tile[14 * 16 + 2].mcsh.as_mut().unwrap()[3] = 0;
        tile[15 * 16 + 2].mcsh.as_mut().unwrap()[3] = 0x80;
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(false), "not row 15");
    }

    /// `0x7a06a0` reads the raw MCSH bitmap, not the render texels whose unfixed last row repeats
    /// texel 62: a chunk whose texel (63, 31) bit is set and texel (62, 31) is not reads shadowed.
    #[test]
    fn mcsh_query_reads_the_raw_bitmap_on_the_last_row() {
        let wow = [5600.0, 450.0, 0.0];
        let n = SHADOW_MAP_SIZE as usize;
        let mut tile = seam_tile(21, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.shadow = Some(vec![0; n * n]);
            ch.mcsh = Some(vec![0; 512]);
        }
        // Raw bit row 63, column 31: byte 507, bit 7.
        tile[7 * 16 + 2].mcsh.as_mut().unwrap()[507] = 0x80;
        // The unfixed render unpack repeats texel 62 into texel 63, which is lit here.
        let bits = |col: usize, row: usize| col == 31 && row == 63;
        tile[7 * 16 + 2].shadow = Some(shadow_texels(bits, true, 0));
        assert!(!tile[7 * 16 + 2].mcsh_shadowed_texel(63, 31));
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(true));
    }

    /// `0x7a06a0` + MHDR byte `0x30`: a reduced map shifts the 0x3f-masked texel index right; at
    /// shift 1 the texel (63, 31) reads dense bit 31 * 32 + 15 = 1007.
    #[test]
    fn mcsh_query_shifts_the_raw_texel_and_keeps_reduced_rows_distinct() {
        let wow = [5600.0, 450.0, 0.0];
        let mut tile = seam_tile(21, 31, |_, _| 0.0);
        for ch in &mut tile {
            ch.mcsh = Some(vec![0; 512]);
            ch.shadow_shift = 1;
        }
        // Row 63 >> 1 = 31, column 31 >> 1 = 15; 32-bit rows: bit 1007 is byte 125, bit 7.
        tile[7 * 16 + 2].mcsh.as_mut().unwrap()[125] = 0x80;
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(true));
        // Shift 4: 12340's row stride `8 >> 4` is zero (`0x7a07c5`-`0x7a07ce`), but the bitmap
        // packs four texels a row (`0x7b7930`), so row 3 column 1 is dense bit 13.
        for ch in &mut tile {
            ch.mcsh = Some(vec![0; 512]);
            ch.shadow_shift = 4;
        }
        tile[7 * 16 + 2].mcsh.as_mut().unwrap()[1] = 1 << 5;
        assert_eq!(mcsh_shadowed_at(&tile, wow), Some(true));
    }

    /// A Northrend tile's placed sounds stand on the tile and name kits (`0x7c6103`-`0x7c6113`).
    #[test]
    fn a_tiles_placed_sounds_stand_on_the_tile() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let kits = crate::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
        for (col, row) in [(27, 22), (28, 22)] {
            let tile = load_tile_mesh(&mut chain, "Northrend", col, row).expect("the tile");
            assert!(!tile.sound_emitters.is_empty(), "{col} {row}");
            for e in &tile.sound_emitters {
                assert!(kits.get(e.kit).is_some(), "kit {}", e.kit);
                assert_eq!(terrain_tile_of(e.position), (col, row));
                let length = e.direction.iter().map(|d| d * d).sum::<f32>();
                assert!((length - 1.0).abs() < 0.01 || length == 0.0, "{length}");
            }
        }
    }
}
