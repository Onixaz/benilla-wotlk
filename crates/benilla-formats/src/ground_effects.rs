//! Ground-effect doodads: the grass tufts, weeds, flowers and pebbles scattered over the terrain.
//!
//! An MCNK texture layer's `effectId` (`0xFFFFFFFF` none) indexes `GroundEffectTexture.dbc`, which
//! gives four `GroundEffectDoodad.dbc` slots and a density. Which layer a cell uses is authored in
//! two per-cell 8×8 grids in the MCNK header: `predominantTexture` (`0x40`) names the layer, and
//! `noEffectDoodad` (`0x50`) disables the cell.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;

use crate::Chain;
use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{parse, str_at, u32_at};
use crate::models::{parse_m2_render_submeshes, read_m2, RenderSubmesh};
use crate::terrain::{ChunkMesh, UNIT_SIZE};

const GROUND_EFFECT_TEXTURE: &str = "DBFilesClient\\GroundEffectTexture.dbc";
const GROUND_EFFECT_DOODAD: &str = "DBFilesClient\\GroundEffectDoodad.dbc";
/// Detail-doodad models: the DBC names a bare `*.mdl`, the file is `<stem>.m2` here, absent from
/// the MPQ listfile but readable by exact path.
const DETAIL_DIR: &str = "World\\NoDXT\\Detail\\";

/// The empty slot is 0 in 12340: doodad ids are row `ID`s, 1 to 798, and no slot holds the
/// 5875 sentinel `0xFFFFFFFF`.
fn is_no_doodad(id: u32) -> bool {
    id == 0
}

/// `GroundEffectTexture.dbc` columns in 12340: `ID`, `DoodadID[4]`, `DoodadWeight[4]`, then
/// `Density` and `Sound`.
const GET_DOODAD: usize = 1;
const GET_WEIGHT: usize = 5;
const GET_DENSITY: usize = 9;
/// The `TerrainType` id, the footstep chain's link.
pub(crate) const GET_TERRAIN_TYPE: usize = 10;

/// `GroundEffectDoodad.Flags` bit 0: the tuft leans with the ground (`0x7b1dc7`).
const DOODAD_LEANS: u32 = 0x1;

/// One `GroundEffectDoodad.dbc` row.
#[derive(Clone, Debug, PartialEq)]
pub struct DetailDoodad {
    /// The model's chain path.
    pub model: String,
    /// Whether the tuft leans with the ground; the others stand upright.
    pub leans: bool,
}

/// One `GroundEffectTexture.dbc` row: the detail doodads and density for an `effectId`.
#[derive(Clone, Debug)]
pub struct GroundEffect {
    /// The four `doodadId` slots in order; `None` places nothing.
    pub doodads: [Option<DetailDoodad>; 4],
    /// The slot each of 16 turns takes, the row's `DoodadWeight`s spread out (`slot_pattern`).
    pub pattern: [u8; 16],
    /// Doodads per visited cell, up to 123 as shipped; 0 stands for 8.
    pub density: u32,
}

/// The turns a cell takes when its row's density is 0 (`0x7d3956`).
const DEFAULT_DENSITY: u32 = 8;

/// The turns a visited cell takes for a row's `Density`.
fn turns(density: u32) -> u32 {
    if density == 0 {
        DEFAULT_DENSITY
    } else {
        density
    }
}

/// The slot of each of a cell's 16 turns (`0x7d395d`-`0x7d39b9`): every slot in turn is written
/// `DoodadWeight` times, 13 places on each time, then the slots go round until 16 are written.
fn slot_pattern(weights: [u32; 4]) -> [u8; 16] {
    let mut pattern = [0; 16];
    let mut written = 0usize;
    for (slot, weight) in (0u8..).zip(weights) {
        // 13 and 16 share no factor, so 16 writes in a row already fill every place.
        for n in 0..weight.min(16) as usize {
            pattern[written.wrapping_add(n).wrapping_mul(13) & 15] = slot;
        }
        written = written.wrapping_add(weight as usize);
    }
    for n in written..16 {
        pattern[(n * 13) & 15] = (n & 3) as u8;
    }
    pattern
}

impl GroundEffect {
    /// The non-empty model paths, for diagnostics.
    pub fn models(&self) -> Vec<&str> {
        self.doodads
            .iter()
            .flatten()
            .map(|d| d.model.as_str())
            .collect()
    }
}

/// `effectId` to [`GroundEffect`], from the two ground-effect DBCs.
pub struct GroundEffectCatalog {
    effects: HashMap<u32, GroundEffect>,
    /// The density of every row that resolves no model. It places nothing, but a cell of it still
    /// draws its positions from the chunk's random stream.
    bare: HashMap<u32, u32>,
}

impl GroundEffectCatalog {
    /// A terrain layer's effect; a row that resolves no model is absent.
    pub fn effect(&self, effect_id: u32) -> Option<&GroundEffect> {
        self.effects.get(&effect_id)
    }

    /// Effect rows that resolve at least one model.
    pub fn len(&self) -> usize {
        self.effects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }
}

/// One placed ground-clutter doodad; its rotation is [`Self::axes`], not an MDDF
/// [`crate::Doodad`]'s convention.
#[derive(Clone, Debug)]
pub struct GroundDoodadPlacement<'c> {
    /// The model's chain path, from the catalog.
    pub model: &'c str,
    /// WoW world coords (X north, Y west, Z up), on the terrain surface.
    pub position: [f32; 3],
    /// Radians in `[0, 2π]`, random: clutter has no authored facing.
    pub yaw: f32,
    /// Uniform scale, random in `[0.67, 1.33]`.
    pub scale: f32,
    /// The unit normal of the terrain triangle under the tuft (`0x7912c0`), which lights it.
    pub normal: [f32; 3],
    /// Whether the tuft leans with that triangle.
    pub leans: bool,
    /// The chunk's batch the tuft is drawn in, 0 to 3, in the order the batches opened
    /// (`0x7b31e0`). 12340 draws them in that order, each tuft of one in the order placed
    /// (`0x7b36b0`, `0x7b1b50`).
    pub batch: usize,
}

impl GroundDoodadPlacement<'_> {
    /// The world directions of the model's X, Y and Z axes, unit length.
    ///
    /// An upright tuft turns by its yaw alone. A leaning one has its Z on the ground's normal, and
    /// its X comes out mirrored (`0x7b1e04`-`0x7b1e8a`, then the yaw at `0x7b1000`): on flat ground
    /// a tuft with yaw 0 has its X to the south.
    pub fn axes(&self) -> [[f32; 3]; 3] {
        let (sin, cos) = self.yaw.sin_cos();
        if !self.leans {
            return [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]];
        }
        let n = self.normal;
        let across = (n[1] * n[1] + n[2] * n[2]).sqrt();
        let west = [0.0, n[2] / across, -n[1] / across];
        let south = [
            n[1] * west[2] - n[2] * west[1],
            -n[0] * west[2],
            n[0] * west[1],
        ];
        let turn = |a: f32, b: f32| std::array::from_fn(|i| a * south[i] + b * west[i]);
        [turn(cos, sin), turn(-sin, cos), n]
    }
}

/// What a detail model takes up in a chunk's batches: its skin's vertex and index counts, and the
/// texture they are drawn with, the model's first (`0x7b1b10`).
#[derive(Clone, Debug, PartialEq)]
pub struct DetailModelSize {
    pub vertices: u32,
    pub indices: u32,
    /// Lower case, so that two spellings of one file are one texture.
    pub texture: Arc<str>,
}

/// Load a detail model: its submeshes, and its size for [`scatter_ground_doodads`].
pub fn load_detail_model(
    chain: &Chain,
    path: &str,
) -> Result<(Vec<RenderSubmesh>, DetailModelSize)> {
    let model = read_m2(chain, path).with_context(|| format!("reading M2 {path}"))?;
    let texture = model.textures.first().map_or_else(String::new, |t| {
        t.filename.string.to_string_lossy().to_ascii_lowercase()
    });
    let size = DetailModelSize {
        vertices: model.skin.indices().len() as u32,
        indices: model.skin.triangles().len() as u32,
        texture: texture.into(),
    };
    let subs = parse_m2_render_submeshes(&model, DETAIL_DIR.trim_end_matches('\\'), &[])
        .with_context(|| format!("parsing M2 {path}"))?;
    Ok((subs, size))
}

/// The batches a chunk's clutter is drawn in (`0x7b31e0`).
const BATCHES: usize = 4;
/// The vertices, and the indices, a batch gets per visited cell, and the most it can have
/// (`0x7b2a9d`-`0x7b2ad0`).
const BATCH_ROOM_PER_CELL: u32 = 64;
const BATCH_ROOM_MAX: u32 = 4096;

/// One of a chunk's batches: the tufts that share a texture, as far as they fit.
struct Batch {
    texture: Arc<str>,
    vertices: u32,
    indices: u32,
    /// The cell of the last leaning tuft, and the yaw of the first one on each of its triangles.
    leaning: Option<(usize, [Option<f32>; 4])>,
}

impl Batch {
    /// The yaw a leaning tuft is drawn with: that of the first leaning tuft on its triangle, while
    /// no leaning tuft of another cell came between, because the client builds one matrix per
    /// triangle and keeps it (`0x7b1dd1`-`0x7b1ed1`).
    fn leaning_yaw(&mut self, cell: usize, wedge: usize, yaw: f32) -> f32 {
        let (of, yaws) = self.leaning.get_or_insert((cell, [None; 4]));
        if *of != cell {
            (*of, *yaws) = (cell, [None; 4]);
        }
        *yaws[wedge].get_or_insert(yaw)
    }
}

/// A chunk's batches, in the order they were opened.
struct Batches {
    room: u32,
    open: Vec<Batch>,
}

impl Batches {
    fn new(cells: u32) -> Self {
        Self {
            room: (cells * BATCH_ROOM_PER_CELL).min(BATCH_ROOM_MAX),
            open: Vec::with_capacity(BATCHES),
        }
    }

    /// Give a tuft its place: the first batch of its texture that stays under the room with it,
    /// else a new batch, which isn't measured; `None` with all four taken (`0x7b3220`-`0x7b3292`).
    /// The batch comes with its index.
    fn add(&mut self, size: &DetailModelSize) -> Option<(usize, &mut Batch)> {
        let fits = |b: &Batch| {
            b.texture == size.texture
                && b.vertices + size.vertices < self.room
                && b.indices + size.indices < self.room
        };
        let at = match self.open.iter().position(fits) {
            Some(at) => at,
            None if self.open.len() < BATCHES => {
                self.open.push(Batch {
                    texture: size.texture.clone(),
                    vertices: 0,
                    indices: 0,
                    leaning: None,
                });
                self.open.len() - 1
            }
            None => return None,
        };
        let batch = &mut self.open[at];
        batch.vertices += size.vertices;
        batch.indices += size.indices;
        Some((at, batch))
    }
}

/// The reference's detail-doodad noise table, a permutation of 0..255, as Noggit Red's
/// `ChunkAddDetailDoodads.cpp` recovers it.
#[rustfmt::skip]
pub(crate) const GROUND_EFFECT_NOISE: [u8; 256] = [
    0x8e, 0x14, 0x27, 0x99, 0xfd, 0xaa, 0xc7, 0x08, 0xd5, 0xe6, 0x3e, 0x1f, 0xf6, 0xbb, 0x55, 0xda,
    0x75, 0xa0, 0x4a, 0x6a, 0xe8, 0xbd, 0x97, 0xff, 0xde, 0x9b, 0xbc, 0x9f, 0x81, 0x8a, 0xa1, 0x46,
    0x6e, 0x0b, 0xe3, 0x63, 0x76, 0x7a, 0x6c, 0x5d, 0x88, 0xd3, 0x69, 0xca, 0xc3, 0x47, 0xb9, 0x25,
    0x83, 0xab, 0xa2, 0x3f, 0xa6, 0x41, 0x7c, 0xba, 0xe5, 0xac, 0x95, 0x01, 0x7e, 0xcf, 0x09, 0xc1,
    0xd9, 0x62, 0x70, 0x71, 0x8d, 0xdb, 0x05, 0x02, 0x24, 0x87, 0xef, 0x54, 0xc6, 0xd4, 0x37, 0x30,
    0xd0, 0x1b, 0xcb, 0x7b, 0xb8, 0xe4, 0xd8, 0xec, 0x49, 0xce, 0xad, 0xdc, 0x13, 0xa9, 0x94, 0xc4,
    0x8f, 0x39, 0xae, 0x0d, 0x18, 0x52, 0xdd, 0x0e, 0x78, 0xfa, 0xf5, 0x85, 0x58, 0xd2, 0xaf, 0x6d,
    0xa4, 0xb2, 0x53, 0x3b, 0x51, 0xa5, 0x50, 0xbe, 0xfc, 0x2d, 0xf4, 0x11, 0x48, 0x98, 0x16, 0xf1,
    0x86, 0xdf, 0x3d, 0x66, 0x5e, 0x44, 0x2e, 0x2f, 0x36, 0x07, 0x6b, 0x17, 0x8b, 0x29, 0x4c, 0xb6,
    0xe2, 0x89, 0x5f, 0xe7, 0xcd, 0xa7, 0x21, 0xe1, 0x4d, 0xc9, 0x65, 0xed, 0xfe, 0xee, 0x9c, 0x23,
    0x33, 0x7d, 0xb7, 0x04, 0x9e, 0x9a, 0x2a, 0x40, 0xb3, 0x10, 0x5b, 0xf3, 0x82, 0x77, 0x1c, 0x92,
    0x20, 0x4e, 0x1e, 0x57, 0x22, 0x72, 0x06, 0x8c, 0x67, 0x2c, 0x73, 0xfb, 0x59, 0xc2, 0x0a, 0xbf,
    0x79, 0x5c, 0xf9, 0x0c, 0x28, 0x1a, 0x12, 0x68, 0x74, 0x34, 0x19, 0x42, 0xb1, 0xc0, 0x84, 0xf8,
    0x38, 0xf0, 0x15, 0x9d, 0x60, 0xf2, 0x3a, 0x6f, 0xb4, 0x90, 0xeb, 0x91, 0x1d, 0x7f, 0x35, 0x61,
    0x5a, 0x32, 0x03, 0x56, 0xa3, 0xc5, 0x2b, 0x93, 0x80, 0x0f, 0x4b, 0x43, 0xf7, 0xa8, 0xe0, 0x3c,
    0x96, 0xd1, 0x64, 0x26, 0xd7, 0x45, 0xcc, 0x4f, 0xc8, 0xb0, 0xe9, 0xb5, 0x00, 0xd6, 0x31, 0xea,
];

/// The reference's detail-doodad PRNG, seeded once per chunk; one stream drives both scatter
/// passes.
struct BlizzardRandomizer {
    source: u32,
    seed: u32,
}

impl BlizzardRandomizer {
    fn new(source: u32) -> Self {
        let seed = ((source % 0x2F) << 26)
            | ((source % 0x35) << 18)
            | ((source % 0x3B) << 10)
            | (4 * (source % 0x3D));
        Self { source, seed }
    }

    /// Little-endian `u32` at byte `i` of the noise table; the lanes keep `i` at most 251.
    fn noise32(i: u8) -> u32 {
        let b = |k: u8| GROUND_EFFECT_NOISE[i.wrapping_add(k) as usize] as u32;
        b(0) | (b(1) << 8) | (b(2) << 16) | (b(3) << 24)
    }

    /// Advance and return the next `source`.
    fn shuffle(&mut self) -> u32 {
        // A negative lane index adds the lane's own constant, not a mod-256 wrap; the result stays
        // in `[0, 251]`.
        let lane = |byte: u32, sub: i32, wrap: i32| -> u8 {
            let idx = (byte & 0xFF) as i32 - sub;
            (if idx < 0 { idx + wrap } else { idx }) as u8
        };
        let a = lane(self.seed, 0x1C, 0xF4);
        let b = lane(self.seed >> 8, 0x18, 0xEC);
        let c = lane(self.seed >> 16, 0x0C, 0xD4);
        let d = lane(self.seed >> 24, 0x04, 0xBC);
        self.seed = (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24);
        self.source = self.source.wrapping_add(
            Self::noise32(a)
                ^ Self::noise32(d).rotate_left(1)
                ^ Self::noise32(c).rotate_left(2)
                ^ Self::noise32(b).rotate_left(3),
        );
        self.source
    }

    /// The reference's `genCoord`, for in-cell position, scale and yaw: a mantissa float in
    /// `[1, 2)`, mapped by the roll's sign bit to `(0, 1]` or `[-1, 0)`.
    fn signed_unit(&mut self) -> f32 {
        let u = self.shuffle();
        let f = f32::from_bits((u & 0x007F_FFFF) | 0x3F80_0000); // [1, 2)
        if (u as i32) < 0 {
            2.0 - f // (0, 1]
        } else {
            f - 2.0 // [-1, 0)
        }
    }
}

/// The cells per chunk the scatter's `density_scale` multiplies: `groundEffectDensity`'s registered
/// 16 (`0x78e400`), cells visited with repeats, so clutter is patchy.
pub const FRILL_DENSITY: u32 = 16;

/// The top of `groundEffectDensity`'s range, its change callback's (`0x78dab0`).
pub const FRILL_DENSITY_MAX: u32 = 256;

/// The smallest normal z a tuft stands on (`0x7d3ae3`, `0x9f98d8`): about 66 degrees of slope.
const MIN_NORMAL_Z: f32 = 0.4;
/// How far a tuft's scale strays from 1 (`0x7d3d7e`, `0xa14acc`).
const SCALE_SPREAD: f32 = 0.33;

/// Scatter ground clutter over one terrain chunk as `0x7d3390` does: one random stream per chunk,
/// seeded by the global chunk coords `(globalChunkY << 16) | globalChunkX`; pass 1 picks
/// `groundEffectDensity` cells `(rng & 7, rng & 7)` with repeats, and pass 2 gives each cell
/// `density` turns, turn `n` taking entry `(n + listIndex) & 15` of the row's slot pattern, from
/// the layer [`ChunkMesh::pred_tex`] names, never MCAL alpha. `density_scale` multiplies
/// [`FRILL_DENSITY`].
///
/// `size` gives a model's size, asked for each tuft, and `None` for a model that doesn't load; a
/// reference spares each tuft a clone. A tuft without a place in the chunk's four batches is left
/// out.
pub fn scatter_ground_doodads<'c, S: Borrow<DetailModelSize>>(
    chunk: &ChunkMesh,
    catalog: &'c GroundEffectCatalog,
    tile_x: u32,
    tile_y: u32,
    density_scale: f32,
    mut size: impl FnMut(&'c str) -> Option<S>,
) -> Vec<GroundDoodadPlacement<'c>> {
    if chunk.positions.len() < 145 || density_scale <= 0.0 {
        return Vec::new();
    }
    let frill = ((FRILL_DENSITY as f32 * density_scale).round() as i64)
        .clamp(0, i64::from(FRILL_DENSITY_MAX)) as u32;
    if frill == 0 {
        return Vec::new();
    }
    let n_layers = chunk.layer_textures.len();

    let global_x = tile_x * 16 + chunk.index_x;
    let global_y = tile_y * 16 + chunk.index_y;
    let mut rng = BlizzardRandomizer::new((global_y << 16) | (global_x & 0xFFFF));

    // Pass 1: `frill` cells, two draws each, with repeats; never dedup.
    let cells: Vec<(usize, usize)> = (0..frill)
        .map(|_| {
            let col = (rng.shuffle() & 7) as usize; // cellX
            let row = (rng.shuffle() & 7) as usize; // cellY
            (row, col)
        })
        .collect();

    // Pass 2: those cells, in order.
    let mut batches = Batches::new(frill);
    let mut out = Vec::new();
    for (list_index, &(row, col)) in cells.iter().enumerate() {
        let k = row * 8 + col;
        if chunk.no_effect_doodad[k] {
            continue; // the authored no-clutter mask (roads, clearings)
        }
        // No clutter over a holed 2×2 block, where no surface is drawn.
        if chunk.holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
            continue;
        }
        let layer = chunk.pred_tex[k] as usize;
        if layer >= n_layers {
            continue;
        }
        let Some(&effect_id) = chunk.layer_effect_ids.get(layer) else {
            continue;
        };
        let Some(eff) = catalog.effects.get(&effect_id) else {
            // A row without a model takes its turns too, and each draws a position (`0x7d39f3`).
            if let Some(&density) = catalog.bare.get(&effect_id) {
                for _ in 0..turns(density) {
                    rng.shuffle();
                    rng.shuffle();
                }
            }
            continue;
        };
        let cell = Cell::new(chunk, row, col);
        for n in 0..turns(eff.density) as usize {
            // The draw order: the position always, the yaw then the scale only for a tuft that
            // stands (`0x7d39f3`, `0x7d3d09`, `0x7d3d4d`).
            let fx = (rng.signed_unit() + 1.0) * 0.5;
            let fy = (rng.signed_unit() + 1.0) * 0.5;
            let slot = eff.pattern[(n + list_index) & 15];
            let Some(doodad) = &eff.doodads[usize::from(slot)] else {
                continue;
            };
            let ground = cell.at(fx, fy);
            if ground.normal[2] < MIN_NORMAL_Z {
                continue;
            }
            let mut yaw = (rng.signed_unit() + 1.0) * std::f32::consts::PI;
            let scale = rng.signed_unit() * SCALE_SPREAD + 1.0;
            let Some((at, batch)) = size(&doodad.model).and_then(|s| batches.add(s.borrow()))
            else {
                continue;
            };
            if doodad.leans {
                yaw = batch.leaning_yaw(k, ground.wedge, yaw);
            }
            out.push(GroundDoodadPlacement {
                model: &doodad.model,
                position: ground.position,
                yaw,
                scale,
                normal: ground.normal,
                leans: doodad.leans,
                batch: at,
            });
        }
    }
    out
}

/// An MCNK cell's corners and centre, drawn as four triangles round the centre.
struct Cell {
    tl: [f32; 3],
    tr: [f32; 3],
    bl: [f32; 3],
    br: [f32; 3],
    ctr: [f32; 3],
}

/// A point on a cell: its place, and the triangle it is on, whose normal is unit length.
struct Ground {
    position: [f32; 3],
    normal: [f32; 3],
    /// 0 the west triangle, 1 the north, 2 the south, 3 the east (`0x7d3aac`-`0x7d3ae0`).
    wedge: usize,
}

impl Cell {
    /// Row steps south (-X), column steps east (-Y).
    fn new(chunk: &ChunkMesh, row: usize, col: usize) -> Self {
        // MCVT's stride-17 interleave: corner `(r, c)` at `r * 17 + c`, the cell's centre vertex
        // at `r * 17 + 9 + c`.
        let k = row * 17 + col;
        Self {
            tl: chunk.positions[k],
            tr: chunk.positions[k + 1],
            bl: chunk.positions[k + 17],
            br: chunk.positions[k + 18],
            ctr: chunk.positions[k + 9],
        }
    }

    /// The point at `(fx, fy)` in `[0, 1]²` (east, south), on the triangle the client picks.
    fn at(&self, fx: f32, fy: f32) -> Ground {
        let (tl, tr, bl, br, ctr) = (self.tl[2], self.tr[2], self.bl[2], self.br[2], self.ctr[2]);
        let wedge = usize::from(fy < fx) + 2 * usize::from(fx + fy > 1.0);
        // The triangle's rise over a cell's width, to the east and to the south.
        let (east, south) = match wedge {
            0 => (2.0 * ctr - tl - bl, bl - tl),
            1 => (tr - tl, 2.0 * ctr - tl - tr),
            2 => (br - bl, bl + br - 2.0 * ctr),
            _ => (tr + br - 2.0 * ctr, br - tr),
        };
        let (slope_e, slope_s) = (east / UNIT_SIZE, south / UNIT_SIZE);
        let up = 1.0 / (1.0 + slope_e * slope_e + slope_s * slope_s).sqrt();
        Ground {
            position: [
                self.tl[0] + fy * (self.bl[0] - self.tl[0]),
                self.tl[1] + fx * (self.tr[1] - self.tl[1]),
                ctr + (fx - 0.5) * east + (fy - 0.5) * south,
            ],
            normal: [slope_s * up, slope_e * up, up],
            wedge,
        }
    }
}

/// `GroundEffectTexture.dbc`, the one schema its readers share.
pub(crate) fn ground_effect_texture_schema() -> Schema {
    let mut s = Schema::new("GroundEffectTexture");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new_array("DoodadID", FieldType::UInt32, 4));
    s.add_field(SchemaField::new_array("DoodadWeight", FieldType::UInt32, 4));
    s.add_field(SchemaField::new("Density", FieldType::UInt32));
    s.add_field(SchemaField::new("Sound", FieldType::UInt32));
    s
}

pub(crate) fn doodad_schema() -> Schema {
    let mut s = Schema::new("GroundEffectDoodad");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("DoodadPath", FieldType::String));
    s.add_field(SchemaField::new("Flags", FieldType::UInt32));
    s
}

/// A DBC doodad name, a bare `ElwGra01.mdl`, to its model `World\NoDXT\Detail\ElwGra01.m2`.
fn resolve_model(dbc_name: &str) -> String {
    let file = dbc_name.rsplit(['\\', '/']).next().unwrap_or(dbc_name);
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    format!("{DETAIL_DIR}{stem}.m2")
}

/// Load both ground-effect DBCs off the patch chain. A `doodadId` names a `GroundEffectDoodad`
/// row `ID`: 12340 has no `internalId` column, its doodad record is `ID`, `DoodadPath`, `Flags`.
pub fn load_ground_effect_catalog(chain: &mut Chain) -> Result<GroundEffectCatalog> {
    let doodads = {
        let bytes = chain
            .read_file(GROUND_EFFECT_DOODAD)
            .with_context(|| format!("reading {GROUND_EFFECT_DOODAD}"))?;
        let rs = parse(&bytes, doodad_schema(), "GroundEffectDoodad")?;
        let mut m = HashMap::with_capacity(rs.records().len());
        for r in rs.records() {
            if let (Some(id), Some(name)) = (u32_at(r, 0), str_at(&rs, r, 1)) {
                let leans = u32_at(r, 2).unwrap_or(0) & DOODAD_LEANS != 0;
                m.insert(
                    id,
                    DetailDoodad {
                        model: resolve_model(&name),
                        leans,
                    },
                );
            }
        }
        m
    };

    let bytes = chain
        .read_file(GROUND_EFFECT_TEXTURE)
        .with_context(|| format!("reading {GROUND_EFFECT_TEXTURE}"))?;
    let rs = parse(
        &bytes,
        ground_effect_texture_schema(),
        "GroundEffectTexture",
    )?;
    let mut effects = HashMap::new();
    let mut bare = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        let mut slots: [Option<DetailDoodad>; 4] = Default::default();
        for (i, slot) in slots.iter_mut().enumerate() {
            let d = u32_at(r, GET_DOODAD + i).unwrap_or(0);
            if !is_no_doodad(d) {
                *slot = doodads.get(&d).cloned();
            }
        }
        let density = u32_at(r, GET_DENSITY).unwrap_or(0);
        if slots.iter().all(Option::is_none) {
            bare.insert(id, density); // a terrain-type row: footsteps and sound, no doodads
            continue;
        }
        let weights = std::array::from_fn(|i| u32_at(r, GET_WEIGHT + i).unwrap_or(0));
        effects.insert(
            id,
            GroundEffect {
                doodads: slots,
                pattern: slot_pattern(weights),
                density,
            },
        );
    }
    Ok(GroundEffectCatalog { effects, bare })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_model_forces_detail_m2_path() {
        assert_eq!(
            resolve_model("ElwGra01.mdl"),
            "World\\NoDXT\\Detail\\ElwGra01.m2"
        );
        assert_eq!(
            resolve_model("ElwFlo01.MDX"),
            "World\\NoDXT\\Detail\\ElwFlo01.m2"
        );
    }

    #[test]
    fn no_doodad_sentinels() {
        assert!(is_no_doodad(0));
        assert!(!is_no_doodad(1));
        assert!(!is_no_doodad(798));
    }

    #[test]
    fn noise_table_is_a_permutation() {
        let mut seen = [false; 256];
        for &b in &GROUND_EFFECT_NOISE {
            seen[b as usize] = true;
        }
        assert!(
            seen.iter().all(|&s| s),
            "noise table must be a 0..255 permutation"
        );
    }

    #[test]
    fn randomizer_is_deterministic_and_bounded() {
        let (mut a, mut b) = (
            BlizzardRandomizer::new(0x0030_0020),
            BlizzardRandomizer::new(0x0030_0020),
        );
        for _ in 0..1000 {
            assert_eq!(a.shuffle(), b.shuffle());
        }
        assert_ne!(
            BlizzardRandomizer::new(1).shuffle(),
            BlizzardRandomizer::new(2).shuffle()
        );
        let mut r = BlizzardRandomizer::new(12345);
        for _ in 0..10_000 {
            let c = r.signed_unit();
            assert!((-1.0..1.0).contains(&c), "signed_unit out of range: {c}");
        }
    }

    // The expected tufts below are what 12340's own code (`0x7d3390`, `0x7b31e0`, `0x7b1b50`)
    // makes of the same chunk.

    /// The chunk the tests scatter over: `(2, 14)` of tile `(33, 27)`, its corner at the origin and
    /// its heights a fixed jumble of up to 22 steps of `step` yards.
    fn chunk(step: f32, layers: &[u32], layer_of: impl Fn(usize) -> u8) -> ChunkMesh {
        let positions = (0..145)
            .map(|k| {
                let (row, col) = (k / 17, k % 17);
                // The nine corners of a row, then its eight centres half a cell on.
                let (south, east) = if col < 9 {
                    (row as f32, col as f32)
                } else {
                    (row as f32 + 0.5, (col - 9) as f32 + 0.5)
                };
                let z = ((k * k * 7 + k * 13) % 23) as f32 * step;
                [-south * UNIT_SIZE, -east * UNIT_SIZE, z]
            })
            .collect();
        ChunkMesh {
            positions,
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: vec![String::new(); layers.len()],
            layer_effect_ids: layers.to_vec(),
            layer_flags: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: std::array::from_fn(layer_of),
            no_effect_doodad: [false; 64],
            index_x: 2,
            index_y: 14,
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

    const GENTLE: f32 = 0.125;
    const STEEP: f32 = 0.375;

    /// A catalog whose effect 1 has the models `"1"` to `"4"`, or none for a space.
    fn catalog(
        models: &str,
        weights: [u32; 4],
        density: u32,
        leaning: &str,
    ) -> GroundEffectCatalog {
        let mut names = models.chars();
        let doodads = std::array::from_fn(|_| {
            names.next().filter(|&c| c != ' ').map(|c| DetailDoodad {
                model: c.to_string(),
                leans: leaning.contains(c),
            })
        });
        let effect = GroundEffect {
            doodads,
            pattern: slot_pattern(weights),
            density,
        };
        GroundEffectCatalog {
            effects: HashMap::from([(1, effect)]),
            bare: HashMap::new(),
        }
    }

    fn sized(vertices: u32, indices: u32, texture: &str) -> Option<DetailModelSize> {
        Some(DetailModelSize {
            vertices,
            indices,
            texture: texture.into(),
        })
    }

    /// The tufts of `chunk` over `cells` cells.
    fn tufts<'c>(
        chunk: &ChunkMesh,
        catalog: &'c GroundEffectCatalog,
        cells: u32,
        size: impl FnMut(&'c str) -> Option<DetailModelSize>,
    ) -> Vec<GroundDoodadPlacement<'c>> {
        let scale = cells as f32 / FRILL_DENSITY as f32;
        scatter_ground_doodads(chunk, catalog, 33, 27, scale, size)
    }

    fn models(tufts: &[GroundDoodadPlacement]) -> String {
        tufts.iter().map(|t| t.model).collect()
    }

    fn assert_near(got: &[f32], want: &[f32], what: &str) {
        assert!(
            got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3),
            "{what}: {got:?}, 12340 has {want:?}"
        );
    }

    /// Model, position, yaw, scale and ground normal.
    type Tuft = (&'static str, [f32; 3], f32, f32, [f32; 3]);

    fn assert_tuft(got: &GroundDoodadPlacement, want: Tuft) {
        let (model, position, yaw, scale, normal) = want;
        assert_eq!(got.model, model);
        assert_near(&got.position, &position, "position");
        assert_near(&[got.yaw, got.scale], &[yaw, scale], "yaw and scale");
        assert_near(&got.normal, &normal, "normal");
    }

    #[test]
    fn tufts_stand_where_12340_puts_them() {
        let cat = catalog("1234", [1; 4], 3, "");
        let ground = chunk(GENTLE, &[1], |_| 0);
        let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        assert_eq!(
            models(&out),
            "123234341412123234341412123234341412123234341412"
        );
        #[rustfmt::skip]
        let want: [Tuft; 4] = [
            ("1", [-4.5251, -17.5502, 0.8734], 1.0027, 1.0766, [0.4982, 0.3558, 0.7907]),
            ("2", [-6.0386, -18.9155, 2.4413], 1.5158, 1.3136, [0.4982, 0.3558, 0.7907]),
            ("3", [-7.9612, -18.7756, 2.7053], 5.1298, 0.8645, [0.1191, 0.0, 0.9929]),
            ("2", [-10.9174, -25.6953, 0.8199], 0.8588, 1.3218, [-0.3340, 0.1670, 0.9277]),
        ];
        for (got, want) in out.iter().zip(want) {
            assert_tuft(got, want);
        }
        assert_tuft(
            &out[47],
            (
                "2",
                [-27.9, -5.1788, 0.6347],
                5.9271,
                0.9355,
                [0.2522, -0.2522, 0.9342],
            ),
        );
    }

    /// Ground with a normal z below 0.4 has no tuft, and the refused tuft draws no yaw and scale,
    /// so the later ones stand elsewhere than on the gentle ground.
    #[test]
    fn steep_ground_stays_bare() {
        let cat = catalog("1234", [1; 4], 3, "");
        let ground = chunk(STEEP, &[1], |_| 0);
        let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        assert_eq!(models(&out), "2341412123234341412123234341412123341412");
        assert_tuft(
            &out[0],
            (
                "2",
                [-12.3965, -26.0052, 1.5977],
                3.1802,
                1.2711,
                [-0.2806, 0.7296, 0.6236],
            ),
        );
        // An even slope, just under the limit and just over it (normal z 0.4008 and 0.3992).
        for (slope, placed) in [(2.286_f32, 48), (2.297, 0)] {
            let mut ground = chunk(0.0, &[1], |_| 0);
            for p in &mut ground.positions {
                p[2] = -p[0] * slope;
            }
            let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
            assert_eq!(out.len(), placed, "slope {slope}");
        }
    }

    /// A row without a model takes its turns, 8 for a density of 0, and an empty slot takes one:
    /// each draws a position. An effect with no row takes none.
    #[test]
    fn rows_and_slots_without_a_model_still_draw() {
        let mut cat = catalog("12 4", [1; 4], 3, "");
        cat.bare = HashMap::from([(2, 5), (3, 0)]);
        let ground = chunk(GENTLE, &[1, 2, 3, 9], |k| (k & 3) as u8);
        let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        assert_eq!(models(&out), "12121224");
        #[rustfmt::skip]
        let want: Tuft = ("1", [-9.5439, -1.5038, 0.2394], 4.3441, 1.2805, [-0.3415, 0.3415, 0.8756]);
        assert_tuft(&out[2], want);
        #[rustfmt::skip]
        let want: Tuft = ("4", [-23.1804, -0.1154, 1.3141], 0.0505, 0.9391, [-0.5039, -0.2016, 0.8399]);
        assert_tuft(&out[7], want);
    }

    /// The turns go through the slots by their weights: of the stock rows only 72982 has other
    /// weights than equal ones, `1, 2, 3, 1`.
    #[test]
    fn a_rows_weights_decide_the_turns() {
        assert_eq!(slot_pattern([1; 4])[..8], [0, 1, 2, 3, 0, 1, 2, 3]);
        let ground = chunk(0.0, &[1], |_| 0);
        let cat = catalog("1234", [1, 2, 3, 1], 16, "");
        let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        assert_eq!(
            models(&out)[..64],
            *"1334323312241244334323312241244134323312241244134323312241244133"
        );
        // Weights of more than a round, and of 0.
        let cat = catalog("1234", [0, 25, 7, 0], 16, "");
        let out = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        assert_eq!(
            models(&out)[..64],
            *"2233233223223223233233223223223233233223223223223233223223223223"
        );
    }

    /// A leaning tuft stands on the ground's normal, mirrored, and turns as the first leaning tuft
    /// on its triangle does until another cell has one; an upright tuft keeps its own yaw.
    #[test]
    fn leaning_tufts_follow_the_ground() {
        let cat = catalog("1212", [1; 4], 8, "1");
        let ground = chunk(GENTLE, &[1], |_| 0);
        let out = tufts(&ground, &cat, 16, |_| sized(3, 3, "a"));
        assert_eq!(out.len(), 128);
        assert!(out.iter().all(|t| t.leans == (t.model == "1")));
        // Which tuft, the yaw it is drawn with, its own X and Y axes, and its Z, the normal.
        #[rustfmt::skip]
        let want = [
            // The first two tufts, on two triangles of one cell.
            (0, 1.0027, [-0.4665, 0.8787, -0.1015], [0.7309, 0.3184, -0.6037], [0.4982, 0.3558, 0.7907]),
            (2, 5.1298, [-0.4025, -0.9141, 0.0483], [-0.9076, 0.4054, 0.1089], [0.1191, 0.0, 0.9929]),
            // On the first one's triangle: its own yaw would be 2.1152.
            (4, 1.0027, [-0.4665, 0.8787, -0.1015], [0.7309, 0.3184, -0.6037], [0.4982, 0.3558, 0.7907]),
            // On a triangle that had a tuft before other cells had theirs.
            (100, 3.7457, [0.8151, -0.4878, 0.3125], [-0.5625, -0.7953, 0.2258], [-0.1384, 0.3598, 0.9227]),
        ];
        for (at, yaw, x, y, z) in want {
            assert_near(&[out[at].yaw], &[yaw], "yaw");
            for (axis, want) in out[at].axes().iter().zip([x, y, z]) {
                assert_near(axis, &want, "axis");
            }
        }
        // The upright tuft beside them.
        let (sin, cos) = out[1].yaw.sin_cos();
        assert_near(&[out[1].yaw], &[1.5158], "yaw");
        assert_near(&out[1].axes()[0], &[cos, sin, 0.0], "axis");
        assert_near(&out[1].axes()[2], &[0.0, 0.0, 1.0], "axis");
    }

    /// A chunk has four batches of `64 × cells` vertices and as many indices, at most 4096, each of
    /// one texture. What fits in none is left out.
    #[test]
    fn a_chunk_drops_the_tufts_its_batches_have_no_room_for() {
        let ground = chunk(GENTLE, &[1], |_| 0);
        let cat = catalog("1234", [1; 4], 12, "");
        let size = |model: &str| match model {
            "1" => sized(40, 60, "a"),
            "2" => sized(24, 36, "a"),
            "3" => sized(50, 30, "b"),
            _ => sized(30, 90, "c"),
        };
        // 192, 288 and 3072 tufts are offered.
        assert_eq!(
            models(&tufts(&ground, &cat, 16, size)),
            "1234123412342341234123413412341234124123412312312312312323123123131231\
             212"
        );
        assert_eq!(
            models(&tufts(&ground, &cat, 24, size)),
            "1234123412342341234123413412341234124123412341231234123412342341234123\
             1312312312123123123123123123231231231121"
        );
        assert_eq!(
            models(&tufts(&ground, &cat, 256, size)),
            "1234123412342341234123413412341234124123412341231234123412342341234123\
             4134123412341241234123412312341234123423412341234134123412341241234123\
             4123123412341234234123412341341234123412123123123123123123231231231312\
             3123121231231231231231232312312313123123121231231231231231232312312313\
             1231231212121212"
        );
    }

    /// The total must stay under the room, so eight tufts of an eighth don't fit; and a new batch
    /// takes its first tuft without measuring it.
    #[test]
    fn a_batch_stays_under_its_room_but_for_its_first_tuft() {
        let ground = chunk(GENTLE, &[1], |_| 0);
        let cat = catalog("1111", [1; 4], 8, "");
        for (vertices, indices) in [(128, 3), (4, 128)] {
            let out = tufts(&ground, &cat, 16, |_| sized(vertices, indices, "a"));
            assert_eq!(out.len(), 28, "{vertices} vertices, {indices} indices");
        }
        let cat = catalog("1212", [1; 4], 3, "");
        let out = tufts(&ground, &cat, 16, |model| {
            if model == "1" {
                sized(1024, 12, "a")
            } else {
                sized(12, 1030, "b")
            }
        });
        assert_eq!(models(&out), "1212");
        // Neither fits a second time: each tuft opens a batch, in turn.
        let batches: Vec<usize> = out.iter().map(|t| t.batch).collect();
        assert_eq!(batches, [0, 1, 2, 3]);
    }

    /// A model that doesn't load leaves the other tufts where they are, and takes no room.
    #[test]
    fn a_model_that_does_not_load_only_leaves_itself_out() {
        let ground = chunk(GENTLE, &[1], |_| 0);
        let cat = catalog("1234", [1; 4], 3, "");
        let all = tufts(&ground, &cat, 16, |_| sized(10, 12, "a"));
        let out = tufts(&ground, &cat, 16, |model| {
            if model == "2" {
                None
            } else {
                sized(10, 12, "a")
            }
        });
        let rest: Vec<_> = all.iter().filter(|t| t.model != "2").collect();
        assert_eq!(out.len(), rest.len());
        for (got, want) in out.iter().zip(rest) {
            assert_eq!((got.position, got.yaw), (want.position, want.yaw));
        }
    }

    /// The stock tables: only rows with a model are effects, and the others keep their density.
    #[test]
    fn stock_rows_keep_their_models_weights_and_flags() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_ground_effect_catalog(&mut chain).expect("load the catalog");
        assert_eq!((cat.len(), cat.bare.len()), (892, 24_089));
        assert!(cat.bare.keys().all(|&id| cat.effect(id).is_none()));
        let effects = || cat.effects.values();
        assert!(effects().all(|e| !e.models().is_empty()));
        let leaning: std::collections::HashSet<&str> = effects()
            .flat_map(|e| e.doodads.iter().flatten())
            .filter(|d| d.leans)
            .map(|d| d.model.as_str())
            .collect();
        assert_eq!(leaning.len(), 30);
        let row = cat.effect(72982).expect("row 72982");
        assert_eq!(row.pattern, slot_pattern([1, 2, 3, 1]));
        assert_eq!(row.density, 8);
    }

    /// Scatter a stock Northrend chunk at 16 cells and hold it against 12340: how many tufts find
    /// ground they can stand on, how many are kept and how many of those stand upright, and some
    /// of them, by their place in the list. Gives each tuft's batch, or nothing without the data.
    fn assert_stock_chunk(
        (tile_x, tile_y): (u32, u32),
        chunk: (u32, u32),
        counts: (usize, usize, usize),
        want: &[(usize, Tuft)],
    ) -> Vec<usize> {
        let data = crate::wow_data_or_skip!(Vec::new());
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_ground_effect_catalog(&mut chain).expect("load the catalog");
        let tile =
            crate::load_tile_mesh(&mut chain, "Northrend", tile_x, tile_y).expect("load the tile");
        let ground = tile
            .chunks
            .iter()
            .find(|c| (c.index_x, c.index_y) == chunk)
            .expect("the chunk");
        let mut offered = 0;
        let out = scatter_ground_doodads(ground, &cat, tile_x, tile_y, 1.0, |path| {
            offered += 1;
            Some(load_detail_model(&chain, path).expect("load the model").1)
        });
        let upright = out.iter().filter(|t| !t.leans).count();
        assert_eq!((offered, out.len(), upright), counts);
        for &(at, (model, position, yaw, scale, normal)) in want {
            let got = &out[at];
            assert_eq!(got.model, format!("{DETAIL_DIR}{model}.m2"), "tuft {at}");
            assert_near(&[got.yaw, got.scale], &[yaw, scale], "yaw and scale");
            assert_near(&got.normal, &normal, "normal");
            // World coordinates in f32 are good to a few thousandths here.
            assert!(
                got.position
                    .iter()
                    .zip(position)
                    .all(|(g, w)| (g - w).abs() < 0.01),
                "{:?} is not {position:?}",
                got.position
            );
        }
        out.iter().map(|t| t.batch).collect()
    }

    /// How many tufts each batch has, in the order the batches opened.
    fn batch_sizes(batches: &[usize]) -> Vec<usize> {
        let mut sizes = vec![0; batches.iter().max().map_or(0, |b| b + 1)];
        for &b in batches {
            sizes[b] += 1;
        }
        sizes
    }

    /// The chunk under 4600 -4700: 12340 places 241 tufts and has room for 64 of them. Their
    /// models all lean.
    #[test]
    fn a_stock_chunk_over_its_room_matches_12340() {
        #[rustfmt::skip]
        let want = [
            (0, ("GHshrub03", [4568.761, -4704.017, 64.121], 1.5443, 0.9458, [0.1017, -0.3080, 0.9459])),
            (1, ("GHclov01", [4582.955, -4716.514, 62.130], 3.5384, 1.3233, [0.0221, -0.1406, 0.9898])),
            (63, ("GHshrub01", [4572.215, -4728.694, 60.747], 3.4682, 0.9694, [0.0124, -0.1625, 0.9866])),
        ];
        assert_stock_chunk((40, 23), (13, 6), (241, 64, 0), &want);
    }

    /// Upright and leaning tufts together, on nearly level ground too, and 26 left out for want of room.
    #[test]
    fn a_stock_chunk_of_upright_and_leaning_tufts_matches_12340() {
        #[rustfmt::skip]
        let want = [
            (3, ("ZDFlw01", [5704.452, -2133.019, 237.746], 3.6256, 0.9391, [0.0003, 0.0052, 1.0])),
            // The first tuft of the second batch.
            (46, ("ZDgra01", [5704.769, -2131.467, 237.737], 1.2091, 1.1874, [0.0003, 0.0052, 1.0])),
            // The last one, after a tuft that was left out; its own yaw would be 0.1005.
            (181, ("ZDgra01", [5718.105, -2115.891, 239.689], 4.3750, 1.2838, [-0.0935, -0.0296, 0.9952])),
        ];
        let batches = assert_stock_chunk((35, 21), (15, 4), (208, 182, 90), &want);
        if !batches.is_empty() {
            assert!(batches[..46].iter().all(|&b| b == 0), "{batches:?}");
            assert_eq!(batches[46], 1, "the first tuft of the second batch");
        }
    }

    /// Leaning tufts share a yaw within a batch, not within the chunk: here one texture fills
    /// three batches, and the second starts again on triangles the first had tufts on.
    #[test]
    fn leaning_tufts_share_a_yaw_only_within_their_batch() {
        #[rustfmt::skip]
        let want = [
            (0, ("DslBon05", [3772.236, 3406.812, 78.853], 4.6315, 0.9024, [0.0560, -0.0560, 0.9969])),
            (1, ("DslRoc01", [3774.045, 3405.394, 78.783], 4.6239, 0.9017, [0.0, 0.0, 1.0])),
            // On the first one's triangle: its own yaw would be 5.7030.
            (2, ("DslBon03", [3771.204, 3406.631, 78.900], 4.6315, 1.1913, [0.0560, -0.0560, 0.9969])),
            // In the second batch: the first one's yaw on this triangle is 5.8654.
            (41, ("DslBon05", [3791.458, 3426.507, 64.062], 4.6857, 0.7097, [0.0, 0.0, 1.0])),
        ];
        let batches = assert_stock_chunk((25, 24), (9, 14), (106, 106, 27), &want);
        if !batches.is_empty() {
            // 12340's batches, in the order they opened, each of one texture (`0x7b31e0`); a tuft
            // that fits goes back to the first one.
            assert_eq!(batch_sizes(&batches), [43, 41, 22]);
            assert_eq!(batches[..3], [0, 0, 0]);
            assert_eq!(batches[41], 1);
        }
    }
}
