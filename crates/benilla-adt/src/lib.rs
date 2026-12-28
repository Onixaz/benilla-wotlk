//! A reader for 3.3.5a's monolithic root ADTs: IFF chunks (a reversed magic, a `u32` size, the
//! payload) holding the asset names, the placements, the `MH2O` terrain liquid and 256 `MCNK`
//! terrain chunks.

use std::io::Cursor;

use benilla_bytes::{chunks, ByteExt};

/// A terrain vertex normal: three signed bytes, named `x, z, y` in disk order.
#[derive(Debug, Clone, Copy)]
pub struct VertexNormal {
    pub x: i8,
    pub z: i8,
    pub y: i8,
}

impl VertexNormal {
    /// `[x, y, z] / 127`, which is disk bytes `[b0, b2, b1]`; the terrain mesher swaps them back.
    pub fn to_normalized(&self) -> [f32; 3] {
        [
            f32::from(self.x) / 127.0,
            f32::from(self.y) / 127.0,
            f32::from(self.z) / 127.0,
        ]
    }
}

/// MCVT: 145 heights (9×9 outer + 8×8 inner, stride-17 interleave).
#[derive(Debug, Clone)]
pub struct McvtChunk {
    pub heights: Vec<f32>,
}

/// MCNR: one normal per MCVT vertex.
#[derive(Debug, Clone)]
pub struct McnrChunk {
    pub normals: Vec<VertexNormal>,
}

/// MCCV: one vertex colour per MCVT vertex, 4 bytes each in `D3DCOLOR` memory order (B, G, R, A),
/// which 12340 hands to a `PNC` map's terrain vertices (`0x7c4620`).
#[derive(Debug, Clone)]
pub struct MccvChunk {
    pub colors: Vec<[u8; 4]>,
}

impl MccvChunk {
    /// Vertex `i`'s colour as `[r, g, b, a]`.
    pub fn rgba(&self, i: usize) -> Option<[u8; 4]> {
        self.colors.get(i).map(|&[b, g, r, a]| [r, g, b, a])
    }
}

/// MCLY per-layer flags.
#[derive(Debug, Clone, Copy)]
pub struct MclyFlags {
    pub value: u32,
}

impl MclyFlags {
    /// Bits 0 to 7, which move and light the layer (`0x7d2e10`, `0x7d2ea5`): `0x40` it slides,
    /// bits 0-2 the direction, clockwise from north in steps of 45°, bits 3-5 the speed; `0x80`
    /// it takes no light.
    pub fn motion_and_light(&self) -> u8 {
        self.value.to_le_bytes()[0]
    }

    /// Bit 9 (0x200): the layer's MCAL alpha map is RLE-compressed.
    pub fn alpha_map_compressed(&self) -> bool {
        self.value & 0x200 != 0
    }

    /// Bit 10 (0x400): the layer draws as a reflection cube map (`0x7b931a`).
    pub fn cube_reflection(&self) -> bool {
        self.value & 0x400 != 0
    }
}

/// MCLY: one texture layer (16 bytes on disk).
#[derive(Debug, Clone)]
pub struct MclyLayer {
    pub texture_id: u32,
    pub flags: MclyFlags,
    pub offset_in_mcal: u32,
    pub effect_id: u32,
}

/// MCLY: the chunk's texture layers (0–4; layer 0 is the opaque base).
#[derive(Debug, Clone)]
pub struct MclyChunk {
    pub layers: Vec<MclyLayer>,
}

/// MCAL: raw alpha-map bytes (indexed per layer via [`MclyLayer::offset_in_mcal`]).
#[derive(Debug, Clone)]
pub struct McalChunk {
    pub data: Vec<u8>,
}

/// MCSH: a 64×64 1-bit baked shadow map (512 bytes).
#[derive(Debug, Clone)]
pub struct McshChunk {
    pub shadow_map: Vec<u8>,
}

impl McshChunk {
    /// Whether texel `(x, y)` (column, row; both 0..63) is shadowed.
    pub fn is_shadowed(&self, x: usize, y: usize) -> bool {
        if x >= 64 || y >= 64 {
            return false;
        }
        let byte = self.shadow_map.get(y * 8 + x / 8).copied().unwrap_or(0);
        (byte >> (x % 8)) & 1 != 0
    }
}

/// One MCLQ liquid vertex, 8 bytes: 4 union bytes and an absolute height. The union follows the
/// block type's vertex format: a depth byte for water and ocean, a UV pair for magma and slime
/// (`0x8a3200`-`0x8a3250`).
#[derive(Debug, Clone, Copy)]
pub struct LiquidVertex {
    pub union_data: [u8; 4],
    pub height: f32,
}

impl LiquidVertex {
    /// The water or ocean depth byte (union byte 0, `0x8a3220`).
    pub fn depth_byte(&self) -> u8 {
        self.union_data[0]
    }

    /// A magma block's authored `(s, t)`, two little-endian `u16`s (`0x8a3250`) the vertex fill
    /// scales by 3/256 into its UV (`0x7ce390`). The field is world-continuous, so lava tiles
    /// seamlessly across MCNK borders.
    pub fn texcoords(&self) -> [u16; 2] {
        [
            u16::from_le_bytes([self.union_data[0], self.union_data[1]]),
            u16::from_le_bytes([self.union_data[2], self.union_data[3]]),
        ]
    }
}

/// One MCLQ liquid block: a 9×9 absolute-height grid and an 8×8 cell-flag grid. An MCNK carries
/// one per set liquid header bit, back to back, and 12340 makes each a liquid of `LiquidType`
/// `slot + 1` (`0x7c5690`); a cell is wet where its nibble is not `0xf` and shares that type's
/// class (`0x7ce180`).
#[derive(Debug, Clone)]
pub struct MclqChunk {
    /// Which liquid header bit (2–5) this block answers, as 0–3.
    pub slot: u8,
    pub min_height: f32,
    pub max_height: f32,
    pub vertices: Vec<LiquidVertex>,
    /// Per-cell flags, row-major 8×8: the low nibble is the liquid type (`0xf` dry); `0x40` and
    /// `0x80` are unread.
    pub tile_flags: [u8; 64],
}

/// One MH2O liquid instance (`SMLiquidInstance`, 24 bytes): a `width`×`height` tile rectangle at
/// `(x_offset, y_offset)` in its chunk's 8×8 cells, over a `(width+1)`×`(height+1)` vertex grid,
/// row-major (`0x7cdf80`).
#[derive(Debug, Clone)]
pub struct Mh2oInstance {
    /// The `LiquidType.dbc` id.
    pub liquid_type: u16,
    /// The instance's own vertex format, which the accessors read (`0x8a3130`).
    pub vertex_format: u16,
    pub min_height: f32,
    pub max_height: f32,
    /// First tile column, stepping east (−Y).
    pub x_offset: u8,
    /// First tile row, stepping south (−X).
    pub y_offset: u8,
    pub width: u8,
    pub height: u8,
    /// Per tile, row-major over `width`×`height`: the exists bitmap, LSB first (`0x95da20`); all
    /// set where the instance stores none (`0x8a3110`).
    pub exists: Vec<bool>,
    /// The vertex data from the instance's offset, as long as its format stores; `None` where the
    /// offset is 0.
    vertex_data: Option<Vec<u8>>,
}

impl Mh2oInstance {
    /// Vertices in the grid, `(width+1)·(height+1)`.
    pub fn vertex_count(&self) -> usize {
        (usize::from(self.width) + 1) * (usize::from(self.height) + 1)
    }

    /// Vertex `i`'s height: a stored `f32` under formats 0 and 1, otherwise 0 (`0x8a3130`).
    pub fn height_at(&self, i: usize) -> f32 {
        match (&self.vertex_data, self.vertex_format) {
            (Some(d), 0 | 1) => d.f32_at(i * 4).unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Vertex `i`'s depth byte: after the heights under format 0, the data itself under format 2
    /// (`0xff` with none), otherwise 0 (`0x8a3160`).
    pub fn depth_at(&self, i: usize) -> u8 {
        match (&self.vertex_data, self.vertex_format) {
            (Some(d), 0) => d.u8_at(self.vertex_count() * 4 + i).unwrap_or(0),
            (Some(d), 2) => d.u8_at(i).unwrap_or(0),
            (None, 2) => 0xff,
            _ => 0,
        }
    }

    /// Vertex `i`'s `u16` texture coordinate pair, after the heights under format 1, otherwise
    /// `(0, 0)` (`0x8a31b0`).
    pub fn texcoord_at(&self, i: usize) -> [u16; 2] {
        match (&self.vertex_data, self.vertex_format) {
            (Some(d), 1) => {
                let o = (self.vertex_count() + i) * 4;
                [d.u16_at(o).unwrap_or(0), d.u16_at(o + 2).unwrap_or(0)]
            }
            _ => [0, 0],
        }
    }
}

/// MCNK header flag bit 1: a chunk a mover may not enter, the bands along mountain rims such as
/// Searing Gorge's. The reference's header walk copies it to its chunk flag `0x40`.
pub const MCNK_IMPASSABLE: u32 = 0x2;

/// The MCNK header fields the renderer reads. The names mislead: `pred_tex` and `no_effect_doodad`
/// are the two halves of the predominant-texture map at `+0x40`, and `unknown_8bytes` is the real
/// noEffectDoodad at `+0x50`; the consumer reassembles them.
#[derive(Debug, Clone)]
pub struct McnkHeader {
    pub flags: u32,
    pub index_x: u32,
    pub index_y: u32,
    /// `AreaTable.dbc` id of the chunk's zone or subzone (`+0x34`).
    pub area_id: u32,
    pub holes_low_res: u16,
    /// How many entries MCSE holds (`+0x5c`, `0x7c3afb`).
    pub sound_emitters: u32,
    /// How many of MCRF's entries are MDDF indices (`+0x10`); the rest are MODF indices.
    pub doodad_refs: u32,
    /// How many MODF indices follow them in MCRF (`+0x38`).
    pub map_object_refs: u32,
    pub pred_tex: [u8; 8],
    pub no_effect_doodad: [u8; 8],
    pub unknown_8bytes: [u8; 8],
    pub position: [f32; 3],
}

impl McnkHeader {
    /// Whether the raw header sets [`MCNK_IMPASSABLE`], which covers the whole 33.333 yd chunk.
    pub fn impassable(&self) -> bool {
        self.flags & MCNK_IMPASSABLE != 0
    }
}

/// One MCNK terrain chunk.
#[derive(Debug, Clone)]
pub struct McnkChunk {
    pub header: McnkHeader,
    pub heights: Option<McvtChunk>,
    pub normals: Option<McnrChunk>,
    pub layers: Option<MclyChunk>,
    pub alpha: Option<McalChunk>,
    pub shadow: Option<McshChunk>,
    pub vertex_colors: Option<MccvChunk>,
    /// The MCLQ liquid blocks in disk order: none on a dry chunk, two at a river mouth.
    pub liquids: Vec<MclqChunk>,
    /// MCRF in disk order: [`McnkHeader::doodad_refs`] MDDF indices, then
    /// [`McnkHeader::map_object_refs`] MODF indices; the chunks a placement reaches into.
    pub refs: Vec<u32>,
    /// MCSE in disk order: the sounds placed in the chunk.
    pub emitters: Vec<SoundEmitter>,
}

/// MCSE: a placed sound (28 bytes, `0x7c6060`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundEmitter {
    /// The `SoundEntries.dbc` id.
    pub kit: u32,
    /// In world coordinates, X north, Y west and Z up.
    pub position: [f32; 3],
    /// The direction the sound's cone faces; all 0 is no cone.
    pub direction: [f32; 3],
}

/// MDDF: a placed M2 doodad (36 bytes).
#[derive(Debug, Clone)]
pub struct DoodadPlacement {
    pub name_id: u32,
    pub unique_id: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: u16,
    pub flags: u16,
}

/// MODF: a placed WMO (64 bytes).
#[derive(Debug, Clone)]
pub struct WmoPlacement {
    pub name_id: u32,
    pub unique_id: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    /// The placement's box as the file stores it, min then max, y up (`0x20..0x38`).
    pub extents: [[f32; 3]; 2],
    pub flags: u16,
    pub doodad_set: u16,
    /// `WMOAreaTable.NameSetID`: which name and audio variant of the WMO this placement is
    /// (Northshire Abbey and Tyr's Hand Abbey are one WMO).
    pub name_set: u16,
}

/// A parsed monolithic root ADT.
#[derive(Debug, Clone)]
pub struct RootAdt {
    pub textures: Vec<String>,
    pub models: Vec<String>,
    pub wmos: Vec<String>,
    pub doodad_placements: Vec<DoodadPlacement>,
    pub wmo_placements: Vec<WmoPlacement>,
    pub mcnk_chunks: Vec<McnkChunk>,
    /// MH2O's instances per chunk, indexed `x + 16·y` like MCIN (`0x8a3070`); empty without MH2O.
    pub mh2o: Vec<Vec<Mh2oInstance>>,
    /// MFBO, the flight bounds: nine heights of the ceiling, then nine of the floor, on a 3×3
    /// grid over the tile; `None` without the chunk.
    pub flight_bounds: Option<[[i16; 9]; 2]>,
    /// MHDR byte `0x30`: the MCSH shadow reduction exponent the reference shifts the shadow
    /// texel index and row stride right by (`0x7a06a0`).
    pub shadow_shift: u8,
}

impl RootAdt {
    /// The MH2O instances of the chunk at `(index_x, index_y)`, in layer order.
    pub fn mh2o_instances(&self, index_x: u32, index_y: u32) -> &[Mh2oInstance] {
        self.mh2o
            .get((index_x + 16 * index_y) as usize)
            .map_or(&[], Vec::as_slice)
    }
}

/// A parsed ADT: the monolithic root.
#[derive(Debug, Clone)]
pub enum ParsedAdt {
    Root(Box<RootAdt>),
}

/// ADT parse error.
#[derive(Debug)]
pub enum Error {
    Truncated(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated(w) => write!(f, "truncated ADT: {w}"),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// The NUL-terminated string at `offset`: an MMDX or MWMO name by its MMID or MWID offset.
fn cstring_at(blob: &[u8], offset: usize) -> String {
    let end = blob[offset.min(blob.len())..]
        .iter()
        .position(|&c| c == 0)
        .map(|p| offset + p)
        .unwrap_or(blob.len());
    String::from_utf8_lossy(&blob[offset.min(blob.len())..end]).into_owned()
}

/// Parse a monolithic ADT; the cursor's position is ignored.
pub fn parse_adt(cursor: &mut Cursor<&[u8]>) -> Result<ParsedAdt> {
    let b: &[u8] = cursor.get_ref();

    let mut textures = Vec::new();
    let mut mmdx = Vec::new();
    let mut mmid: Vec<u32> = Vec::new();
    let mut mwmo = Vec::new();
    let mut mwid: Vec<u32> = Vec::new();
    let mut doodad_placements = Vec::new();
    let mut wmo_placements = Vec::new();
    let mut mcnk_chunks = Vec::new();
    let mut mh2o = Vec::new();
    let mut flight_bounds = None;
    let mut shadow_shift = 0u8;

    for (magic, data) in chunks(b) {
        match &magic {
            b"RDHM" => shadow_shift = data.u8_at(0x30).unwrap_or(0), // MHDR
            b"XETM" => textures = split_strings(data),               // MTEX
            b"XDMM" => mmdx = data.to_vec(),                         // MMDX (blob)
            b"DIMM" => mmid = read_u32_list(data, "MMID")?,          // MMID (offsets)
            b"OMWM" => mwmo = data.to_vec(),                         // MWMO (blob)
            b"DIWM" => mwid = read_u32_list(data, "MWID")?,          // MWID (offsets)
            b"FDDM" => doodad_placements = read_mddf(data)?,         // MDDF
            b"FDOM" => wmo_placements = read_modf(data)?,            // MODF
            b"KNCM" => mcnk_chunks.push(read_mcnk(data)?),           // MCNK
            b"O2HM" => mh2o = read_mh2o(data),                       // MH2O
            b"OBFM" => flight_bounds = read_mfbo(data),              // MFBO
            _ => {}
        }
    }

    // MDDF/MODF `name_id` indexes the MMID/MWID offset tables.
    let models = mmid
        .iter()
        .map(|&o| cstring_at(&mmdx, o as usize))
        .collect();
    let wmos = mwid
        .iter()
        .map(|&o| cstring_at(&mwmo, o as usize))
        .collect();

    Ok(ParsedAdt::Root(Box::new(RootAdt {
        textures,
        models,
        wmos,
        doodad_placements,
        wmo_placements,
        mcnk_chunks,
        mh2o,
        flight_bounds,
        shadow_shift,
    })))
}

/// MFBO: two planes of nine `i16`, the ceiling then the floor; `None` for a short payload.
fn read_mfbo(data: &[u8]) -> Option<[[i16; 9]; 2]> {
    let mut out = [[0i16; 9]; 2];
    for (p, plane) in out.iter_mut().enumerate() {
        for (i, h) in plane.iter_mut().enumerate() {
            *h = data.u16_at(18 * p + 2 * i)? as i16;
        }
    }
    Some(out)
}

/// MH2O's 256 chunk headers (`SMLiquidChunkDesc`, 12 bytes: instance offset, layer count,
/// attribute offset), offsets from the payload start (`0x7d6ef0`). An instance the payload cannot
/// hold ends its chunk's list, not the parse.
fn read_mh2o(data: &[u8]) -> Vec<Vec<Mh2oInstance>> {
    (0..256)
        .map(|c| {
            let (Some(ofs), Some(count)) = (data.u32_at(c * 12), data.u32_at(c * 12 + 4)) else {
                return Vec::new();
            };
            (0..count as usize)
                .map_while(|k| read_mh2o_instance(data, (ofs as usize).checked_add(k * 24)?))
                .collect()
        })
        .collect()
}

fn read_mh2o_instance(data: &[u8], o: usize) -> Option<Mh2oInstance> {
    let r = data.bytes_at(o, 24)?;
    let (width, height) = (r.u8_at(14)?, r.u8_at(15)?);
    let tiles = usize::from(width) * usize::from(height);
    let exists = match r.u32_at(16)? {
        0 => vec![true; tiles],
        ofs => {
            let bits = data.bytes_at(ofs as usize, tiles.div_ceil(8))?;
            (0..tiles)
                .map(|i| bits[i >> 3] & (1 << (i & 7)) != 0)
                .collect()
        }
    };
    let vertex_format = r.u16_at(2)?;
    let n = (usize::from(width) + 1) * (usize::from(height) + 1);
    let stored = match vertex_format {
        0 => n * 5,
        1 => n * 8,
        2 => n,
        _ => 0,
    };
    let vertex_data = match r.u32_at(20)? {
        0 => None,
        ofs => Some(data.bytes_at(ofs as usize, stored)?.to_vec()),
    };
    Some(Mh2oInstance {
        liquid_type: r.u16_at(0)?,
        vertex_format,
        min_height: r.f32_at(4)?,
        max_height: r.f32_at(8)?,
        x_offset: r.u8_at(12)?,
        y_offset: r.u8_at(13)?,
        width,
        height,
        exists,
        vertex_data,
    })
}

/// Split a NUL-separated, NUL-terminated string blob, dropping empties.
fn split_strings(blob: &[u8]) -> Vec<String> {
    blob.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

fn read_u32_list(data: &[u8], name: &'static str) -> Result<Vec<u32>> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|c| c.u32_at(0).ok_or(Error::Truncated(name)))
        .collect()
}

fn read_mddf(data: &[u8]) -> Result<Vec<DoodadPlacement>> {
    let mut out = Vec::new();
    for r in data.as_chunks::<36>().0 {
        out.push(DoodadPlacement {
            name_id: r.u32_at(0).ok_or(Error::Truncated("MDDF"))?,
            unique_id: r.u32_at(4).ok_or(Error::Truncated("MDDF"))?,
            position: [
                r.f32_at(8).ok_or(Error::Truncated("MDDF"))?,
                r.f32_at(12).ok_or(Error::Truncated("MDDF"))?,
                r.f32_at(16).ok_or(Error::Truncated("MDDF"))?,
            ],
            rotation: [
                r.f32_at(20).ok_or(Error::Truncated("MDDF"))?,
                r.f32_at(24).ok_or(Error::Truncated("MDDF"))?,
                r.f32_at(28).ok_or(Error::Truncated("MDDF"))?,
            ],
            scale: r.u16_at(32).ok_or(Error::Truncated("MDDF"))?,
            flags: r.u16_at(34).ok_or(Error::Truncated("MDDF"))?,
        });
    }
    Ok(out)
}

fn read_modf(data: &[u8]) -> Result<Vec<WmoPlacement>> {
    let mut out = Vec::new();
    for r in data.as_chunks::<64>().0 {
        out.push(WmoPlacement {
            name_id: r.u32_at(0).ok_or(Error::Truncated("MODF"))?,
            unique_id: r.u32_at(4).ok_or(Error::Truncated("MODF"))?,
            position: [
                r.f32_at(8).ok_or(Error::Truncated("MODF"))?,
                r.f32_at(12).ok_or(Error::Truncated("MODF"))?,
                r.f32_at(16).ok_or(Error::Truncated("MODF"))?,
            ],
            rotation: [
                r.f32_at(20).ok_or(Error::Truncated("MODF"))?,
                r.f32_at(24).ok_or(Error::Truncated("MODF"))?,
                r.f32_at(28).ok_or(Error::Truncated("MODF"))?,
            ],
            extents: [0x20, 0x2c].map(|o| [0, 4, 8].map(|k| r.f32_at(o + k).unwrap_or(0.0))),
            flags: r.u16_at(56).ok_or(Error::Truncated("MODF"))?,
            doodad_set: r.u16_at(58).ok_or(Error::Truncated("MODF"))?,
            name_set: r.u16_at(60).ok_or(Error::Truncated("MODF"))?,
            // 0x3E: a u16, unread.
        });
    }
    Ok(out)
}

/// Parse one MCNK: the 128-byte header, then the sub-chunks at the header's offsets.
fn read_mcnk(data: &[u8]) -> Result<McnkChunk> {
    if data.len() < 128 {
        return Err(Error::Truncated("MCNK header"));
    }
    let h = &data[..128];
    let header = McnkHeader {
        flags: h.u32_at(0x00).ok_or(Error::Truncated("MCNK header"))?,
        index_x: h.u32_at(0x04).ok_or(Error::Truncated("MCNK header"))?,
        index_y: h.u32_at(0x08).ok_or(Error::Truncated("MCNK header"))?,
        area_id: h.u32_at(0x34).ok_or(Error::Truncated("MCNK header"))?,
        holes_low_res: h.u16_at(0x3C).ok_or(Error::Truncated("MCNK header"))?,
        sound_emitters: h.u32_at(0x5C).ok_or(Error::Truncated("MCNK header"))?,
        doodad_refs: h.u32_at(0x10).ok_or(Error::Truncated("MCNK header"))?,
        map_object_refs: h.u32_at(0x38).ok_or(Error::Truncated("MCNK header"))?,
        pred_tex: h
            .bytes_at(0x40, 8)
            .ok_or(Error::Truncated("MCNK header"))?
            .try_into()
            .unwrap(),
        no_effect_doodad: h
            .bytes_at(0x48, 8)
            .ok_or(Error::Truncated("MCNK header"))?
            .try_into()
            .unwrap(),
        unknown_8bytes: h
            .bytes_at(0x50, 8)
            .ok_or(Error::Truncated("MCNK header"))?
            .try_into()
            .unwrap(),
        position: [
            h.f32_at(0x68).ok_or(Error::Truncated("MCNK header"))?,
            h.f32_at(0x6C).ok_or(Error::Truncated("MCNK header"))?,
            h.f32_at(0x70).ok_or(Error::Truncated("MCNK header"))?,
        ],
    };

    let mut chunk = McnkChunk {
        header,
        heights: None,
        normals: None,
        layers: None,
        alpha: None,
        shadow: None,
        vertex_colors: None,
        liquids: Vec::new(),
        refs: Vec::new(),
        emitters: Vec::new(),
    };

    // Sub-chunks sit at the header's offsets, not in sequence (AhnQiraj's are not contiguous).
    // An offset may count from the MCNK magic or from its data, so the reversed magic is checked
    // at both; yields the payload's `(start, size)`.
    let locate = |ofs: u32, magic: &[u8; 4]| -> Option<(usize, usize)> {
        if ofs == 0 {
            return None;
        }
        let ofs = ofs as usize;
        for hdr in [Some(ofs), ofs.checked_sub(8)].into_iter().flatten() {
            if data.bytes_at(hdr, 4) == Some(magic.as_slice()) {
                let size = data.u32_at(hdr + 4)?;
                return Some((hdr + 8, size as usize));
            }
        }
        None
    };
    // `locate` proves `start` in bounds; `len` is unvalidated, so the end saturates, then clamps.
    let slice = |start: usize, len: usize| &data[start..start.saturating_add(len).min(data.len())];

    if let Some((p, n)) = locate(
        h.u32_at(0x14).ok_or(Error::Truncated("MCNK header"))?,
        b"TVCM",
    )
    .filter(|&(_, n)| n > 0)
    {
        let sub = slice(p, n);
        let mut heights = Vec::new();
        for i in 0..145.min(sub.len() / 4) {
            heights.push(sub.f32_at(i * 4).ok_or(Error::Truncated("MCVT"))?);
        }
        chunk.heights = Some(McvtChunk { heights });
    }
    if let Some((p, n)) = locate(
        h.u32_at(0x20).ok_or(Error::Truncated("MCNK header"))?,
        b"FRCM",
    ) {
        let sub = slice(p, n);
        let count = (chunk.header.doodad_refs as usize)
            .saturating_add(chunk.header.map_object_refs as usize)
            .min(sub.len() / 4);
        for i in 0..count {
            chunk
                .refs
                .push(sub.u32_at(i * 4).ok_or(Error::Truncated("MCRF"))?);
        }
    }
    if let Some((p, n)) = locate(
        h.u32_at(0x18).ok_or(Error::Truncated("MCNK header"))?,
        b"RNCM",
    )
    .filter(|&(_, n)| n > 0)
    {
        let sub = slice(p, n);
        let mut normals = Vec::new();
        for i in 0..145.min(sub.len() / 3) {
            normals.push(VertexNormal {
                x: sub.u8_at(i * 3).ok_or(Error::Truncated("MCNR"))? as i8,
                z: sub.u8_at(i * 3 + 1).ok_or(Error::Truncated("MCNR"))? as i8,
                y: sub.u8_at(i * 3 + 2).ok_or(Error::Truncated("MCNR"))? as i8,
            });
        }
        chunk.normals = Some(McnrChunk { normals });
    }
    if let Some((p, n)) = locate(
        h.u32_at(0x1C).ok_or(Error::Truncated("MCNK header"))?,
        b"YLCM",
    )
    .filter(|&(_, n)| n > 0)
    {
        let mut layers = Vec::new();
        for l in slice(p, n).as_chunks::<16>().0 {
            layers.push(MclyLayer {
                texture_id: l.u32_at(0).ok_or(Error::Truncated("MCLY"))?,
                flags: MclyFlags {
                    value: l.u32_at(4).ok_or(Error::Truncated("MCLY"))?,
                },
                offset_in_mcal: l.u32_at(8).ok_or(Error::Truncated("MCLY"))?,
                effect_id: l.u32_at(12).ok_or(Error::Truncated("MCLY"))?,
            });
        }
        chunk.layers = Some(MclyChunk { layers });
    }
    // MCAL's length is the header's `size_alpha`, not the sub-chunk's own size: they differ on some
    // files (AhnQiraj).
    if let Some((p, _)) = locate(
        h.u32_at(0x24).ok_or(Error::Truncated("MCNK header"))?,
        b"LACM",
    ) {
        let size_alpha = h.u32_at(0x28).ok_or(Error::Truncated("MCNK header"))? as usize;
        chunk.alpha = Some(McalChunk {
            data: slice(p, size_alpha).to_vec(),
        });
    }
    if let Some((p, n)) = locate(
        h.u32_at(0x2C).ok_or(Error::Truncated("MCNK header"))?,
        b"HSCM",
    )
    .filter(|&(_, n)| n > 0)
    {
        let sub = slice(p, n);
        let mut shadow_map = vec![0u8; 512];
        let k = sub.len().min(512);
        shadow_map[..k].copy_from_slice(&sub[..k]);
        chunk.shadow = Some(McshChunk { shadow_map });
    }
    // MCCV at the header's `0x74`, 145 colours (`0x7c3a10` keeps its payload).
    if let Some((p, n)) = locate(
        h.u32_at(0x74).ok_or(Error::Truncated("MCNK header"))?,
        b"VCCM",
    )
    .filter(|&(_, n)| n > 0)
    {
        let sub = slice(p, n);
        let colors = sub.as_chunks::<4>().0.iter().take(145).copied().collect();
        chunk.vertex_colors = Some(MccvChunk { colors });
    }
    // MCSE at the header's `0x58`, kept only when the header counts any (`0x7c3afb`).
    if let Some((p, n)) = locate(
        h.u32_at(0x58).ok_or(Error::Truncated("MCNK header"))?,
        b"ESCM",
    ) {
        let count = chunk.header.sound_emitters as usize;
        chunk.emitters = read_mcse(slice(p, n), count);
    }
    // MCLQ's length is the header's `size_liquid` too: its own declared size is always 0. The
    // reference takes the blocks only past 8 bytes (`0x7c3a10`).
    let size_liquid = h.u32_at(0x64).ok_or(Error::Truncated("MCNK header"))? as usize;
    if let Some((p, _)) = locate(
        h.u32_at(0x60).ok_or(Error::Truncated("MCNK header"))?,
        b"QLCM",
    )
    .filter(|_| size_liquid > 8)
    {
        chunk.liquids = read_mclq_blocks(slice(p, size_liquid), chunk.header.flags);
    }

    Ok(chunk)
}

/// The first `count` MCSE entries `sub` holds whole.
fn read_mcse(sub: &[u8], count: usize) -> Vec<SoundEmitter> {
    let entry = |e: &[u8; 28]| {
        let f = |i: usize| e.f32_at(4 + i * 4);
        Some(SoundEmitter {
            kit: e.u32_at(0)?,
            position: [f(0)?, f(1)?, f(2)?],
            direction: [f(3)?, f(4)?, f(5)?],
        })
    };
    let entries = sub.as_chunks::<28>().0;
    entries.iter().take(count).filter_map(entry).collect()
}

/// Bytes per MCLQ block: `{f32 min, f32 max, 81×8B verts, 64B cell flags, u32 nFlow, 2×40B flow}`.
const MCLQ_BLOCK: usize = 0x324;
/// Read the packed MCLQ blocks, one per set liquid header bit 2–5 in bit order (`0x7c5690`),
/// stopping at the first one the payload cannot hold.
fn read_mclq_blocks(sub: &[u8], mcnk_flags: u32) -> Vec<MclqChunk> {
    let mut out = Vec::new();
    for slot in (0..4u8).filter(|s| mcnk_flags & (4 << s) != 0) {
        let Some(rest) = sub.get(out.len() * MCLQ_BLOCK..) else {
            break;
        };
        match read_mclq_block(rest, slot) {
            Some(b) => out.push(b),
            None => break,
        }
    }
    out
}

/// Too-short MCLQ data is no liquid, not an error. The minimum stops short of [`MCLQ_BLOCK`]: the
/// trailing flow data is unread.
fn read_mclq_block(sub: &[u8], slot: u8) -> Option<MclqChunk> {
    const NEED: usize = 8 + 81 * 8 + 64;
    if sub.len() < NEED {
        return None;
    }
    let min_height = sub.f32_at(0)?;
    let max_height = sub.f32_at(4)?;
    let mut vertices = Vec::with_capacity(81);
    for i in 0..81 {
        let o = 8 + i * 8;
        vertices.push(LiquidVertex {
            union_data: sub.bytes_at(o, 4)?.try_into().ok()?,
            height: sub.f32_at(o + 4)?,
        });
    }
    let tile_flags = sub.bytes_at(8 + 81 * 8, 64)?.try_into().ok()?;
    Some(MclqChunk {
        slot,
        min_height,
        max_height,
        vertices,
        tile_flags,
    })
}

mod combined_alpha;
pub use combined_alpha::CombinedAlphaMap;

#[cfg(test)]
mod tests {
    use super::*;

    /// Build one IFF chunk: reversed magic + `u32` size + payload.
    fn chunk(magic: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(magic);
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    /// An MCNK header and one MCVT after it, the `0x14` offset pointing at MCVT's magic, 128 in.
    fn mcnk_with_mcvt() -> Vec<u8> {
        let mut data = vec![0u8; 128];
        data[0x14..0x18].copy_from_slice(&128u32.to_le_bytes());
        let heights: Vec<u8> = (0..145u32).flat_map(|i| (i as f32).to_le_bytes()).collect();
        data.extend(chunk(b"TVCM", &heights));
        data
    }

    fn parse(bytes: &[u8]) -> Result<ParsedAdt> {
        parse_adt(&mut Cursor::new(bytes))
    }

    /// The low byte of a layer's flags, with the higher ones (`0x100` alpha, `0x400` cube) left out.
    #[test]
    fn a_layers_motion_and_light_are_the_low_byte() {
        let flags = |value| MclyFlags { value }.motion_and_light();
        assert_eq!(flags(0x1ea), 0xea);
        assert_eq!(flags(0x580), 0x80);
        assert_eq!(flags(0xffff_ff00), 0);
    }

    /// MHDR byte `0x30` (`0x7a06a0`): the shadow reduction exponent, 0 without the chunk or byte.
    #[test]
    fn mhdr_byte_30_is_the_shadow_shift() {
        let mut mhdr = vec![0u8; 0x40];
        mhdr[0x30] = 2;
        let ParsedAdt::Root(root) = parse(&chunk(b"RDHM", &mhdr)).expect("parses");
        assert_eq!(root.shadow_shift, 2);
        let ParsedAdt::Root(short) = parse(&chunk(b"RDHM", &[0u8; 0x30])).expect("parses");
        assert_eq!(
            short.shadow_shift, 0,
            "a truncated header has no shift byte"
        );
        let ParsedAdt::Root(none) = parse(&chunk(b"KNCM", &mcnk_with_mcvt())).expect("parses");
        assert_eq!(none.shadow_shift, 0, "no header is no shift");
    }

    /// MCSE at the header's `0x58`, as many entries as its `0x5c` counts.
    #[test]
    fn mcse_parses_the_counted_emitters() {
        let mut data = mcnk_with_mcvt();
        let at = data.len() as u32;
        data[0x58..0x5C].copy_from_slice(&at.to_le_bytes());
        let mut payload = Vec::new();
        for kit in [7u32, 8, 9] {
            payload.extend(kit.to_le_bytes());
            payload.extend(
                [1.0f32, 2.0, 3.0, 0.0, 0.0, 1.0]
                    .map(f32::to_le_bytes)
                    .concat(),
            );
        }
        data.extend(chunk(b"ESCM", &payload));
        let emitters = |count: u32| {
            let mut data = data.clone();
            data[0x5C..0x60].copy_from_slice(&count.to_le_bytes());
            let ParsedAdt::Root(root) = parse(&chunk(b"KNCM", &data)).expect("parses");
            root.mcnk_chunks[0].emitters.clone()
        };
        assert_eq!(emitters(0), []);
        let two = emitters(2);
        assert_eq!(two.iter().map(|e| e.kit).collect::<Vec<_>>(), [7, 8]);
        assert_eq!(two[1].position, [1.0, 2.0, 3.0]);
        assert_eq!(two[1].direction, [0.0, 0.0, 1.0]);
        assert_eq!(
            emitters(9).len(),
            3,
            "a count past the payload reads what is there"
        );
    }

    /// MCCV at the header's `0x74`: 145 colours, D3DCOLOR bytes turned to RGBA.
    #[test]
    fn mccv_parses_from_its_header_offset_as_bgra() {
        let mut data = mcnk_with_mcvt();
        let at = data.len() as u32;
        data[0x74..0x78].copy_from_slice(&at.to_le_bytes());
        let colors: Vec<u8> = (0..145u8).flat_map(|i| [i, 1, 2, 0xff]).collect();
        data.extend(chunk(b"VCCM", &colors));
        let b = chunk(b"KNCM", &data);
        let ParsedAdt::Root(root) = parse(&b).expect("parses");
        let mccv = root.mcnk_chunks[0]
            .vertex_colors
            .as_ref()
            .expect("MCCV parsed");
        assert_eq!(mccv.colors.len(), 145);
        assert_eq!(mccv.rgba(7), Some([2, 1, 7, 0xff]), "B, G, R, A on disk");
        assert_eq!(mccv.rgba(145), None);

        // No offset: no MCCV, as on a chunk of a map without vertex colours.
        let ParsedAdt::Root(root) = parse(&chunk(b"KNCM", &mcnk_with_mcvt())).expect("parses");
        assert!(root.mcnk_chunks[0].vertex_colors.is_none());
    }

    /// MCRF at the header's `0x20`: the header's doodad count of MDDF indices, then its map
    /// object count of MODF indices; a trailing extra entry is not read.
    #[test]
    fn mcrf_parses_the_header_counts_of_doodad_then_map_object_refs() {
        let mut data = mcnk_with_mcvt();
        data[0x10..0x14].copy_from_slice(&2u32.to_le_bytes());
        data[0x38..0x3c].copy_from_slice(&1u32.to_le_bytes());
        let at = data.len() as u32;
        data[0x20..0x24].copy_from_slice(&at.to_le_bytes());
        let refs: Vec<u8> = [5u32, 3, 9, 99]
            .iter()
            .flat_map(|r| r.to_le_bytes())
            .collect();
        data.extend(chunk(b"FRCM", &refs));
        let ParsedAdt::Root(root) = parse(&chunk(b"KNCM", &data)).expect("parses");
        let c = &root.mcnk_chunks[0];
        assert_eq!((c.header.doodad_refs, c.header.map_object_refs), (2, 1));
        assert_eq!(c.refs, [5, 3, 9]);
    }

    #[test]
    fn root_parses_a_minimal_well_formed_chunk_walk() {
        let mtex = b"tex1.blp\0tex2.blp\0";
        let mmdx = b"model.m2\0";
        let mmid = 0u32.to_le_bytes();
        let mwmo = b"world.wmo\0";
        let mwid = 0u32.to_le_bytes();

        let mut mddf = vec![0u8; 36];
        mddf[32..34].copy_from_slice(&7u16.to_le_bytes()); // scale

        let mut modf = vec![0u8; 64];
        modf[58..60].copy_from_slice(&3u16.to_le_bytes()); // doodad_set
        modf[0x20..0x24].copy_from_slice(&(-4.5f32).to_le_bytes()); // extents min x
        modf[0x34..0x38].copy_from_slice(&6.25f32.to_le_bytes()); // extents max z
        let mut mfbo = vec![0u8; 36];
        mfbo[0..2].copy_from_slice(&300i16.to_le_bytes()); // ceiling 0
        mfbo[34..36].copy_from_slice(&(-20i16).to_le_bytes()); // floor 8

        let mut b = chunk(b"XETM", mtex);
        b.extend(chunk(b"XDMM", mmdx));
        b.extend(chunk(b"DIMM", &mmid));
        b.extend(chunk(b"OMWM", mwmo));
        b.extend(chunk(b"DIWM", &mwid));
        b.extend(chunk(b"FDDM", &mddf));
        b.extend(chunk(b"FDOM", &modf));
        b.extend(chunk(b"OBFM", &mfbo));
        b.extend(chunk(b"KNCM", &mcnk_with_mcvt()));

        let ParsedAdt::Root(root) = parse(&b).expect("parses");
        assert_eq!(root.wmo_placements[0].extents[0][0], -4.5);
        assert_eq!(root.wmo_placements[0].extents[1][2], 6.25);
        let fb = root.flight_bounds.expect("MFBO parsed");
        assert_eq!((fb[0][0], fb[1][8]), (300, -20));
        assert_eq!(root.textures, vec!["tex1.blp", "tex2.blp"]);
        assert_eq!(root.models, vec!["model.m2"]);
        assert_eq!(root.wmos, vec!["world.wmo"]);
        assert_eq!(root.doodad_placements.len(), 1);
        assert_eq!(root.doodad_placements[0].scale, 7);
        assert_eq!(root.wmo_placements.len(), 1);
        assert_eq!(root.wmo_placements[0].doodad_set, 3);
        assert_eq!(root.mcnk_chunks.len(), 1);
        let heights = &root.mcnk_chunks[0]
            .heights
            .as_ref()
            .expect("MCVT parsed")
            .heights;
        assert_eq!(heights.len(), 145);
        assert_eq!(heights[1], 1.0);
    }

    #[test]
    fn partial_trailing_mddf_record_is_dropped_not_a_panic() {
        // Shorter than the 36-byte stride: `as_chunks` drops the remainder.
        let b = chunk(b"FDDM", &[0u8; 10]);
        let ParsedAdt::Root(root) = parse(&b).expect("parses");
        assert!(root.doodad_placements.is_empty());
    }

    #[test]
    fn truncated_mcnk_header_is_an_error_not_a_panic() {
        let b = chunk(b"KNCM", &[0u8; 40]);
        assert!(matches!(parse(&b), Err(Error::Truncated("MCNK header"))));
    }

    #[test]
    fn corrupt_mcnk_subchunk_offset_skips_cleanly_never_panics() {
        // ofs = 3: the minus-8 candidate underflows and 3 holds no magic.
        let mut data = vec![0u8; 128];
        data[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
        let b = chunk(b"KNCM", &data);
        let ParsedAdt::Root(root) = parse(&b).expect("parses despite corrupt MCVT offset");
        assert!(root.mcnk_chunks[0].heights.is_none());

        // ofs points past the end of the buffer entirely.
        let mut data = vec![0u8; 128];
        data[0x14..0x18].copy_from_slice(&u32::MAX.to_le_bytes());
        let b = chunk(b"KNCM", &data);
        let ParsedAdt::Root(root) = parse(&b).expect("parses despite out-of-range MCVT offset");
        assert!(root.mcnk_chunks[0].heights.is_none());
    }

    #[test]
    fn short_mclq_is_treated_as_no_liquid_not_an_error() {
        let mut data = vec![0u8; 128];
        data[0x60..0x64].copy_from_slice(&128u32.to_le_bytes()); // MCLQ offset
        data[0x64..0x68].copy_from_slice(&4u32.to_le_bytes()); // size_liquid, far short of NEED
        data.extend(chunk(b"QLCM", &[0u8; 4]));
        let b = chunk(b"KNCM", &data);
        let ParsedAdt::Root(root) = parse(&b).expect("parses");
        assert!(root.mcnk_chunks[0].liquids.is_empty());
    }

    /// One block per set liquid bit in bit order, each with its slot (`0x7c5690`); no bit set,
    /// no block.
    #[test]
    fn a_two_bit_mcnk_yields_two_mclq_blocks_in_disk_order() {
        let block = |height: f32, nibble: u8| {
            let mut b = vec![0u8; MCLQ_BLOCK];
            b[0..4].copy_from_slice(&height.to_le_bytes());
            b[4..8].copy_from_slice(&height.to_le_bytes());
            for i in 0..81 {
                b[8 + i * 8 + 4..8 + i * 8 + 8].copy_from_slice(&height.to_le_bytes());
            }
            b[8 + 81 * 8..8 + 81 * 8 + 64].fill(nibble);
            b
        };
        let mut payload = block(5.0, 4); // the river, first on disk
        payload.extend(block(0.0, 1)); // the ocean, second

        let mcnk = |flags: u32| {
            let mut data = vec![0u8; 128];
            data[0x00..0x04].copy_from_slice(&flags.to_le_bytes());
            data[0x60..0x64].copy_from_slice(&128u32.to_le_bytes());
            data[0x64..0x68].copy_from_slice(&((payload.len() + 8) as u32).to_le_bytes());
            data.extend(chunk(b"QLCM", &payload));
            let ParsedAdt::Root(root) = parse(&chunk(b"KNCM", &data)).expect("parses");
            root.mcnk_chunks[0].liquids.clone()
        };

        let liquids = mcnk(0x18); // liquid bits 3 and 4
        assert_eq!(liquids.len(), 2, "one block per set liquid bit");
        assert_eq!(liquids[0].slot, 1, "bit 3");
        assert_eq!(liquids[0].tile_flags[0] & 0xf, 4);
        assert_eq!(liquids[0].min_height, 5.0);
        assert_eq!(liquids[1].slot, 2, "bit 4");
        assert_eq!(liquids[1].tile_flags[0] & 0xf, 1);
        assert_eq!(liquids[1].min_height, 0.0);
        assert!(mcnk(0).is_empty(), "no liquid bit, no block");
    }

    /// The texture coordinate pair is two unsigned `u16`s (`0x8a3250`), so `0xffff` is 65535.
    #[test]
    fn magma_union_bytes_read_as_two_unsigned_u16_texcoords() {
        let v = LiquidVertex {
            union_data: [0xbd, 0x00, 0xe8, 0x00],
            height: 1.0,
        };
        assert_eq!(v.texcoords(), [189, 232]); // a real Burning Steppes vertex
        assert_eq!(v.depth_byte(), 0xbd, "the same bytes, read the water way");
        let max = LiquidVertex {
            union_data: [0xff, 0xff, 0xff, 0xff],
            height: 1.0,
        };
        assert_eq!(max.texcoords(), [65535, 65535], "unsigned, not −1");
    }
}
