//! A 3.3.5a WMO (World Map Object) reader, scoped to what the renderer consumes. A root file holds
//! `MOHD`, `MOTX` and `MOMT` among its tables; each group file holds a `MOGP` super-chunk wrapping
//! the geometry sub-chunks. A chunk is a 4-char magic stored reversed, a `u32` size, the payload.

use std::collections::HashMap;
use std::io::Cursor;

use benilla_bytes::{chunks, ByteExt};

/// A parsed WMO file: the root or one group.
// One value per parsed file, matched and dropped at once: the size gap costs nothing.
#[allow(clippy::large_enum_variant)]
pub enum ParsedWmo {
    Root(WmoRoot),
    Group(WmoGroup),
}

/// The WMO root: textures, materials, and the group count.
pub struct WmoRoot {
    pub textures: Vec<String>,
    /// MOTX byte offset → index into [`textures`](Self::textures): a material names its texture by
    /// the offset of the name in the blob.
    pub texture_offset_index_map: HashMap<u32, u32>,
    pub materials: Vec<Material>,
    /// Group count (`MOHD.nGroups`).
    pub n_groups: u32,
    /// The model's box, min then max (`MOHD+0x24`), which the client keeps at `mapObj+0x1a8`.
    pub bounds: [Vec3; 2],
    /// MOHD's flags (`+0x3c`); under `0x4` a group's liquid id is a LiquidType id (`0x7d8396`).
    pub flags: u16,
}

/// One MOMT material (the fields the renderer reads).
pub struct Material {
    pub flags: u32,
    /// MOMT+0x04: the batch's effect, an index into the classic (`0xd1c3f0`) or unified
    /// (`0xd1c3d4`) table filled at `0x7aff1d`: 0 Diffuse, 1 Specular, 2 Metal, 3 Env, 4 Opaque,
    /// 5 EnvMetal, 6 Composite (unified only). 3, 5 and 6 naming no texture 2 load as 4
    /// (`0x7d776a`).
    pub shader: u32,
    pub blend_mode: u32,
    /// Byte offset of texture 1's name in the MOTX blob.
    pub texture_1: u32,
    /// MOMT+0x18: byte offset of texture 2's name in MOTX, loaded for shaders 3, 5 and 6 alone
    /// (`0x7d7757`): stage 1 of Env, EnvMetal and Composite.
    pub texture_2: u32,
    /// The SIDN self-illumination colour (MOMT+0x10, BGRA on disk, RGB here): the client scales it
    /// by the night fraction and adds it as emission on batches with `flags & 0x10`, the windows'
    /// glow at night.
    pub sidn_rgb: [u8; 3],
    /// MOMT+0x1C `diffColor` (BGRA on disk, RGB here), read only as an interior liquid's body
    /// colour: the reference's interior water kernel runs unlit with no pixel shader, its RGB this
    /// dword raw, `Cf = MOMT[MLIQ.materialId].diffColor`, combined with the animated sheet as
    /// `clamp(Cf + Ct)`; magma and slime multiply their sheet by it (`0x793f15`). Its alpha at
    /// `+0x1f` is discarded; opacity comes per vertex. Stride 0x40, base `[wmo+0x1d8]`.
    pub diff_color: [u8; 3],
    /// MOMT+0x20: the surface's `TerrainType.dbc` id, what a footstep on it sounds like. The
    /// client's down-ray takes the nearer of the terrain and WMO probes, so a building's floor
    /// decides the step indoors. The 5875 data holds only `{0,1,2,3,4,5,7,8,10}`; 10 ("None", on
    /// 10 075 of 10 299 materials) resolves through `SoundID 0` to the generic `*Dirt` kit.
    pub ground_type: u32,
}

impl Material {
    /// Resolve texture 1 to its index in [`WmoRoot::textures`] via the offset map.
    pub fn get_texture1_index(&self, texture_offset_index_map: &HashMap<u32, u32>) -> u32 {
        texture_offset_index_map
            .get(&self.texture_1)
            .copied()
            .unwrap_or(u32::MAX)
    }

    /// Resolve texture 2 to its index in [`WmoRoot::textures`], `u32::MAX` where it names none.
    pub fn get_texture2_index(&self, texture_offset_index_map: &HashMap<u32, u32>) -> u32 {
        texture_offset_index_map
            .get(&self.texture_2)
            .copied()
            .unwrap_or(u32::MAX)
    }
}

/// A 3-float vector (MOVT position / MONR normal).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// A MOTV texture coordinate.
pub struct Uv {
    pub u: f32,
    pub v: f32,
}

/// A MOCV vertex colour (stored BGRA on disk).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub b: u8,
    pub g: u8,
    pub r: u8,
    pub a: u8,
}

/// A MOBA render batch (the fields the renderer reads; 24 bytes on disk).
pub struct Batch {
    pub start_index: u32,
    pub count: u16,
    /// The highest vertex index the batch draws.
    pub max_index: u16,
    pub material_id: u8,
}

/// A MOPY entry, one triangle's flags and material (2 bytes); it drives collision filtering.
pub struct MopyEntry {
    pub flags: u8,
    pub material_id: u8,
}

/// A WMO group's MLIQ liquid grid: `xverts × yverts` heights over `xtiles × ytiles` cells in WMO
/// model space (WoW axes, yards). A tile flag's low nibble is `0xf` for a hole, else the liquid
/// type indexing the reference's texture table.
pub struct WmoLiquid {
    /// Vertex-grid dimensions (`xtiles = xverts - 1`, `ytiles = yverts - 1`).
    pub xverts: u32,
    pub yverts: u32,
    pub xtiles: u32,
    pub ytiles: u32,
    /// The `(0,0)` grid corner in WMO model space (WoW `[x, y, z]`, yards). Grid vertex `(i, j)`
    /// sits at `(base.x + i·MLIQ_CELL_STEP, base.y + j·MLIQ_CELL_STEP, heights[j·xverts + i])`.
    pub base: [f32; 3],
    /// MLIQ `materialId`, an index into the root MOMT, whose `diffColor` colours an interior pool.
    pub material_id: u16,
    /// Per-vertex liquid height (WMO-local Z), row-major `j·xverts + i`: the trailing `f32` of each
    /// 8-byte MLIQ vertex, whose leading 4 bytes depend on the liquid type.
    pub heights: Vec<f32>,
    /// Per-vertex opacity index, a water vertex's byte 0, row-major beside [`Self::heights`]. WMO
    /// liquid has no depth, so this byte is the authored opacity: the reference indexes a 256-entry
    /// alpha ramp with it (rebuilt per frame from the zone's river shallow and deep alphas) and
    /// binds no depth-ramp texture (no reference to the ADT ramp globals). On magma and slime the
    /// four bytes are [`Self::texcoords`] instead; the consumer picks by liquid type.
    pub opacity: Vec<u8>,
    /// Per-vertex texture coordinates of magma and slime, signed, in 1/256 of a repeat (`0x7a7bc8`):
    /// the same four leading bytes as [`Self::opacity`], read as an `(s, t)` pair.
    pub texcoords: Vec<[i16; 2]>,
    /// Per-tile flags, row-major `j·xtiles + i`: the low nibble the liquid type (`0xf` a hole),
    /// `0x80` shared (the strip-builder gate). `0x40` (fishable) is unread: the reference's reader
    /// is reachable only from the uncalled, and the server decides fishing.
    pub tile_flags: Vec<u8>,
}

/// A MOBN node of a group's collision BSP (16 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BspNode {
    /// The split axis in the low two bits (`0` x, `1` y, `2` z), `0x4` for a leaf.
    pub flags: u16,
    /// The child on the low side of the plane, `-1` for none.
    pub neg_child: i16,
    /// The child on the high side, `-1` for none.
    pub pos_child: i16,
    /// A leaf's face count in MOBR.
    pub face_count: u16,
    /// A leaf's first face in MOBR.
    pub face_start: u32,
    /// The split plane's distance along its axis.
    pub plane_dist: f32,
}

/// One WMO group's render geometry.
pub struct WmoGroup {
    /// MOGP group flags (bit test `& 0x48` selects exterior vs interior).
    pub flags: u32,
    /// MOGP `groupLiquid` at header `0x34`: other than `0xf` it overrides every tile's liquid type;
    /// `0xf`, also the value for a header too short to carry it, defers to the tiles.
    pub group_liquid: u32,
    pub vertex_positions: Vec<Vec3>,
    pub vertex_normals: Vec<Vec3>,
    pub texture_coords: Vec<Uv>,
    /// The second MOTV (MOGP `0x0200_0000`, `0x7d7e6a`): stage 1's coordinates under the
    /// Composite effect.
    pub texture_coords2: Vec<Uv>,
    pub vertex_colors: Vec<Color>,
    /// The second MOCV (MOGP `0x0100_0000`, `0x7d7e8d`): its alpha is the Composite effect's blend
    /// between the two textures (`MapObjUDiffuse_Comp` passes it as the secondary colour).
    pub vertex_colors2: Vec<Color>,
    pub vertex_indices: Vec<u16>,
    pub render_batches: Vec<Batch>,
    pub material_info: Vec<MopyEntry>,
    pub liquid: Option<WmoLiquid>,
    /// MOGP's bounding box (`+0x0c`), min then max, in the WMO's frame.
    pub bounds: [Vec3; 2],
    /// MOBN: the collision BSP, node 0 the root.
    pub bsp_nodes: Vec<BspNode>,
    /// MOBR: triangle indices, each leaf's run of them.
    pub bsp_faces: Vec<u16>,
}

/// WMO parse error.
#[derive(Debug)]
pub enum Error {
    NotWmo,
    /// A chunk's payload is shorter than its format requires (names the chunk).
    Truncated(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotWmo => write!(f, "not a WMO (no MOHD root or MOGP group chunk)"),
            Error::Truncated(chunk) => write!(f, "truncated WMO chunk: {chunk}"),
        }
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

#[cfg(feature = "parse-count")]
thread_local! {
    static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times [`parse_wmo`] has run on this thread, for tests that a reader parses a file once.
#[cfg(feature = "parse-count")]
pub fn parses_on_this_thread() -> usize {
    PARSES.with(std::cell::Cell::get)
}

/// Parse a WMO root or group from a cursor over the whole file (position ignored).
pub fn parse_wmo(cursor: &mut Cursor<&[u8]>) -> Result<ParsedWmo> {
    #[cfg(feature = "parse-count")]
    PARSES.with(|n| n.set(n.get() + 1));
    let b: &[u8] = cursor.get_ref();
    // A group file carries a MOGP super-chunk; a root carries MOHD.
    for (magic, payload) in chunks(b) {
        if &magic == b"PGOM" {
            return Ok(ParsedWmo::Group(parse_group(payload)?));
        }
        if &magic == b"DHOM" {
            return Ok(ParsedWmo::Root(parse_root(b)?));
        }
    }
    Err(Error::NotWmo)
}

fn parse_root(b: &[u8]) -> Result<WmoRoot> {
    let mut root = WmoRoot {
        textures: Vec::new(),
        texture_offset_index_map: HashMap::new(),
        materials: Vec::new(),
        n_groups: 0,
        bounds: [Vec3::default(); 2],
        flags: 0,
    };
    for (magic, p) in chunks(b) {
        match &magic {
            // MOHD: nTextures@0, nGroups@4, the box@0x24, flags@0x3c (zero in a payload too short
            // for them)
            b"DHOM" => {
                root.n_groups = p.u32_at(4).ok_or(Error::Truncated("MOHD"))?;
                root.flags = p.u16_at(0x3c).unwrap_or(0);
                for (i, v) in root.bounds.iter_mut().enumerate() {
                    let o = 0x24 + 12 * i;
                    let f = |k: usize| p.f32_at(o + k).unwrap_or(0.0);
                    *v = Vec3 {
                        x: f(0),
                        y: f(4),
                        z: f(8),
                    };
                }
            }
            b"XTOM" => {
                let (t, m) = parse_motx(p);
                root.textures = t;
                root.texture_offset_index_map = m;
            }
            // A 64-byte MOMT entry: flags@0, shader@4, blend_mode@8, texture_1@12, sidnColor@16,
            // texture_2@0x18.
            b"TMOM" => {
                for m in p.as_chunks::<64>().0 {
                    // A BGRA colour on disk, so the LE u32 reads B | G<<8 | R<<16 | A<<24.
                    let sidn = m.u32_at(0x10).ok_or(Error::Truncated("MOMT"))?;
                    let diff = m.u32_at(0x1c).ok_or(Error::Truncated("MOMT"))?;
                    root.materials.push(Material {
                        flags: m.u32_at(0).ok_or(Error::Truncated("MOMT"))?,
                        shader: m.u32_at(4).ok_or(Error::Truncated("MOMT"))?,
                        blend_mode: m.u32_at(8).ok_or(Error::Truncated("MOMT"))?,
                        texture_1: m.u32_at(12).ok_or(Error::Truncated("MOMT"))?,
                        texture_2: m.u32_at(0x18).ok_or(Error::Truncated("MOMT"))?,
                        sidn_rgb: [(sidn >> 16) as u8, (sidn >> 8) as u8, sidn as u8],
                        diff_color: [(diff >> 16) as u8, (diff >> 8) as u8, diff as u8],
                        ground_type: m.u32_at(0x20).ok_or(Error::Truncated("MOMT"))?,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(root)
}

/// MOTX, a NUL-separated name blob: the texture list, and each name's first-byte offset → index.
fn parse_motx(blob: &[u8]) -> (Vec<String>, HashMap<u32, u32>) {
    let mut textures = Vec::new();
    let mut map = HashMap::new();
    let mut current = String::new();
    for (i, &byte) in blob.iter().enumerate() {
        if byte == 0 {
            if !current.is_empty() {
                textures.push(std::mem::take(&mut current));
            }
        } else {
            if current.is_empty() {
                map.insert(i as u32, textures.len() as u32);
            }
            current.push(byte as char);
        }
    }
    (textures, map)
}

/// MOGP flag: the group holds the lighting MOCV.
const MOGP_VERTEX_COLORS: u32 = 0x4;
/// MOGP flag: the group holds a second MOCV, the Composite effect's blend.
const MOGP_VERTEX_COLORS2: u32 = 0x0100_0000;

/// Parse a MOGP payload: a 68-byte header (flags at 8), then the geometry sub-chunks. A payload
/// shorter than the header is an empty group.
fn parse_group(mogp: &[u8]) -> Result<WmoGroup> {
    let flags = mogp.u32_at(8).unwrap_or(0);
    let group_liquid = mogp.u32_at(0x34).unwrap_or(0xf);
    let mut g = WmoGroup {
        flags,
        group_liquid,
        vertex_positions: Vec::new(),
        vertex_normals: Vec::new(),
        texture_coords: Vec::new(),
        texture_coords2: Vec::new(),
        vertex_colors: Vec::new(),
        vertex_colors2: Vec::new(),
        vertex_indices: Vec::new(),
        render_batches: Vec::new(),
        material_info: Vec::new(),
        liquid: None,
        bounds: [0x0c, 0x18].map(|o| Vec3 {
            x: mogp.f32_at(o).unwrap_or(0.0),
            y: mogp.f32_at(o + 4).unwrap_or(0.0),
            z: mogp.f32_at(o + 8).unwrap_or(0.0),
        }),
        bsp_nodes: Vec::new(),
        bsp_faces: Vec::new(),
    };
    if mogp.len() < 68 {
        return Ok(g);
    }
    // MOTV and MOCV come a second time where MOGP `0x0200_0000` / `0x0100_0000` is set, read after
    // the other sets into streams of their own (`0x7d7e6a`, `0x7d7e8d`): never the first's
    // continuation.
    let (mut motv_seen, mut mocv_seen) = (false, false);
    for (magic, s) in chunks(&mogp[68..]) {
        match &magic {
            b"TVOM" => {
                for c in s.as_chunks::<12>().0 {
                    g.vertex_positions.push(Vec3 {
                        x: c.f32_at(0).ok_or(Error::Truncated("MOVT"))?,
                        y: c.f32_at(4).ok_or(Error::Truncated("MOVT"))?,
                        z: c.f32_at(8).ok_or(Error::Truncated("MOVT"))?,
                    });
                }
            }
            b"RNOM" => {
                for c in s.as_chunks::<12>().0 {
                    g.vertex_normals.push(Vec3 {
                        x: c.f32_at(0).ok_or(Error::Truncated("MONR"))?,
                        y: c.f32_at(4).ok_or(Error::Truncated("MONR"))?,
                        z: c.f32_at(8).ok_or(Error::Truncated("MONR"))?,
                    });
                }
            }
            b"VTOM" => {
                let into = if motv_seen {
                    &mut g.texture_coords2
                } else {
                    &mut g.texture_coords
                };
                motv_seen = true;
                for c in s.as_chunks::<8>().0 {
                    into.push(Uv {
                        u: c.f32_at(0).ok_or(Error::Truncated("MOTV"))?,
                        v: c.f32_at(4).ok_or(Error::Truncated("MOTV"))?,
                    });
                }
            }
            b"IVOM" => {
                for c in s.as_chunks::<2>().0 {
                    g.vertex_indices
                        .push(c.u16_at(0).ok_or(Error::Truncated("MOVI"))?);
                }
            }
            // MOBA: bbox_min[i16;3] bbox_max[i16;3] start_index(u32@12) count(u16@16)
            // min/max(u16) flags(u8@22) material_id(u8@23)
            b"ABOM" => {
                for c in s.as_chunks::<24>().0 {
                    g.render_batches.push(Batch {
                        start_index: c.u32_at(12).ok_or(Error::Truncated("MOBA"))?,
                        count: c.u16_at(16).ok_or(Error::Truncated("MOBA"))?,
                        max_index: c.u16_at(20).ok_or(Error::Truncated("MOBA"))?,
                        material_id: c.u8_at(23).ok_or(Error::Truncated("MOBA"))?,
                    });
                }
            }
            b"VCOM" => {
                // The reference walks the chunks by position, each set gated by its own flag: the
                // lighting MOCV under MOGP `0x4` (`0x7d7ce1`), the second under `0x0100_0000`
                // (`0x7d7e8d`). A group with only the second flag holds only the second set, and
                // a set its flags leave out is never read.
                let first = !mocv_seen && flags & MOGP_VERTEX_COLORS != 0;
                let second = (mocv_seen || flags & MOGP_VERTEX_COLORS == 0)
                    && flags & MOGP_VERTEX_COLORS2 != 0;
                mocv_seen = true;
                let into = match (first, second) {
                    (true, _) => &mut g.vertex_colors,
                    (false, true) => &mut g.vertex_colors2,
                    (false, false) => continue,
                };
                for c in s.as_chunks::<4>().0 {
                    into.push(Color {
                        b: c[0],
                        g: c[1],
                        r: c[2],
                        a: c[3],
                    });
                }
            }
            b"YPOM" => {
                for c in s.as_chunks::<2>().0 {
                    g.material_info.push(MopyEntry {
                        flags: c[0],
                        material_id: c[1],
                    });
                }
            }
            b"QILM" => g.liquid = parse_mliq(s)?,
            b"NBOM" => {
                for c in s.as_chunks::<16>().0 {
                    g.bsp_nodes.push(BspNode {
                        flags: c.u16_at(0).ok_or(Error::Truncated("MOBN"))?,
                        neg_child: c.u16_at(2).ok_or(Error::Truncated("MOBN"))? as i16,
                        pos_child: c.u16_at(4).ok_or(Error::Truncated("MOBN"))? as i16,
                        face_count: c.u16_at(6).ok_or(Error::Truncated("MOBN"))?,
                        face_start: c.u32_at(8).ok_or(Error::Truncated("MOBN"))?,
                        plane_dist: c.f32_at(12).ok_or(Error::Truncated("MOBN"))?,
                    });
                }
            }
            b"RBOM" => {
                for c in s.as_chunks::<2>().0 {
                    g.bsp_faces
                        .push(c.u16_at(0).ok_or(Error::Truncated("MOBR"))?);
                }
            }
            _ => {}
        }
    }
    Ok(g)
}

/// Parse an `MLIQ` payload into a [`WmoLiquid`]; no liquid when the grid is empty, oversized or
/// longer than the payload, so the group still renders.
fn parse_mliq(s: &[u8]) -> Result<Option<WmoLiquid>> {
    // SMOLiquidHeader, 30 B: xverts@0 yverts@4 xtiles@8 ytiles@12 base[f32;3]@16
    // materialId(u16)@28; then 8-byte vertices (height at +4), then 1-byte tile flags.
    let (Some(xverts), Some(yverts), Some(xtiles), Some(ytiles)) =
        (s.u32_at(0), s.u32_at(4), s.u32_at(8), s.u32_at(12))
    else {
        return Ok(None);
    };
    let nverts = (xverts as usize).saturating_mul(yverts as usize);
    let ntiles = (xtiles as usize).saturating_mul(ytiles as usize);
    // A corrupt header must not size gigabytes; real grids are about 32² at most.
    if nverts == 0 || ntiles == 0 || nverts > 1 << 20 || ntiles > 1 << 20 {
        return Ok(None);
    }
    let base = [
        s.f32_at(16).ok_or(Error::Truncated("MLIQ"))?,
        s.f32_at(20).ok_or(Error::Truncated("MLIQ"))?,
        s.f32_at(24).ok_or(Error::Truncated("MLIQ"))?,
    ];
    let material_id = s.u16_at(28).ok_or(Error::Truncated("MLIQ"))?;
    let vbase = 30usize;
    let tbase = vbase + nverts * 8;
    if s.len() < tbase + ntiles {
        return Ok(None); // the declared grid runs past the payload: no liquid
    }
    let heights: Vec<f32> = (0..nverts)
        .map(|k| s.f32_at(vbase + k * 8 + 4).unwrap_or(0.0))
        .collect();
    // Byte 0 of each vertex, in bounds by the `tbase` check above.
    let opacity: Vec<u8> = (0..nverts).map(|k| s[vbase + k * 8]).collect();
    // The same bytes as a magma or slime vertex reads them.
    let texcoords = (0..nverts)
        .map(|k| vbase + k * 8)
        .map(|v| {
            [
                i16::from_le_bytes([s[v], s[v + 1]]),
                i16::from_le_bytes([s[v + 2], s[v + 3]]),
            ]
        })
        .collect();
    let tile_flags = s[tbase..tbase + ntiles].to_vec();
    Ok(Some(WmoLiquid {
        xverts,
        yverts,
        xtiles,
        ytiles,
        base,
        material_id,
        heights,
        opacity,
        texcoords,
        tile_flags,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(magic: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(magic);
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    fn parse(bytes: &[u8]) -> Result<ParsedWmo> {
        parse_wmo(&mut Cursor::new(bytes))
    }

    #[test]
    fn root_parses_textures_materials_and_group_count() {
        let mut mohd = vec![0u8; 64];
        mohd[4..8].copy_from_slice(&7u32.to_le_bytes()); // nGroups
        mohd[0x24..0x28].copy_from_slice(&(-2.5f32).to_le_bytes()); // box min x
        mohd[0x38..0x3c].copy_from_slice(&9.0f32.to_le_bytes()); // box max z
        mohd[0x3c..0x3e].copy_from_slice(&0x4u16.to_le_bytes()); // flags
        let motx = b"a.blp\0\0b.blp\0";
        let mut momt = vec![0u8; 64];
        momt[8..12].copy_from_slice(&1u32.to_le_bytes()); // blend_mode
        momt[4..8].copy_from_slice(&3u32.to_le_bytes()); // shader: Env
        momt[12..16].copy_from_slice(&7u32.to_le_bytes()); // texture_1 offset → "b.blp"
        momt[0x18..0x1c].copy_from_slice(&0u32.to_le_bytes()); // texture_2 offset → "a.blp"
        let mut b = chunk(b"DHOM", &mohd);
        b.extend(chunk(b"XTOM", motx));
        b.extend(chunk(b"TMOM", &momt));
        let ParsedWmo::Root(root) = parse(&b).expect("parses") else {
            panic!("expected a root");
        };
        assert_eq!(root.n_groups, 7);
        assert_eq!(root.bounds[0].x, -2.5);
        assert_eq!(root.bounds[1].z, 9.0);
        assert_eq!(root.flags, 0x4);
        assert_eq!(
            root.textures,
            vec!["a.blp".to_string(), "b.blp".to_string()]
        );
        assert_eq!(root.materials.len(), 1);
        assert_eq!(root.materials[0].blend_mode, 1);
        assert_eq!(root.materials[0].shader, 3);
        assert_eq!(
            root.materials[0].get_texture2_index(&root.texture_offset_index_map),
            0
        );
        assert_eq!(
            root.materials[0].get_texture1_index(&root.texture_offset_index_map),
            1
        );
    }

    #[test]
    fn group_parses_geometry() {
        let mut mogp = vec![0u8; 68];
        mogp[8..12].copy_from_slice(&0x48u32.to_le_bytes()); // flags
        let vert = [1.0f32, 2.0, 3.0].map(f32::to_le_bytes).concat();
        mogp.extend(chunk(b"TVOM", &vert));
        mogp.extend(chunk(b"IVOM", &[0u8, 0, 1, 0, 2, 0]));
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert_eq!(g.flags, 0x48);
        assert_eq!(g.vertex_positions.len(), 1);
        assert_eq!(g.vertex_positions[0].y, 2.0);
        assert_eq!(g.vertex_indices, vec![0, 1, 2]);
    }

    /// A group with two MOTV and two MOCV (MOGP `0x0300_0004`) keeps each second set apart: the
    /// first MOCV is the lighting bake, one colour per vertex.
    #[test]
    fn a_second_motv_and_mocv_are_kept_apart() {
        let mut mogp = vec![0u8; 68];
        mogp[8..12].copy_from_slice(&0x0300_000cu32.to_le_bytes()); // flags
        let vert = [1.0f32, 2.0, 3.0].map(f32::to_le_bytes).concat();
        mogp.extend(chunk(b"TVOM", &vert));
        mogp.extend(chunk(
            b"VTOM",
            &[0.25f32, 0.5].map(f32::to_le_bytes).concat(),
        ));
        mogp.extend(chunk(b"VCOM", &[1, 33, 54, 255])); // BGRA
        mogp.extend(chunk(
            b"VTOM",
            &[2.0f32, 3.0].map(f32::to_le_bytes).concat(),
        ));
        mogp.extend(chunk(b"VCOM", &[0, 0, 0, 77]));
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert_eq!(g.vertex_colors.len(), g.vertex_positions.len());
        let c = g.vertex_colors[0];
        assert_eq!((c.r, c.g, c.b, c.a), (54, 33, 1, 255));
        assert_eq!(g.vertex_colors2[0].a, 77);
        assert_eq!((g.texture_coords.len(), g.texture_coords[0].u), (1, 0.25));
        assert_eq!((g.texture_coords2.len(), g.texture_coords2[0].u), (1, 2.0));
    }

    /// A group flagged for the second MOCV alone (`0x0100_0000` without `0x4`, as Project
    /// Reforged's `silo_000.wmo`) holds only the blend set: its one MOCV is not a lighting bake.
    #[test]
    fn a_lone_second_mocv_is_not_the_lighting_bake() {
        let mut mogp = vec![0u8; 68];
        mogp[8..12].copy_from_slice(&0x0100_0008u32.to_le_bytes()); // flags
        let vert = [1.0f32, 2.0, 3.0].map(f32::to_le_bytes).concat();
        mogp.extend(chunk(b"TVOM", &vert));
        mogp.extend(chunk(b"VCOM", &[255, 255, 255, 77])); // BGRA
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert!(g.vertex_colors.is_empty());
        assert_eq!(g.vertex_colors2.len(), 1);
        assert_eq!(g.vertex_colors2[0].a, 77);
    }

    /// A MOCV the group's flags leave out is never read.
    #[test]
    fn an_unflagged_mocv_is_not_read() {
        let mut mogp = vec![0u8; 68];
        mogp[8..12].copy_from_slice(&0x8u32.to_le_bytes()); // flags
        mogp.extend(chunk(b"VCOM", &[1, 2, 3, 4]));
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert!(g.vertex_colors.is_empty() && g.vertex_colors2.is_empty());
    }

    #[test]
    fn group_parses_its_bounds_and_collision_bsp() {
        let mut mogp = vec![0u8; 68];
        for (i, v) in [-1.0f32, -2.0, -3.0, 4.0, 5.0, 6.0].iter().enumerate() {
            mogp[0x0c + 4 * i..0x10 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        let mut node = Vec::new();
        node.extend(2u16.to_le_bytes());
        node.extend((-1i16).to_le_bytes());
        node.extend(7i16.to_le_bytes());
        node.extend(3u16.to_le_bytes());
        node.extend(9u32.to_le_bytes());
        node.extend(0.5f32.to_le_bytes());
        mogp.extend(chunk(b"NBOM", &node));
        mogp.extend(chunk(b"RBOM", &[4u8, 0, 1, 0]));
        let ParsedWmo::Group(g) = parse(&chunk(b"PGOM", &mogp)).expect("parses") else {
            panic!("expected a group");
        };
        assert_eq!((g.bounds[0].z, g.bounds[1].x), (-3.0, 4.0));
        assert_eq!(
            g.bsp_nodes,
            [BspNode {
                flags: 2,
                neg_child: -1,
                pos_child: 7,
                face_count: 3,
                face_start: 9,
                plane_dist: 0.5,
            }]
        );
        assert_eq!(g.bsp_faces, [4, 1]);
    }

    #[test]
    fn group_parses_mliq_liquid_grid() {
        // A 2×2-vertex (1×1-tile) MLIQ: header, 4 verts (8 B each, height at +4), 1 tile byte.
        let mut mliq = Vec::new();
        mliq.extend(2u32.to_le_bytes()); // xverts
        mliq.extend(2u32.to_le_bytes()); // yverts
        mliq.extend(1u32.to_le_bytes()); // xtiles
        mliq.extend(1u32.to_le_bytes()); // ytiles
        mliq.extend([10.0f32, 20.0, -5.0].map(f32::to_le_bytes).concat()); // base xyz
        mliq.extend(115u16.to_le_bytes()); // materialId

        // Leading bytes: the opacity is the first, the texture coordinates are all four.
        for lead in [
            [0x7f, 0, 0, 0],
            [0, 1, 0, 0],
            [0, 0, 0xff, 0xff],
            [0, 0x80, 2, 0],
        ] {
            mliq.extend(lead);
            mliq.extend((-5.0f32).to_le_bytes()); // height
        }
        mliq.push(0x44); // tile flag: type 4 (lake_a), fishable (0x40)

        let mut mogp = vec![0u8; 68];
        mogp[8..12].copy_from_slice(&0x2000u32.to_le_bytes()); // flags
        mogp[0x34..0x38].copy_from_slice(&0xfu32.to_le_bytes()); // groupLiquid = 0xf (per-tile)
        mogp.extend(chunk(b"QILM", &mliq));
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert_eq!(g.group_liquid, 0xf);
        let lq = g.liquid.expect("has MLIQ liquid");
        assert_eq!((lq.xverts, lq.yverts, lq.xtiles, lq.ytiles), (2, 2, 1, 1));
        assert_eq!(lq.base, [10.0, 20.0, -5.0]);
        assert_eq!(lq.material_id, 115);
        assert_eq!(lq.heights, vec![-5.0, -5.0, -5.0, -5.0]);
        assert_eq!(lq.opacity, vec![0x7f, 0, 0, 0]);
        // Signed (`movsx`, `0x7a7bcf`): 0xffff is -1 and 0x8000 is -32768.
        assert_eq!(lq.texcoords, [[127, 0], [256, 0], [0, -1], [-32768, 2]]);
        assert_eq!(lq.tile_flags, vec![0x44]);
        assert_eq!(lq.tile_flags[0] & 0xf, 4); // wet tile, type 4 (lake_a)
    }

    #[test]
    fn truncated_mliq_yields_no_liquid_not_a_panic() {
        // A header declaring a grid larger than the payload: no liquid, and the group still parses.
        let mut mliq = Vec::new();
        mliq.extend(9u32.to_le_bytes()); // xverts
        mliq.extend(9u32.to_le_bytes()); // yverts
        mliq.extend(8u32.to_le_bytes()); // xtiles
        mliq.extend(8u32.to_le_bytes()); // ytiles
        mliq.extend([0.0f32, 0.0, 0.0].map(f32::to_le_bytes).concat());
        mliq.extend(0u16.to_le_bytes());
        // and no vertex or tile bytes follow.
        let mut mogp = vec![0u8; 68];
        mogp.extend(chunk(b"QILM", &mliq));
        let b = chunk(b"PGOM", &mogp);
        let ParsedWmo::Group(g) = parse(&b).expect("parses") else {
            panic!("expected a group");
        };
        assert!(g.liquid.is_none());
    }

    #[test]
    fn truncated_mohd_is_an_error_not_a_panic() {
        // A 3-byte MOHD payload cannot hold nGroups at 4.
        let b = chunk(b"DHOM", &[0u8; 3]);
        assert!(matches!(parse(&b), Err(Error::Truncated("MOHD"))));
    }

    #[test]
    fn hostile_shapes_do_not_panic() {
        assert!(matches!(parse(&[]), Err(Error::NotWmo)));
        assert!(matches!(parse(&[0u8; 7]), Err(Error::NotWmo)));
        // An over-declared chunk size clamps, leniently.
        let mut b = chunk(b"DHOM", &[0u8; 64]);
        b[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(parse(&b), Err(Error::Truncated("MOHD")) | Ok(_)));
        // A MOGP shorter than its 68-byte header is an empty group.
        let b = chunk(b"PGOM", &[0u8; 10]);
        let Ok(ParsedWmo::Group(g)) = parse(&b) else {
            panic!("short MOGP should parse to an empty group");
        };
        assert!(g.vertex_positions.is_empty());
    }
}
