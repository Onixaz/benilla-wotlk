//! WMO group-file parsing: the MOGP header and sub-chunks, and the render batches built into
//! [`RenderSubmesh`]es against a parsed root.

use std::io::Cursor;

use anyhow::Result;
use benilla_wmo::{parse_wmo, Color, ParsedWmo, WmoGroup, WmoLiquid};

use super::{find_wmo_chunk, parse_wmo_root, WmoGroupInfo, WmoRoot};
use crate::liquid::{LiquidKind, LiquidMesh};
use crate::models::{
    remap_submesh, Combiner, CombinerShader, FogPolicy, ModelBlend, RenderSubmesh, WmoBatchClass,
    WmoEffect,
};
use crate::Chain;

/// MLIQ grid spacing in yards, the reference's (`0x40855555`): the water and magma/slime kernels
/// both place vertex `(i, j)` at `base + (i·STEP, j·STEP)`.
const MLIQ_CELL_STEP: f32 = f32::from_bits(0x4085_5555);

/// Yards per water-texture repeat: one per grid cell, as the reference's water kernel writes
/// `u = (float)i`, `v = (float)j`. Deviation: the UV comes from the model-space position, not each
/// surface's own `(i, j)`, because the two agree on cell-aligned surfaces and the position never
/// seams where they are not. Magma and slime take the vertex's own pair ([`MLIQ_TEXCOORD_SCALE`]).
const MLIQ_UV_PERIOD: f32 = MLIQ_CELL_STEP;

/// The scale on a magma or slime vertex's stored coordinates (`0xa3fdc8`, applied at `0x7a7bc8`).
/// 12340 reads them where the drawn type's `LiquidMaterial` has vertex format 1 (`0x793ef4`): every
/// lava and slime, of which the shipped groups hold 19 and 20, WMO Magma and WMO Slime.
const MLIQ_TEXCOORD_SCALE: f32 = 1.0 / 256.0;

/// A WMO water vertex's opacity-ramp coordinate, its authored byte 0 normalised: the reference
/// indexes a linear LUT between the zone's river shallow and deep alphas with it, not the ADT
/// `1.6·(i/63)^8` curve, and the shader's lerp reproduces it.
fn wmo_water_alpha_v(opacity_byte: u8) -> f32 {
    f32::from(opacity_byte) / 255.0
}

/// MOGP `groupLiquid` for a group with no liquid of its own, as a type nibble; any other value is
/// the whole-group submersion override. [`WmoLiquidRule::group_liquid`] resolves to this form.
pub const NO_GROUP_LIQUID: u32 = 0xf;

/// Root MOHD flag: the WMO's liquid is stored as `LiquidType` ids.
const MOHD_LIQUID_TYPE_IDS: u16 = 0x4;

/// Root MOHD flag: the doorway fade never runs. The loader pre-sets the group's fade-done bit
/// `+0x198 & 2` (`0x7d841d`), which the draw tests before the fade `0x7d78c0` (`0x7abf80`).
const MOHD_NO_DOORWAY_FADE: u16 = 0x1;

/// Root MOHD flag: both group drawers hand the group to the unified drawer `0x7a9380`
/// (`MapObjU.wfx`) instead (`0x7ac6b6`, `0x7aca0c`).
const MOHD_UNIFIED: u16 = 0x2;

/// Root MOHD flag: the group load skips the MOCV fix-up `0x7d7380` (`0x7d7d0c`).
const MOHD_NO_MOCV_FIXUP: u16 = 0x8;

/// How a root's groups are lit, from its MOHD flags. Bits `0x2` and `0x8` occur only in Wrath-era
/// art, `0x8` always with `0x2`; a root without `0x2` takes the 1.12-derived law the rest of this
/// module builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WmoLightLaw {
    /// MOHD `0x2`: the unified law, carrying the MOHD ambient (RGB bytes) that lights its interior
    /// groups. The vertex program `MapObjUDiffuse_T1` adds MOCV to the light,
    /// `clamp(L·127/255 + MOCV + emission/2)`, where `MapObjDiffuse_T1` multiplies by it.
    pub unified: Option<[u8; 3]>,
    /// Without MOHD `0x8`: the load runs the MOCV fix-up [`fix_up_mocv`].
    pub mocv_fixup: bool,
    /// Without MOHD `0x1`: the doorway fade runs at the group's first draw.
    pub doorway_fade: bool,
}

impl WmoLightLaw {
    /// The law of a root whose MOHD carries `flags` and `ambient` (RGB).
    pub fn from_flags(flags: u16, ambient: [u8; 3]) -> Self {
        WmoLightLaw {
            unified: (flags & MOHD_UNIFIED != 0).then_some(ambient),
            mocv_fixup: flags & MOHD_NO_MOCV_FIXUP == 0,
            doorway_fade: flags & MOHD_NO_DOORWAY_FADE == 0,
        }
    }
}

/// MOGP flag making a water liquid the ocean kind (`0x7d7331`).
const MOGP_WATER_IS_OCEAN: u32 = 0x80000;

/// How the client reads a WMO's liquid type, MOGP `groupLiquid` and the MLIQ tile nibbles: both
/// become a `LiquidType` id (`0x7d8390`, `0x7d7dbb`). Under root MOHD flag `0x4` `groupLiquid` is
/// the id itself, 0 none; otherwise it is the nibble + 1, `0xf` none. One rule per root, from
/// [`WmoLiquidRule::for_root`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WmoLiquidRule {
    /// Root MOHD flag `0x4`: `groupLiquid` is a `LiquidType` id.
    pub mohd_ids: bool,
}

impl WmoLiquidRule {
    /// The rule `root`'s liquid is read with.
    pub fn for_root(root: &WmoRoot) -> Self {
        WmoLiquidRule {
            mohd_ids: root.flags() & MOHD_LIQUID_TYPE_IDS != 0,
        }
    }

    /// The rule for the group file `group_path` (`<stem>_NNN.wmo`) on `chain`, read off its root
    /// `<stem>.wmo`; `None` if the root cannot be read.
    pub fn for_group_path(chain: &Chain, group_path: &str) -> Option<Self> {
        let stem = group_path.get(..group_path.len().checked_sub(8)?)?;
        let root = parse_wmo_root(&chain.read(&format!("{stem}.wmo")).ok()?).ok()?;
        Some(Self::for_root(&root))
    }

    /// A group's own liquid as a type nibble, [`NO_GROUP_LIQUID`] when it has none, from its MOGP
    /// `groupLiquid` and flags.
    pub fn group_liquid(self, group_liquid: u32, mogp_flags: u32) -> u32 {
        self.group_liquid_type(group_liquid, mogp_flags)
            .and_then(class_nibble)
            .map_or(NO_GROUP_LIQUID, u32::from)
    }

    /// A group's own liquid as the `LiquidType` id the group stores (`0x7d7310`), `None` when
    /// it has none.
    fn group_liquid_type(self, group_liquid: u32, mogp_flags: u32) -> Option<u32> {
        let id = if self.mohd_ids {
            group_liquid
        } else if group_liquid == NO_GROUP_LIQUID {
            0
        } else {
            group_liquid.wrapping_add(1)
        };
        stored_liquid_type(id, mogp_flags)
    }

    /// The kind a group is wholly submerged in, as a type nibble, [`NO_GROUP_LIQUID`] when it is
    /// not; `has_grid` is [`wmo_group_has_liquid_grid`]. The point query `0x7c8360` floods only a
    /// group with no MLIQ grid, and tests a gridded group's surface height instead.
    pub fn flood(self, group_liquid: u32, mogp_flags: u32, has_grid: bool) -> u32 {
        if has_grid {
            NO_GROUP_LIQUID
        } else {
            self.group_liquid(group_liquid, mogp_flags)
        }
    }

    /// An MLIQ tile's `LiquidType` id as the client stores it; the tile id is the nibble + 1
    /// (`0x7c8d80`).
    fn tile_liquid_type(self, nibble: u8, mogp_flags: u32) -> Option<u32> {
        stored_liquid_type(u32::from(nibble) + 1, mogp_flags)
    }
}

/// WMO `LiquidType` ids by class: water, ocean, magma, slime (`0x7d7310`).
const WMO_WATER: u32 = 13;
const WMO_OCEAN: u32 = 14;
const WMO_MAGMA: u32 = 19;
const WMO_SLIME: u32 = 20;

/// The `LiquidType` id a group stores for `id`, `None` for 0 (no liquid): ids 1..=20 become the
/// WMO row of their class `(id − 1) & 3`, water the ocean row under MOGP `0x80000`; a higher id is
/// kept (`0x7d7310`).
fn stored_liquid_type(id: u32, mogp_flags: u32) -> Option<u32> {
    match id {
        0 => None,
        1..=20 => Some(match (id - 1) & 3 {
            0 if mogp_flags & MOGP_WATER_IS_OCEAN != 0 => WMO_OCEAN,
            0 => WMO_WATER,
            1 => WMO_OCEAN,
            2 => WMO_MAGMA,
            _ => WMO_SLIME,
        }),
        _ => Some(id),
    }
}

/// A stored WMO `LiquidType` id's class as a type nibble, `None` for a higher id, whose class
/// lives in `LiquidType.dbc`; no 12340 group or tile carries one (`tests/wmo_liquid.rs`).
fn class_nibble(id: u32) -> Option<u8> {
    matches!(id, WMO_WATER | WMO_OCEAN | WMO_MAGMA | WMO_SLIME).then_some(((id - 1) & 3) as u8)
}

/// A group's MOGP header fields. `flags` sits at `0x08` and the portal-ref slice at `0x24`/`0x26`,
/// which the reference copies to `grp+0x10` and `+0x2c`/`+0x30`.
#[derive(Debug, Clone, Copy)]
pub struct WmoGroupHeader {
    /// MOGP `+0x00`, an offset into the root's MOGN group-name table.
    pub name_offset: u32,
    /// `0x8` is exterior, the bit the portal flood defers on; `& 0x48 == 0` is interior.
    pub flags: u32,
    /// First index of this group's portals in [`super::WmoPortals::refs`].
    pub portal_ref_start: u16,
    pub portal_ref_count: u16,
    /// MOGP `uniqueID` at `0x38`, the group's `WMOAreaTable.WMOGroupID` key; 0 for a short header.
    pub area_table_id: u32,
    /// MOGP fog indices at `0x30` into the root's [`super::WmoFog`] records, walked by the
    /// reference's interior-fog selector; the offset is fixed empirically (`tests/wmo_fogs.rs`).
    /// Zero if the header is short.
    pub fog_indices: [u8; 4],
    /// MOGP `groupLiquid` at `0x34`, raw; [`WmoLiquidRule::group_liquid`] reads it. A group with
    /// liquid of its own but no MLIQ is wholly submerged: the reference's point query (`0x7c8360`)
    /// answers it at height `FLT_MAX` with no Z test. A short header reads as no liquid.
    pub group_liquid: u32,
}

/// A group file parsed once, beside its bytes, for every reader of the group: 12340's group load
/// (`0x7d85e0`) reads the file into one buffer and its parse (`0x7d82e0`, `0x7d7f50`) keeps
/// pointers into it, which drawing, collision, the BSP and the liquid all read.
pub struct WmoGroupFile<'a> {
    /// The whole file, for the readers of its raw MOGP header.
    pub bytes: &'a [u8],
    pub group: WmoGroup,
}

impl<'a> WmoGroupFile<'a> {
    /// Parse `bytes` once; `None` when they are not a group file, for which every reader of the
    /// group gives nothing.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let Ok(ParsedWmo::Group(group)) = parse_wmo(&mut Cursor::new(bytes)) else {
            return None;
        };
        Some(Self { bytes, group })
    }
}

/// Read a group file's [`WmoGroupHeader`]; the MOGP payload opens with the 68-byte header.
pub fn wmo_group_header(group_bytes: &[u8]) -> Option<WmoGroupHeader> {
    let mogp = find_wmo_chunk(group_bytes, b"PGOM")?; // MOGP
    if mogp.len() < 0x28 {
        return None;
    }
    let u32_at = |i: usize| {
        (mogp.len() >= i + 4)
            .then(|| u32::from_le_bytes([mogp[i], mogp[i + 1], mogp[i + 2], mogp[i + 3]]))
    };
    Some(WmoGroupHeader {
        name_offset: u32_at(0).unwrap_or(0),
        flags: u32::from_le_bytes([mogp[8], mogp[9], mogp[10], mogp[11]]),
        portal_ref_start: u16::from_le_bytes([mogp[0x24], mogp[0x25]]),
        portal_ref_count: u16::from_le_bytes([mogp[0x26], mogp[0x27]]),
        area_table_id: u32_at(0x38).unwrap_or(0),
        fog_indices: if mogp.len() >= 0x34 {
            [mogp[0x30], mogp[0x31], mogp[0x32], mogp[0x33]]
        } else {
            [0; 4]
        },
        group_liquid: u32_at(0x34).unwrap_or(NO_GROUP_LIQUID),
    })
}

/// A group's antiportal occluder segments (`0x007d81c0`): one per triangle (MOPY count, MOVI/MOVT
/// order), the edge between the two vertices above the triangle's mean height, model space.
pub fn wmo_group_antiportal_segments(group_bytes: &[u8]) -> Vec<([f32; 3], [f32; 3])> {
    WmoGroupFile::parse(group_bytes).map_or_else(Vec::new, |f| f.antiportal_segments())
}

impl WmoGroupFile<'_> {
    /// [`wmo_group_antiportal_segments`] of the parsed file.
    pub fn antiportal_segments(&self) -> Vec<([f32; 3], [f32; 3])> {
        let g = &self.group;
        let tris = g.material_info.len().min(g.vertex_indices.len() / 3);
        let mut out = Vec::new();
        let mut above = [0usize; 2];
        for ti in 0..tris {
            let idx = &g.vertex_indices[ti * 3..ti * 3 + 3];
            let (Some(a), Some(b), Some(c)) = (
                g.vertex_positions.get(idx[0] as usize),
                g.vertex_positions.get(idx[1] as usize),
                g.vertex_positions.get(idx[2] as usize),
            ) else {
                continue;
            };
            let v = [[a.x, a.y, a.z], [b.x, b.y, b.z], [c.x, c.y, c.z]];
            let mean = ((v[1][2] + v[2][2]) + v[0][2]) * (1.0f32 / 3.0f32);
            let mut count = 0usize;
            for (k, p) in v.iter().enumerate() {
                if mean < p[2] {
                    if count < 2 {
                        above[count] = k;
                    }
                    count += 1;
                }
            }
            if count >= 2 {
                out.push((v[above[0]], v[above[1]]));
            }
        }
        out
    }
}

/// An interior group's render triangles, per-vertex MOCV and per-triangle MOPY: the faces a unit's or
/// a game object's light attach down-rays, taking the hit's barycentric MOCV (floor 168, cap 96) as
/// its light.
#[derive(Clone)]
pub struct FootprintTris {
    /// Vertex positions, WMO model space.
    pub positions: Vec<[f32; 3]>,
    /// Triangle list in MOVI order; the MOPY vectors run parallel, one entry per triangle.
    pub indices: Vec<u16>,
    /// Per-vertex MOCV RGBA as the group's load leaves it (`+0x108`), kept as bytes because the
    /// floor/cap arithmetic is exact u8 fixed-point.
    pub mocv: Vec<[u8; 4]>,
    /// Per-triangle MOPY flags; `0x1` on the hit face lets the sample's alpha blend the light toward
    /// the outdoors ([`Self::sample_light`]).
    pub mopy_flags: Vec<u8>,
    /// The MOHD ambient the sampler adds under MOHD `0x2`, else black.
    pub sample_ambient: [u8; 3],
}

impl FootprintTris {
    /// The light bytes for a barycentric sample `s` of [`Self::mocv`]: the sampler (`0x7c7fe0`)
    /// doubles the bake, which the load halved, and adds the ambient, each channel held at 255.
    pub fn sample_light(&self, s: [u8; 3]) -> [u8; 3] {
        std::array::from_fn(|i| {
            (2 * u16::from(s[i]) + u16::from(self.sample_ambient[i])).min(255) as u8
        })
    }
}

/// The footprint ray's MOPY reject mask: a collision (`0x08`) or visited (`0x80`) face is never a
/// candidate, so of a floor's coplanar render and collision sheets only the render one is sampled.
const FOOTPRINT_REJECT: u8 = 0x88;

/// A group's [`FootprintTris`], `None` unless it is an interior group with MOCV parallel to its
/// positions. Rejected faces drop at build: the set is static, so this equals the per-ray reject.
pub fn wmo_group_footprint_tris(group_bytes: &[u8], root: &WmoRoot) -> Option<FootprintTris> {
    WmoGroupFile::parse(group_bytes)?.footprint_tris(root)
}

impl WmoGroupFile<'_> {
    /// [`wmo_group_footprint_tris`] of the parsed file.
    pub fn footprint_tris(&self, root: &WmoRoot) -> Option<FootprintTris> {
        let (group, group_bytes) = (&self.group, self.bytes);
        if group.flags & 0x48 != 0 || group.vertex_colors.len() != group.vertex_positions.len() {
            return None;
        }
        // The sampler reads the group's live MOCV, fixed up and faded, whatever MOHD `0x2` says.
        let mocv = live_colors(group, group_bytes, root)?;
        let mut indices = Vec::new();
        let mut mopy_flags = Vec::new();
        for (ti, tri) in group.vertex_indices.as_chunks::<3>().0.iter().enumerate() {
            let flags = group.material_info.get(ti).map_or(0, |m| m.flags);
            if flags & FOOTPRINT_REJECT != 0 {
                continue;
            }
            indices.extend_from_slice(tri);
            mopy_flags.push(flags);
        }
        Some(FootprintTris {
            positions: group
                .vertex_positions
                .iter()
                .map(|v| [v.x, v.y, v.z])
                .collect(),
            indices,
            mocv: mocv.iter().map(|c| [c.r, c.g, c.b, c.a]).collect(),
            mopy_flags,
            sample_ambient: root.light_law().unified.unwrap_or([0; 3]),
        })
    }
}

/// Find a MOGP sub-chunk by its reversed magic, past the `0x44`-byte header. The last one clamps to
/// the payload end as in [`find_wmo_chunk`], since a clamped MOGP leaves its last sub-chunk short.
fn find_mogp_subchunk<'a>(group_bytes: &'a [u8], magic: &[u8; 4]) -> Option<&'a [u8]> {
    let mogp = find_wmo_chunk(group_bytes, b"PGOM")?;
    let mut off = 0x44usize; // past the fixed group header
    while off + 8 <= mogp.len() {
        let size = u32::from_le_bytes([mogp[off + 4], mogp[off + 5], mogp[off + 6], mogp[off + 7]])
            as usize;
        let data_start = off + 8;
        let data_end = data_start.saturating_add(size).min(mogp.len());
        if &mogp[off..off + 4] == magic {
            return Some(&mogp[data_start..data_end]);
        }
        off = data_end;
    }
    None
}

/// A group's MODR list, the MODD indices it owns: the reference creates one doodad per (index,
/// group) from it, lit by that group's interior class.
pub fn wmo_group_doodad_refs(group_bytes: &[u8]) -> Vec<u16> {
    find_mogp_subchunk(group_bytes, b"RDOM")
        .map(|c| {
            c.as_chunks::<2>()
                .0
                .iter()
                .map(|r| u16::from_le_bytes([r[0], r[1]]))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a group carries an MLIQ grid: an MLIQ chunk whose `xverts` and `yverts` are both
/// non-zero, the test 3.3.5a's point query `0x7c8360` makes before sampling it.
pub fn wmo_group_has_liquid_grid(group_bytes: &[u8]) -> bool {
    find_mogp_subchunk(group_bytes, b"QILM").is_some_and(|m| {
        let u32_at = |i: usize| {
            m.get(i..i + 4)
                .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        u32_at(0) != 0 && u32_at(4) != 0
    })
}

/// A group's MLIQ surface as a [`LiquidMesh`] in WMO model space, as the reference's dispatch draws
/// it: vertex `(i, j)` at `base + (i·STEP, j·STEP, heights[j·xverts + i])`, a tile drawn unless its
/// low nibble is `0xf`, and one kind for the whole surface, its type read by `rule`.
pub fn wmo_group_liquid_mesh(group_bytes: &[u8], rule: WmoLiquidRule) -> Option<LiquidMesh> {
    WmoGroupFile::parse(group_bytes)?.liquid_mesh(rule)
}

impl WmoGroupFile<'_> {
    /// [`wmo_group_liquid_mesh`] of the parsed file.
    pub fn liquid_mesh(&self, rule: WmoLiquidRule) -> Option<LiquidMesh> {
        let group = &self.group;
        let lq = group.liquid.as_ref()?;
        build_wmo_liquid_mesh(lq, rule, group.group_liquid, group.flags)
    }
}

/// The [`LiquidMesh`] for a parsed [`WmoLiquid`] grid and its group's `groupLiquid` and flags.
fn build_wmo_liquid_mesh(
    lq: &WmoLiquid,
    rule: WmoLiquidRule,
    group_liquid: u32,
    mogp_flags: u32,
) -> Option<LiquidMesh> {
    let (xv, yv, xt, yt) = (
        lq.xverts as usize,
        lq.yverts as usize,
        lq.xtiles as usize,
        lq.ytiles as usize,
    );
    if xv < 2 || yv < 2 || xt + 1 != xv || yt + 1 != yv {
        return None;
    }
    if lq.heights.len() < xv * yv || lq.tile_flags.len() < xt * yt {
        return None;
    }

    // One type per surface: the `groupLiquid` override, else the first wet nibble.
    let liquid_type = match rule.group_liquid_type(group_liquid, mogp_flags) {
        Some(id) => id,
        None => {
            let first_wet = lq.tile_flags.iter().map(|&f| f & 0xf).find(|&n| n != 0xf)?;
            rule.tile_liquid_type(first_wet, mogp_flags)?
        }
    };
    let kind = LiquidKind::from_nibble(class_nibble(liquid_type)?)?;
    // Fullbright kinds read no ramp and their vertex bytes are a UV pair: the channel stays 0.
    let water = !kind.is_fullbright();

    // Two triangles per wet tile, drawn two-sided; built first, as `drawn` decides the fill below.
    let mut indices = Vec::with_capacity(xt * yt * 6);
    let mut wet = vec![false; xt * yt];
    // `0x80`: a neighbour also claims the cell (gated model-wide in `LiquidMesh::shared`).
    let mut shared = vec![false; xt * yt];
    let mut drawn = vec![false; xv * yv];
    for ty in 0..yt {
        for tx in 0..xt {
            if lq.tile_flags[ty * xt + tx] & 0xf == 0xf {
                continue; // a hole
            }
            wet[ty * xt + tx] = true;
            shared[ty * xt + tx] = lq.tile_flags[ty * xt + tx] & 0x80 != 0;
            let tl = (ty * xv + tx) as u32;
            let tr = tl + 1;
            let bl = ((ty + 1) * xv + tx) as u32;
            let br = bl + 1;
            indices.extend_from_slice(&[tl, bl, br, tl, br, tr]);
            for v in [tl, tr, bl, br] {
                drawn[v as usize] = true;
            }
        }
    }
    if indices.is_empty() {
        return None; // grid present but every tile a hole
    }

    // An undrawn vertex takes the lowest drawn height, so it never stretches the AABB.
    let fill_z = (0..xv * yv)
        .filter(|&n| drawn[n] && lq.heights[n].is_finite())
        .map(|n| lq.heights[n])
        .fold(f32::INFINITY, f32::min);
    let fill_z = if fill_z.is_finite() {
        fill_z
    } else {
        lq.base[2]
    };

    // Every grid vertex is emitted, row-major, so the tile indices line up. An undrawn vertex's
    // authored height is not a height: shipped files leave hole interiors at 0.0 (Blackfathom g007
    // has 186 of 868, its water at z −58.28), which would stretch the AABB to z 0.
    let mut positions = Vec::with_capacity(xv * yv);
    let mut uvs = Vec::with_capacity(xv * yv);
    let mut depths = Vec::with_capacity(xv * yv);
    for j in 0..yv {
        for i in 0..xv {
            let n = j * xv + i;
            let mx = lq.base[0] + i as f32 * MLIQ_CELL_STEP;
            let my = lq.base[1] + j as f32 * MLIQ_CELL_STEP;
            let h = lq.heights[n];
            let z = if drawn[n] && h.is_finite() { h } else { fill_z };
            positions.push([mx, my, z]);
            depths.push(if water {
                wmo_water_alpha_v(lq.opacity.get(n).copied().unwrap_or(0))
            } else {
                0.0
            });
            uvs.push(if water {
                // From the model-space position, one field for all surfaces (`MLIQ_UV_PERIOD`).
                [mx / MLIQ_UV_PERIOD, my / MLIQ_UV_PERIOD]
            } else {
                let stored = lq.texcoords.get(n).copied().unwrap_or_default();
                stored.map(|c| f32::from(c) * MLIQ_TEXCOORD_SCALE)
            });
        }
    }
    Some(LiquidMesh {
        grid: [xv as u32, yv as u32],
        wet,
        shared,
        positions,
        uvs,
        depths,
        indices,
        liquid_type,
        // The body colour's MOMT index; MOMT is in the root, so the spawner resolves it.
        material_id: Some(lq.material_id),
        height_range: None,
        kind,
    })
}

/// What the doorway fade loses per yard from a portal (`0x9f23d4`): it reaches 6.67 yards.
const DOORWAY_FADE_SLOPE: f32 = 0.15;

/// A portal that would add this much or less adds nothing (`0x9e1134`).
const DOORWAY_FADE_MIN: f32 = 0.001;

/// A vertex this near a portal's plane, in yards, is tested against its outline where it is instead
/// of straight across the plane (`0x9f1968`).
const PORTAL_SNAP: f32 = 0.01;

/// The grey a doorway fades the MOCV toward once the load has halved it (`0xa40594`).
const DOORWAY_GREY: u8 = 127;

/// One of a group's portals, as its fade reads it.
struct Doorway<'a> {
    corners: &'a [[f32; 3]],
    plane: [f32; 4],
    /// Whether the group is on the side its plane's normal points to.
    front: bool,
    /// Whether it leads to an exterior or exterior-lit group (MOGI `0x48`).
    outdoors: bool,
}

/// Whether a portal's outline holds a point on its plane (`0x9830d0`): crossings counted with the
/// normal's largest component (`0x9829b0`) dropped, strictly, so a tie goes to the later axis. A
/// door's frame has vertices on the outline itself, so which axis counts and which comparisons take
/// an equal value are the reference's. The differences and products are a double's, as on 12340's
/// x87 unit, which its graphics device leaves at 53 bits (`FPU_PRESERVE`, `0x68f4d4`): on a slanted
/// edge a float's rounding answers the other way. The same test as movement's portal crossing.
fn outline_holds(corners: &[[f32; 3]], plane: [f32; 4], p: [f32; 3]) -> bool {
    let [nx, ny, nz] = [plane[0].abs(), plane[1].abs(), plane[2].abs()];
    let (u, v) = if nx > ny {
        if nx > nz {
            (1, 2)
        } else {
            (0, 1)
        }
    } else if ny > nz {
        (2, 0)
    } else {
        (0, 1)
    };
    let mut inside = false;
    for (i, b) in corners.iter().enumerate() {
        let a = corners[(i + corners.len() - 1) % corners.len()];
        let over = b[v] >= p[v];
        let [bu, bv, au, av, pu, pv] = [b[u], b[v], a[u], a[v], p[u], p[v]].map(f64::from);
        if (a[v] >= p[v]) != over && ((bu - pu) * (av - bv) <= (au - bu) * (bv - pv)) == over {
            inside = !inside;
        }
    }
    inside
}

/// Distance from a point to the nearest edge of a portal's outline (`0x984db0`).
fn outline_distance(corners: &[[f32; 3]], p: [f32; 3]) -> f32 {
    let mut best = f32::MAX;
    for (i, b) in corners.iter().enumerate() {
        let a = corners[(i + corners.len() - 1) % corners.len()];
        let e = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
        let len2 = e[0] * e[0] + e[1] * e[1] + e[2] * e[2];
        let t = if len2 > 0.0 {
            ((w[0] * e[0] + w[1] * e[1] + w[2] * e[2]) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = [w[0] - e[0] * t, w[1] - e[1] * t, w[2] - e[2] * t];
        best = best.min((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt());
    }
    best
}

impl Doorway<'_> {
    /// How far a vertex of the group is from the portal: from its plane where it lies straight
    /// across from the outline, negative beyond the plane (`0x7d7a84`), else from the nearest edge.
    fn distance(&self, p: [f32; 3]) -> f32 {
        let [nx, ny, nz, d] = self.plane;
        let off = nx * p[0] + ny * p[1] + nz * p[2] + d;
        let on_plane = if off.abs() < PORTAL_SNAP {
            p
        } else {
            [p[0] - nx * off, p[1] - ny * off, p[2] - nz * off]
        };
        if !outline_holds(self.corners, self.plane, on_plane) {
            outline_distance(self.corners, p)
        } else if self.front {
            off
        } else {
            -off
        }
    }
}

/// How much of the outdoors reaches a vertex, 0 to 1 (`0x7d7900`-`0x7d7b78`): each doorway to the
/// outdoors adds `1 − 0.15·distance`, all of it beyond its plane, and a doorway to another room
/// within a yard keeps it all out.
fn doorway_fade(p: [f32; 3], doorways: &[Doorway]) -> f32 {
    let mut fade = 0.0_f32;
    for doorway in doorways {
        let distance = doorway.distance(p);
        if doorway.outdoors {
            let adds = 1.0 - distance.max(0.0) * DOORWAY_FADE_SLOPE;
            if adds > DOORWAY_FADE_MIN {
                fade += adds;
            }
        } else if distance.abs() < 1.0 {
            return 0.0;
        }
    }
    fade.min(1.0)
}

/// The reference's doorway fade (`0x7d78c0`), run once per group in place over the MOCV of its
/// TRANS-batch vertices (`colors`, a prefix of the group's vertices) before any draw. Each channel
/// goes toward `grey` by the vertex's [`doorway_fade`], and the alpha becomes the fade itself, 0 away
/// from every doorway, whatever was authored (`0x7d7be6`).
fn fade_doorway_vertices(
    colors: &mut [Color],
    group: &WmoGroup,
    root: &WmoRoot,
    header_refs: (u16, u16),
    grey: u8,
) {
    let portals = root.portals();
    let infos = root.group_infos();
    let (start, count) = (header_refs.0 as usize, header_refs.1 as usize);
    let doorways: Vec<Doorway> = portals
        .refs
        .get(start..start + count)
        .unwrap_or(&[])
        .iter()
        .filter_map(|r| {
            let info = portals.infos.get(r.portal as usize)?;
            let first = info.start_vertex as usize;
            Some(Doorway {
                corners: portals.vertices.get(first..first + info.count as usize)?,
                plane: info.plane,
                front: r.side == 1,
                outdoors: !infos.get(r.group as usize)?.interior,
            })
        })
        .collect();
    for (c, p) in colors.iter_mut().zip(&group.vertex_positions) {
        let fade = doorway_fade([p.x, p.y, p.z], &doorways);
        // The reference stores an integer by the FPU's rounding, to the nearest and even on a tie.
        let toward = |ch: u8| {
            let ch = f32::from(ch);
            ((f32::from(grey) - ch) * fade + ch).round_ties_even() as u8
        };
        *c = Color {
            r: toward(c.r),
            g: toward(c.g),
            b: toward(c.b),
            a: (fade * 255.0).round_ties_even() as u8,
        };
    }
}

/// The group's MOCV as the renderer uploads it, BGRA, with the doorway fade applied.
pub fn wmo_group_fixed_colors(group_bytes: &[u8], root: &WmoRoot) -> Option<Vec<[u8; 4]>> {
    let Ok(ParsedWmo::Group(group)) = parse_wmo(&mut Cursor::new(group_bytes)) else {
        return None;
    };
    let colors = fixed_colors(&group, group_bytes, root)?;
    Some(colors.iter().map(|c| [c.b, c.g, c.r, c.a]).collect())
}

/// Whether an antiportal group's batches draw. The group load turns its triangles into occluders
/// and zeroes its INT and EXT batch counts (`0x7d81c0`, `0x7d82c9`). The classic drawer without
/// MOCV loops to the EXT count (`0x7ac9c6`), so it draws none; the classic one with MOCV
/// (`0x7acfef`) and the unified one loop over every batch.
fn antiportal_draws(unified: bool, has_mocv: bool) -> bool {
    unified || has_mocv
}

/// The group's MOCV as authored, BGRA.
pub fn wmo_group_raw_colors(group_bytes: &[u8]) -> Option<Vec<[u8; 4]>> {
    let Ok(ParsedWmo::Group(group)) = parse_wmo(&mut Cursor::new(group_bytes)) else {
        return None;
    };
    let colors = parallel_colors(&group)?;
    Some(colors.iter().map(|c| [c.b, c.g, c.r, c.a]).collect())
}

/// The group's MOCV parallel to its positions. A MOCV clamped at EOF comes back one colour short
/// (`Undercity_144.wmo` holds 1159 of 1160 bytes) and is padded from the last colour; a larger
/// shortfall is a broken bake and reads `None`.
fn parallel_colors(group: &WmoGroup) -> Option<Vec<Color>> {
    let (have, want) = (group.vertex_colors.len(), group.vertex_positions.len());
    if have == want {
        return Some(group.vertex_colors.clone());
    }
    let last = (have + 1 == want).then(|| group.vertex_colors.last().copied())??;
    let mut colors = group.vertex_colors.clone();
    colors.push(last);
    Some(colors)
}

/// The MOCV fix-up the 3.3.5a group load runs unless MOHD `0x8` is set (`0x7d7380`): a vertex
/// below `trans_end` (a TRANS batch's) halves its RGB and keeps its alpha; any other takes
/// `min(255, (c + c·a/64) / 2)` per channel and alpha 255. The halving pairs with the effects'
/// Mod2x (`MapObj.wfx`, `MapObjU.wfx`).
fn fix_up_mocv(colors: &mut [Color], trans_end: usize) {
    for (i, c) in colors.iter_mut().enumerate() {
        if i < trans_end {
            c.r >>= 1;
            c.g >>= 1;
            c.b >>= 1;
        } else {
            let a = u32::from(c.a);
            let lift = |ch: u8| {
                let ch = u32::from(ch);
                ((((ch * a) >> 6) + ch) >> 1).min(255) as u8
            };
            c.r = lift(c.r);
            c.g = lift(c.g);
            c.b = lift(c.b);
            c.a = 255;
        }
    }
}

/// One past the last TRANS-batch vertex: MOGP `+0x28` TRANS batches, the last one's MOBA
/// `maxIndex + 1`, 0 with none (`0x7d7386`); the fix-up and the 3.3.5a fade split on it.
fn trans_vertex_end(group: &WmoGroup, group_bytes: &[u8]) -> usize {
    let trans_n = find_wmo_chunk(group_bytes, b"PGOM")
        .filter(|m| m.len() >= 0x2a)
        .map_or(0, |m| usize::from(u16::from_le_bytes([m[0x28], m[0x29]])));
    trans_n
        .checked_sub(1)
        .and_then(|last| group.render_batches.get(last))
        .map_or(0, |b| usize::from(b.max_index) + 1)
}

/// Zeroes the alpha of an INT batch's vertices below the TRANS end: the fix-up lifts by the alpha
/// only past it (`0x7d73db`), so there the alpha is the doorway fade and no self-illumination.
/// `globals` are the vertices' indices in the group.
fn drop_trans_glow(colors: &mut [[f32; 4]], globals: &[u32], trans_end: usize) {
    for (c, &g) in colors.iter_mut().zip(globals) {
        if (g as usize) < trans_end {
            c[3] = 0.0;
        }
    }
}

/// The MOCV as 12340 holds it. The load runs the fix-up (`0x7d7380`) on every group with a MOCV
/// unless MOHD `0x8` (`0x7d7d0c`), whatever MOHD `0x2` says, and the fade at the first draw unless
/// MOHD `0x1` (`0x7d841d`, `0x7abf80`), walking the TRANS-batch vertices alone (`0x7d78c0`, up to the
/// last one's `maxIndex`).
fn live_colors(group: &WmoGroup, group_bytes: &[u8], root: &WmoRoot) -> Option<Vec<Color>> {
    let mut colors = parallel_colors(group)?;
    let law = root.light_law();
    let trans_end = trans_vertex_end(group, group_bytes).min(colors.len());
    if law.mocv_fixup {
        fix_up_mocv(&mut colors, trans_end);
    }
    if law.doorway_fade {
        let refs = portal_refs(group_bytes);
        fade_doorway_vertices(&mut colors[..trans_end], group, root, refs, DOORWAY_GREY);
    }
    Some(colors)
}

/// The group's portal reference range, `(start, count)`, from its header.
fn portal_refs(group_bytes: &[u8]) -> (u16, u16) {
    wmo_group_header(group_bytes).map_or((0, 0), |h| (h.portal_ref_start, h.portal_ref_count))
}

/// The MOCV as the group draws it: [`live_colors`] under MOHD `0x2`. A root without it keeps its
/// authored bytes here instead of the fix-up: its interior shader (`tex·MOCV·(1 + 4·MOCV.a)`) folds
/// the fix-up and Mod2x together, so the fade runs on the authored bytes of its TRANS vertices,
/// toward twice the grey, where 12340 halves, fades and then doubles.
fn fixed_colors(group: &WmoGroup, group_bytes: &[u8], root: &WmoRoot) -> Option<Vec<Color>> {
    let law = root.light_law();
    if law.unified.is_some() {
        return live_colors(group, group_bytes, root);
    }
    let mut colors = parallel_colors(group)?;
    let trans_end = trans_vertex_end(group, group_bytes).min(colors.len());
    if law.doorway_fade {
        let refs = portal_refs(group_bytes);
        let grey = 2 * DOORWAY_GREY;
        fade_doorway_vertices(&mut colors[..trans_end], group, root, refs, grey);
    }
    Some(colors)
}

/// Whether texture 1 repeats in U and V: MOMT flag `0x40` clamps U and `0x80` V. All three drawers
/// set it (`0x7a959c`, `0x7ac949`, `0x7acc14`) through `0x685d40`, whose bits GL reads as
/// REPEAT or CLAMP_TO_EDGE (`0x69d66e`).
fn texture1_wrap(flags: u32) -> (bool, bool) {
    (flags & 0x40 == 0, flags & 0x80 == 0)
}

/// Group `index`'s batches ([`wmo_group_submeshes`]), each carrying the group's light sphere
/// ([`RenderSubmesh::wmo_sphere`], [`WmoGroupInfo::light_sphere`]): the reference gathers the M2
/// point lights for every drawn group round it (`0x7964a0`), so every batch the group draws takes
/// the same four. A group past the root's MOGI table gets none.
pub fn wmo_group_submeshes_in(
    group_bytes: &[u8],
    root: &WmoRoot,
    index: usize,
) -> Result<Vec<RenderSubmesh>> {
    WmoGroupFile::parse(group_bytes).map_or_else(|| Ok(Vec::new()), |f| f.submeshes_in(root, index))
}

/// Build one group's render submeshes against `root`; empty if the bytes are not a group.
pub fn wmo_group_submeshes(group_bytes: &[u8], root: &WmoRoot) -> Result<Vec<RenderSubmesh>> {
    WmoGroupFile::parse(group_bytes).map_or_else(|| Ok(Vec::new()), |f| f.submeshes(root))
}

impl WmoGroupFile<'_> {
    /// [`wmo_group_submeshes_in`] of the parsed file.
    pub fn submeshes_in(&self, root: &WmoRoot, index: usize) -> Result<Vec<RenderSubmesh>> {
        let wmo_sphere = root
            .group_infos()
            .get(index)
            .map(WmoGroupInfo::light_sphere);
        Ok(self
            .submeshes(root)?
            .into_iter()
            .map(|s| RenderSubmesh { wmo_sphere, ..s })
            .collect())
    }

    /// [`wmo_group_submeshes`] of the parsed file.
    pub fn submeshes(&self, root: &WmoRoot) -> Result<Vec<RenderSubmesh>> {
        submeshes_of(&self.group, self.bytes, root)
    }
}

/// [`wmo_group_submeshes`] of a parsed group and its file's bytes.
fn submeshes_of(
    group: &WmoGroup,
    group_bytes: &[u8],
    root: &WmoRoot,
) -> Result<Vec<RenderSubmesh>> {
    // The reference fades once per group, gated on its done bit `+0x198 & 2` (`0x7abf80`); a group
    // loads once, so the load is the gate.
    let colors = fixed_colors(group, group_bytes, root).unwrap_or_default();
    let trans_end = trans_vertex_end(group, group_bytes);
    let law = root.light_law();
    let mogp = find_wmo_chunk(group_bytes, b"PGOM");
    let antiportal = mogp
        .and_then(|m| m.first_chunk::<4>())
        .is_some_and(|name| root.is_antiportal(u32::from_le_bytes(*name)));
    if antiportal && !antiportal_draws(law.unified.is_some(), !group.vertex_colors.is_empty()) {
        return Ok(Vec::new());
    }
    let ParsedWmo::Root(root) = &root.parsed else {
        anyhow::bail!("WmoRoot is not a root");
    };
    // MOGP `+0x28`/`+0x2a`: MOBA batches run TRANS, then INT, then EXT, the class deciding an
    // interior group's lighting; a short header reads all EXT.
    let (trans_n, int_n) = mogp
        .filter(|m| m.len() >= 0x2c)
        .map_or((0usize, 0usize), |m| {
            (
                u16::from_le_bytes([m[0x28], m[0x29]]) as usize,
                u16::from_le_bytes([m[0x2a], m[0x2b]]) as usize,
            )
        });
    // An antiportal's INT count is zeroed too, so its INT batches draw as EXT.
    let int_n = if antiportal { 0 } else { int_n };
    let mut out = Vec::new();
    {
        let has_normals = group.vertex_normals.len() == group.vertex_positions.len();
        let has_colors = colors.len() == group.vertex_positions.len();
        // Neither exterior (`0x8`) nor exterior-lit (`0x40`): the reference's interior test.
        let interior = (group.flags & 0x48) == 0;
        // The classic drawer the group draw picks, by the MOCV pointer (`+0x108`, `0x7abfdb`) and
        // not by `0x48`: it decides the TRANS batches' blend ([`draws_in_two_passes`]). The
        // lighting below still follows `interior`.
        let has_mocv = !group.vertex_colors.is_empty();
        let vertex = |g: u32| {
            let p = &group.vertex_positions[g as usize];
            let n = group
                .vertex_normals
                .get(g as usize)
                .map_or([0.0, 1.0, 0.0], |n| [n.x, n.y, n.z]);
            let uv = group
                .texture_coords
                .get(g as usize)
                .map_or([0.0, 0.0], |t| [t.u, t.v]);
            // MOCV RGB is the shade multiplier; the alpha rides along and is forced opaque below
            // where it is not lighting data. No MOCV is white.
            let c = colors.get(g as usize).map_or([1.0, 1.0, 1.0, 1.0], |c| {
                [
                    c.r as f32 / 255.0,
                    c.g as f32 / 255.0,
                    c.b as f32 / 255.0,
                    c.a as f32 / 255.0,
                ]
            });
            ([p.x, p.y, p.z], n, uv, c)
        };
        for (bi, batch) in group.render_batches.iter().enumerate() {
            let class = if bi < trans_n {
                WmoBatchClass::Trans
            } else if bi < trans_n + int_n {
                WmoBatchClass::Int
            } else {
                WmoBatchClass::Ext
            };
            let start = batch.start_index as usize;
            let global_indices: Vec<u32> = group
                .vertex_indices
                .get(start..start + batch.count as usize)
                .unwrap_or(&[])
                .iter()
                .map(|&i| u32::from(i))
                .filter(|&g| (g as usize) < group.vertex_positions.len())
                .collect();
            if global_indices.is_empty() {
                continue;
            }
            let material = root.materials.get(batch.material_id as usize);
            let texture = material
                .map(|m| m.get_texture1_index(&root.texture_offset_index_map))
                .and_then(|i| root.textures.get(i as usize))
                .cloned()
                .filter(|s| !s.is_empty());
            let two_pass = draws_in_two_passes(class, law.unified.is_some(), has_mocv);
            let material_blend = wmo_blend(material.map_or(0, |m| m.blend_mode));
            let (blend, additive) = if two_pass {
                (ModelBlend::Opaque, false)
            } else {
                material_blend
            };
            // MOMT flags: UNLIT `0x01` draws an exterior batch fullbright and is ignored by the
            // interior drawer; SIDN `0x10` adds the night-glow colour inside the lit sum; WINDOW
            // `0x20` gives an interior batch the brighter midpoint light.
            let flags = material.map_or(0, |m| m.flags);
            // The unified drawer reads UNLIT in every group, on a TRANS batch's lit pass too
            // (`0x7a9634`); its interior sections ignore it.
            let emissive = (!interior || law.unified.is_some()) && flags & 0x01 != 0;
            // UNCULLED `0x04`: without it the reference back-face culls the batch. Two-sided cloth
            // is authored as the same faces twice with reversed winding, so drawing both sides
            // z-fights. A WMO has no skeleton: the skin is unused.
            let (mut submesh, globals) = remap_submesh(
                global_indices.into_iter(),
                vertex,
                texture,
                blend,
                flags & 0x04 != 0,
                interior,
                emissive,
            );
            submesh.additive = additive;
            // The caster keys each batch on its material's blend, whatever its draw: an alpha key
            // is cut (`0x7ab96f`), any other blend casts whole. Drawn opaque, a TRANS batch of an
            // alpha-key material is still cut in the shadow map, as the alpha-key batches are.
            submesh.shadow.cutout = two_pass && material_blend.0 == ModelBlend::AlphaTest;
            submesh.wmo_batch = Some(class);
            submesh.sidn = (flags & 0x10 != 0)
                .then(|| material.map(|m| m.sidn_rgb))
                .flatten();
            submesh.window = flags & 0x20 != 0;
            submesh.wmo_unified = law.unified;
            (submesh.wrap_x, submesh.wrap_y) = texture1_wrap(flags);
            let texture2 = material
                .map(|m| m.get_texture2_index(&root.texture_offset_index_map))
                .and_then(|i| root.textures.get(i as usize))
                .filter(|s| !s.is_empty())
                .cloned();
            // The material's own blend, a TRANS batch's too: an opaque one leaves the texel's alpha
            // out of the pass weights ([`WmoEffect::Diffuse`]).
            let alpha_shows = material_blend.0 != ModelBlend::Opaque;
            let effect = material.and_then(|m| {
                wmo_effect(
                    m.shader,
                    law.unified.is_some(),
                    alpha_shows,
                    texture2.is_some(),
                    group.texture_coords2.len() == group.vertex_positions.len()
                        && group.vertex_colors2.len() == group.vertex_positions.len(),
                )
                .or((two_pass && alpha_shows).then_some(WmoEffect::Diffuse))
            });
            if effect == Some(WmoEffect::Composite) {
                submesh.uvs2 = globals
                    .iter()
                    .map(|&g| {
                        let t = &group.texture_coords2[g as usize];
                        [t.u, t.v]
                    })
                    .collect();
                submesh.layer_blend = globals
                    .iter()
                    .map(|&g| f32::from(group.vertex_colors2[g as usize].a) / 255.0)
                    .collect();
            }
            submesh.combiner = effect.map(|e| Combiner {
                shader: CombinerShader::Wmo(e),
                texture2: texture2.filter(|_| !matches!(e, WmoEffect::Opaque | WmoEffect::Diffuse)),
                skin_slot2: None,
                // The drawer sets MOMT's clamp flags on texture 1 alone (`0x7a959c`).
                wrap2: (true, true),
                stage0_t2: false,
                // Env's stage 1 is the view-space reflection, generated per vertex.
                stage1_env: matches!(e, WmoEffect::Env | WmoEffect::EnvMetal),
                uv1: None,
            });
            if !has_normals {
                submesh.normals.clear(); // no MONR: the renderer computes flat normals
            }
            if !has_colors {
                // No MOCV: untinted, or under the unified law no light added (the vertex default
                // is black there, and `0x7f` grey, ×2 white, otherwise: `0x7c86f7`).
                submesh.vertex_colors.clear();
            }
            // MOCV alpha is lighting data on interior batches: TRANS reads it as the lit-to-bake
            // lerp factor, INT as the self-illumination mask (the reference's
            // `tex·MOCV·(1 + 4·a)`). The unified drawer lerps the TRANS batches of every group by
            // it (`0x7a95e7`). Elsewhere it is blend state, forced opaque.
            let alpha_is_light = if law.unified.is_some() {
                class == WmoBatchClass::Trans
            } else {
                interior && matches!(class, WmoBatchClass::Trans | WmoBatchClass::Int)
            };
            if !alpha_is_light {
                for c in &mut submesh.vertex_colors {
                    c[3] = 1.0;
                }
            } else if class == WmoBatchClass::Int {
                drop_trans_glow(&mut submesh.vertex_colors, &globals, trans_end);
            }
            submesh.fog_policy = wmo_fog(flags, law.unified.is_some(), class);
            out.push(submesh);
        }
    }
    Ok(out)
}

/// A batch's blend by `MOMT.blendMode`, and whether it adds. The mode indexes the device blend
/// directly (`0x7a9b51`, `0x7acf7c`), with no M2 remap: 3 is Add (SRC_ALPHA/ONE in the factor
/// table `0xad8d90`), 4 Mod (DST_COLOR/ZERO), 5 Mod2x (DST_COLOR/SRC_COLOR). An additive batch
/// takes the scene's fog as any other does: the WMO drawers never ask `0x7a8440` for its black
/// fog (`0x4`).
fn wmo_blend(mode: u32) -> (ModelBlend, bool) {
    match mode {
        0 => (ModelBlend::Opaque, false),
        1 => (ModelBlend::AlphaTest, false),
        3 => (ModelBlend::Blend, true),
        4 => (ModelBlend::Mod, false),
        5 => (ModelBlend::Mod2x, false),
        _ => (ModelBlend::Blend, false),
    }
}

/// Whether a batch draws as the two passes of a TRANS batch, whatever its material's blend: every
/// group's under the unified drawer (`0x7a95de`, its shader path), and under the classic law a
/// group's with MOCV. The group draw picks the classic drawer by the MOCV pointer (`+0x108`,
/// `0x7abfdb`), not by the `0x48` flags: with MOCV the interior one (`[0xcfbecc]` = `0x7ac9f0`,
/// TRANS test `0x7acc58`), without it the exterior one (`[0xcfbec4]` = `0x7ac6a0`), which reads
/// the material's blend for every batch (`0x7ac8fd`). On stock data every classic group with a
/// TRANS batch is interior and has MOCV, so the two tests agree there.
///
/// The first pass is blend 9, SrcAlphaOpaque (`0x7a9680`, `0x7accb7`), the second 7,
/// InvSrcAlphaAdd (`0x7a9740`, `0x7ace1e`): SRC_ALPHA/ZERO and INV_SRC_ALPHA/ONE in the factor
/// table `0xad8d90`, so the second pass fills what the first left. Each pass takes its alpha
/// reference from its blend (`0x873ee0`, table `0xad8b7c`), 0 for both, under the device's
/// GREATEREQUAL test (`0x6a3aa0`): nothing is cut and nothing shows through. The batch draws
/// opaque, without its material's alpha key.
fn draws_in_two_passes(class: WmoBatchClass, unified: bool, has_mocv: bool) -> bool {
    class == WmoBatchClass::Trans && (unified || has_mocv)
}

/// The effect a batch draws by MOMT shader where it is not Diffuse's, the index into the classic
/// (`0xd1c3f0`, at `0x7ac957`) or unified (`0xd1c3d4`, at `0x7a95a7`) table, unclamped.
/// - 1, 2, 4: alpha from the primary colour alone (`MapObjOpaque`), told apart only off an opaque
///   material (`alpha_shows`): under one, a TRANS batch's pass weight is the primary's alpha whatever
///   the shader, Diffuse too ([`WmoEffect::Diffuse`]).
/// - 3, 5, 6 naming no texture 2: loaded as 4 (`0x7d776a`), so Opaque too.
/// - 6 with texture 2: Composite under the unified drawer with the second MOTV and MOCV.
///   Deviates: the classic table has no slot 6 (its draw dereferences null, `0x87307d`), and an
///   index past the table or a Composite without the second sets has no stock effect; Benilla
///   draws Diffuse.
fn wmo_effect(
    shader: u32,
    unified: bool,
    alpha_shows: bool,
    has_texture2: bool,
    has_layers: bool,
) -> Option<WmoEffect> {
    let opaque = alpha_shows.then_some(WmoEffect::Opaque);
    match shader {
        1 | 2 | 4 => opaque,
        3 if has_texture2 => Some(WmoEffect::Env),
        5 if has_texture2 => Some(WmoEffect::EnvMetal),
        3 | 5 | 6 if !has_texture2 => opaque,
        6 if unified && has_texture2 && has_layers => Some(WmoEffect::Composite),
        _ => None,
    }
}

/// A batch's fog: MOMT UNFOGGED `0x02` turns it off in the classic drawers (`0x7ac7fb`,
/// `0x7acc9a`, `0x7ace75`), and in the unified one on a TRANS batch alone, for both its passes
/// (`0x7a95e7`, `0x7a96dc`); its other batches fog whatever the flag (`0x7a9aac`, `0x7a9af5`).
fn wmo_fog(flags: u32, unified: bool, class: WmoBatchClass) -> FogPolicy {
    if flags & 0x02 != 0 && (!unified || class == WmoBatchClass::Trans) {
        FogPolicy::Off
    } else {
        FogPolicy::Scene
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_bytes::chunk;
    use super::*;

    /// A root without MOHD `0x4`: `groupLiquid` and the tiles carry the type nibble.
    const LEGACY: WmoLiquidRule = WmoLiquidRule { mohd_ids: false };

    /// The antiportal group's occluder segments (`0x7d81c0`): each triangle's edge between the two
    /// vertices above its mean height; a triangle with one vertex at or below it adds none.
    #[test]
    fn an_antiportal_groups_top_edge_is_its_occluder_segment() {
        let mut hdr = vec![0u8; 68];
        hdr[0..4].copy_from_slice(&5u32.to_le_bytes()); // MOGP name offset
        let mut mopy = Vec::new();
        mopy.extend_from_slice(&[0, 0]);
        mopy.extend_from_slice(&[0, 0]);
        let mut movi = Vec::new();
        for i in [0u16, 1, 2, 3, 4, 5] {
            movi.extend_from_slice(&i.to_le_bytes());
        }
        let mut movt = Vec::new();
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 10.0],
            [2.0, 0.0, 8.0],
            [3.0, 0.0, 0.0],
            [4.0, 0.0, 10.0],
            [5.0, 0.0, 1.0],
        ] {
            for c in p {
                movt.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut payload = hdr;
        payload.extend(chunk(b"YPOM", &mopy));
        payload.extend(chunk(b"IVOM", &movi));
        payload.extend(chunk(b"TVOM", &movt));
        let mut group = Vec::new();
        group.extend(chunk(b"REVM", &17u32.to_le_bytes()));
        group.extend(chunk(b"PGOM", &payload));

        let h = wmo_group_header(&group).expect("group header");
        assert_eq!(h.name_offset, 5);
        let segments = wmo_group_antiportal_segments(&group);
        assert_eq!(
            segments,
            vec![([1.0, 0.0, 10.0], [2.0, 0.0, 8.0])],
            "only the triangle with two vertices above its mean height yields an edge"
        );
    }

    /// An antiportal group's EXT and INT batch counts are zeroed (`0x7d82c9`, `0x7d82cd`), so the
    /// classic drawer without MOCV draws none of it (`0x7ac730`), while an ordinary group keeps all
    /// three classes.
    #[test]
    fn an_antiportal_group_without_mocv_draws_nothing() {
        let mut root_bytes = Vec::new();
        root_bytes.extend(chunk(b"DHOM", &[0u8; 64]));
        root_bytes.extend(chunk(b"NGOM", b"room\0antiportal\0"));
        let root = parse_wmo_root(&root_bytes).expect("a synthetic root");

        let group = |name_offset: u32| {
            let mut hdr = vec![0u8; 68];
            hdr[0..4].copy_from_slice(&name_offset.to_le_bytes());
            // MOGP +0x28/+0x2a/+0x2c: one TRANS, one INT and one EXT batch.
            hdr[0x28..0x2a].copy_from_slice(&1u16.to_le_bytes());
            hdr[0x2a..0x2c].copy_from_slice(&1u16.to_le_bytes());
            hdr[0x2c..0x2e].copy_from_slice(&1u16.to_le_bytes());
            let mut movt = Vec::new();
            for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
                for c in p {
                    movt.extend_from_slice(&c.to_le_bytes());
                }
            }
            let mut movi = Vec::new();
            for i in [0u16, 1, 2] {
                movi.extend_from_slice(&i.to_le_bytes());
            }
            let mut moba = Vec::new();
            for _ in 0..3 {
                let mut b = [0u8; 24];
                b[12..16].copy_from_slice(&0u32.to_le_bytes());
                b[16..18].copy_from_slice(&3u16.to_le_bytes());
                b[20..22].copy_from_slice(&2u16.to_le_bytes());
                moba.extend_from_slice(&b);
            }
            let mut payload = hdr;
            payload.extend(chunk(b"ABOM", &moba));
            payload.extend(chunk(b"IVOM", &movi));
            payload.extend(chunk(b"TVOM", &movt));
            let mut g = Vec::new();
            g.extend(chunk(b"REVM", &17u32.to_le_bytes()));
            g.extend(chunk(b"PGOM", &payload));
            g
        };

        let room = wmo_group_submeshes(&group(0), &root).expect("room submeshes");
        assert_eq!(
            room.iter().map(|s| s.wmo_batch).collect::<Vec<_>>(),
            vec![
                Some(WmoBatchClass::Trans),
                Some(WmoBatchClass::Int),
                Some(WmoBatchClass::Ext)
            ],
            "an ordinary group keeps all three batch classes"
        );
        let antiportal = wmo_group_submeshes(&group(5), &root).expect("antiportal submeshes");
        assert!(
            antiportal.is_empty(),
            "the classic drawer without MOCV loops to the zeroed EXT count"
        );
    }

    /// A root of one material: its MOHD flags, MOMT blend and MOMT shader.
    fn one_material_root(mohd_flags: u16, blend: u32, shader: u32) -> WmoRoot {
        let mut mohd = [0u8; 64];
        mohd[0x3c..0x3e].copy_from_slice(&mohd_flags.to_le_bytes());
        let mut momt = [0u8; 64];
        momt[4..8].copy_from_slice(&shader.to_le_bytes());
        momt[8..12].copy_from_slice(&blend.to_le_bytes());
        let mut b = chunk(b"DHOM", &mohd);
        b.extend(chunk(b"TMOM", &momt));
        parse_wmo_root(&b).expect("a synthetic root")
    }

    /// One TRANS batch, then one INT batch, both of material 0; with MOCV under MOGP `0x4`.
    fn trans_int_group(group_flags: u32, mocv: bool) -> Vec<u8> {
        let flags = if mocv { group_flags | 0x4 } else { group_flags };
        let mut hdr = vec![0u8; 68];
        hdr[8..12].copy_from_slice(&flags.to_le_bytes());
        hdr[0x28..0x2a].copy_from_slice(&1u16.to_le_bytes());
        hdr[0x2a..0x2c].copy_from_slice(&1u16.to_le_bytes());
        let mut movt = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for c in p {
                movt.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut movi = Vec::new();
        for i in [0u16, 1, 2] {
            movi.extend_from_slice(&i.to_le_bytes());
        }
        let mut moba = Vec::new();
        for _ in 0..2 {
            let mut b = [0u8; 24];
            b[16..18].copy_from_slice(&3u16.to_le_bytes());
            b[20..22].copy_from_slice(&2u16.to_le_bytes());
            moba.extend_from_slice(&b);
        }
        let mut payload = hdr;
        payload.extend(chunk(b"ABOM", &moba));
        payload.extend(chunk(b"IVOM", &movi));
        payload.extend(chunk(b"TVOM", &movt));
        if mocv {
            payload.extend(chunk(b"VCOM", &[0x80u8; 12]));
        }
        let mut g = Vec::new();
        g.extend(chunk(b"REVM", &17u32.to_le_bytes()));
        g.extend(chunk(b"PGOM", &payload));
        g
    }

    /// A TRANS batch draws opaque in its two passes, blend 9 then 7 whatever its material's
    /// (`0x7a9680`, `0x7a9740`; `0x7accb7`, `0x7ace1e`), both with alpha reference 0: an alpha-key
    /// or additive material neither cuts nor adds it. The classic drawer is the interior one by MOCV,
    /// whatever the `0x48` flags (`0x7abfdb`); the exterior one, for a group without MOCV, keeps the
    /// material's blend (`0x7ac8fd`), as INT and EXT batches do everywhere. In the shadow maps an
    /// alpha-key TRANS batch is still cut (`0x7ab760` keys on the MOMT blend, `0x7ab96f`).
    #[test]
    fn a_trans_batch_draws_opaque_in_its_two_passes() {
        let (root, group) = (one_material_root, trans_int_group);
        let drawn = |mohd_flags: u16, group_flags: u32, mocv: bool, blend: u32| {
            wmo_group_submeshes(&group(group_flags, mocv), &root(mohd_flags, blend, 0))
                .expect("submeshes")
                .iter()
                .map(|s| (s.wmo_batch, s.blend, s.additive))
                .collect::<Vec<_>>()
        };
        let (trans, int) = (Some(WmoBatchClass::Trans), Some(WmoBatchClass::Int));
        let (interior, exterior, unified) = (0x0, 0x8, 0x2);
        assert_eq!(
            drawn(0, interior, true, 1),
            [
                (trans, ModelBlend::Opaque, false),
                (int, ModelBlend::AlphaTest, false)
            ],
            "classic interior with MOCV: the TRANS batch has no alpha key"
        );
        // The classic drawer goes by MOCV (`0x7abfdb`), not by the `0x48` flags.
        assert_eq!(
            drawn(0, exterior, true, 1)[0],
            (trans, ModelBlend::Opaque, false),
            "classic exterior-flagged group with MOCV: the interior drawer's two passes"
        );
        assert_eq!(
            drawn(0, interior, false, 1)[0],
            (trans, ModelBlend::AlphaTest, false),
            "classic interior-flagged group without MOCV: the exterior drawer keeps the blend"
        );
        assert_eq!(
            drawn(unified, exterior, false, 1)[0],
            (trans, ModelBlend::Opaque, false),
            "unified, in an exterior group without MOCV too"
        );
        assert_eq!(
            drawn(unified, interior, true, 3),
            [
                (trans, ModelBlend::Opaque, false),
                (int, ModelBlend::Blend, true)
            ],
            "an additive material adds nothing in the two passes"
        );
        assert_eq!(
            drawn(0, exterior, false, 1)[0],
            (trans, ModelBlend::AlphaTest, false),
            "the classic exterior drawer keeps the material's blend"
        );
        // The caster keys on the material's blend, not on the two passes (`0x7ab96f`): an
        // alpha-key TRANS batch drawn opaque is still cut in the shadow maps; an AlphaTest batch
        // cuts by its blend, and any other blend casts whole.
        let cut = |mohd_flags: u16, group_flags: u32, mocv: bool, blend: u32| {
            wmo_group_submeshes(&group(group_flags, mocv), &root(mohd_flags, blend, 0))
                .expect("submeshes")
                .iter()
                .map(|s| s.shadow.cutout)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            cut(unified, exterior, false, 1),
            [true, false],
            "unified: the alpha-key TRANS batch is cut as a caster"
        );
        assert_eq!(
            cut(0, exterior, true, 1),
            [true, false],
            "classic with MOCV: the alpha-key TRANS batch is cut as a caster"
        );
        assert_eq!(
            cut(0, exterior, false, 1),
            [false, false],
            "the exterior drawer's TRANS batch alpha-tests by its blend"
        );
        assert_eq!(cut(unified, exterior, false, 0), [false, false], "opaque");
        assert_eq!(cut(unified, exterior, false, 3), [false, false], "additive");
    }

    /// Only a material that is not opaque brings the texel's alpha into a TRANS batch's pass weights
    /// (`MapObjDiffuse.bls`). Under an opaque one a Diffuse texture with alpha is drawn by Opaque
    /// (`0x7a94e4`-`0x7a94f3`, `0x7acb5c`-`0x7acb6e`: a texture whose opaque bit is clear), so the
    /// weight is MOCV.a alone and the batch carries no effect.
    #[test]
    fn a_trans_batch_reads_the_texel_alpha_only_off_an_opaque_material() {
        assert!(draws_in_two_passes(WmoBatchClass::Trans, false, true));
        assert!(draws_in_two_passes(WmoBatchClass::Trans, true, false));
        assert!(!draws_in_two_passes(WmoBatchClass::Trans, false, false));
        assert!(!draws_in_two_passes(WmoBatchClass::Int, true, true));
        assert!(!draws_in_two_passes(WmoBatchClass::Ext, true, true));
        for mohd_flags in [0u16, 0x2] {
            let effects = |blend: u32, shader: u32| {
                wmo_group_submeshes(
                    &trans_int_group(0x0, true),
                    &one_material_root(mohd_flags, blend, shader),
                )
                .expect("submeshes")
                .iter()
                .map(|s| s.combiner.as_ref().map(|c| c.shader))
                .collect::<Vec<_>>()
            };
            let (diffuse, opaque) = (
                Some(CombinerShader::Wmo(WmoEffect::Diffuse)),
                Some(CombinerShader::Wmo(WmoEffect::Opaque)),
            );
            assert_eq!(effects(0, 0), [None, None], "Diffuse, opaque");
            assert_eq!(effects(0, 1), [None, None], "Specular, opaque");
            assert_eq!(effects(1, 0), [diffuse, None], "Diffuse, alpha key");
            assert_eq!(effects(3, 0), [diffuse, None], "Diffuse, additive");
            assert_eq!(effects(1, 1), [opaque, opaque], "Specular, alpha key");
        }
    }

    /// MOMT `0x40` clamps texture 1 in U and `0x80` in V, each on its own.
    #[test]
    fn momt_flags_clamp_texture_1() {
        assert_eq!(texture1_wrap(0x3f), (true, true));
        assert_eq!(texture1_wrap(0x40), (false, true));
        assert_eq!(texture1_wrap(0x80), (true, false));
        assert_eq!(texture1_wrap(0xc0), (false, false));
    }

    /// `0x7d7380`: a TRANS vertex halves its RGB and keeps its alpha; any other vertex lifts by
    /// its alpha, `(c + c·a/64) / 2` capped at 255, and goes opaque.
    #[test]
    fn the_mocv_fix_up_halves_trans_and_lifts_the_rest_by_alpha() {
        let c = |r, g, b, a| Color { b, g, r, a };
        let mut colors = vec![
            c(200, 101, 51, 77), // TRANS
            c(100, 101, 0, 128), // 100·128/64 = 200, (200 + 100)/2 = 150
            c(200, 101, 51, 255),
            c(101, 3, 255, 0),
        ];
        fix_up_mocv(&mut colors, 1);
        let rgba = |c: &Color| [c.r, c.g, c.b, c.a];
        assert_eq!(rgba(&colors[0]), [100, 50, 25, 77]);
        assert_eq!(rgba(&colors[1]), [150, 151, 0, 255]);
        assert_eq!(rgba(&colors[2]), [255, 251, 127, 255], "capped at 255");
        assert_eq!(rgba(&colors[3]), [50, 1, 127, 255], "alpha 0 only halves");
    }

    /// A doorway 10 yards wide and high in the plane x = 0, for a room on its +x side.
    const DOOR: [[f32; 3]; 4] = [
        [0.0, -5.0, 0.0],
        [0.0, 5.0, 0.0],
        [0.0, 5.0, 10.0],
        [0.0, -5.0, 10.0],
    ];

    fn door(outdoors: bool) -> Doorway<'static> {
        Doorway {
            corners: &DOOR,
            plane: [1.0, 0.0, 0.0, 0.0],
            front: true,
            outdoors,
        }
    }

    fn near(got: f32, want: f32) {
        assert!((got - want).abs() < 1e-5, "got {got}, want {want}");
    }

    /// `0x7d7a84`: straight across from the outline the distance is the plane's, counted from the
    /// group's side, and all of the outdoors reaches what lies beyond it.
    #[test]
    fn a_vertex_across_from_a_doorway_fades_by_its_distance_to_the_plane() {
        near(doorway_fade([2.0, 0.0, 5.0], &[door(true)]), 0.7);
        near(doorway_fade([-3.0, 0.0, 5.0], &[door(true)]), 1.0);
        let behind = Doorway {
            front: false,
            ..door(true)
        };
        near(doorway_fade([-2.0, 0.0, 5.0], &[behind]), 0.7);
    }

    /// `0x982ffd`: within 0.01 yards of a sloped plane the vertex itself is tested against the outline,
    /// here on its upper edge, where straight across the plane it would be past it.
    #[test]
    fn a_vertex_on_a_sloped_doorway_is_tested_where_it_is() {
        let slope = Doorway {
            corners: &[
                [-5.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [5.0, 4.0, -3.0],
                [-5.0, 4.0, -3.0],
            ],
            plane: [0.0, 0.6, 0.8, 0.0],
            ..door(true)
        };
        near(slope.distance([0.0, 4.0, -3.00625]), -0.005);
        near(slope.distance([0.0, 4.0, -3.025]), 0.025);
    }

    /// `0x984db0`: beside the outline the distance is the nearest edge's, on either side of the plane.
    #[test]
    fn a_vertex_beside_a_doorway_fades_by_its_distance_to_the_edge() {
        near(doorway_fade([3.0, 9.0, 5.0], &[door(true)]), 0.25);
        near(doorway_fade([-3.0, 9.0, 5.0], &[door(true)]), 0.25);
        near(doorway_fade([0.0, 12.0, 5.0], &[door(true)]), 0.0);
    }

    /// `0x7d7b02`: the doorways to the outdoors add up, to 1 at most (`0x7d7b73`).
    #[test]
    fn doorways_to_the_outdoors_add_up() {
        near(doorway_fade([5.0, 0.0, 5.0], &[door(true)]), 0.25);
        near(
            doorway_fade([5.0, 0.0, 5.0], &[door(true), door(true)]),
            0.5,
        );
        near(
            doorway_fade([1.0, 0.0, 5.0], &[door(true), door(true)]),
            1.0,
        );
    }

    /// `0x7d7afd`: a doorway that would add 0.001 or less adds nothing.
    #[test]
    fn a_doorway_at_the_end_of_its_reach_adds_nothing() {
        assert!(doorway_fade([6.65, 0.0, 5.0], &[door(true)]) > 0.0);
        assert_eq!(doorway_fade([6.664, 0.0, 5.0], &[door(true)]), 0.0);
    }

    /// `0x7d7b0a`: a doorway to another room within a yard keeps the outdoors out, in either order
    /// and on either side of it.
    #[test]
    fn a_doorway_to_another_room_ends_the_fade() {
        let room = |x: f32| Doorway {
            plane: [1.0, 0.0, 0.0, -x],
            ..door(false)
        };
        let p = [2.0, 0.0, 5.0];
        for x in [1.5, 2.5] {
            assert_eq!(doorway_fade(p, &[door(true), room(x)]), 0.0);
            assert_eq!(doorway_fade(p, &[room(x), door(true)]), 0.0);
        }
        for x in [1.0, 3.0] {
            near(doorway_fade(p, &[door(true), room(x)]), 0.7);
        }
    }

    /// `0x9830d0` on the outline itself, where the frames of doors and the floors under them have
    /// vertices: the upper edge is in and the lower one, where the floor meets the sill, is out.
    #[test]
    fn an_outline_holds_its_upper_edge_and_not_its_lower() {
        let across_x = [1.0, 0.0, 0.0, 0.0];
        let at = |y, z| outline_holds(&DOOR, across_x, [0.0, y, z]);
        assert!(at(0.0, 5.0));
        assert!(!at(6.0, 5.0) && !at(0.0, 11.0));
        assert!(at(-5.0, 5.0) && at(5.0, 5.0), "the posts");
        assert!(at(0.0, 10.0), "the lintel");
        assert!(!at(0.0, 0.0), "the sill");
        // With y dropped the count runs along x, so there it is a side that is out.
        let turned = DOOR.map(|[x, y, z]| [y, x, z]);
        let across_y = [0.0, 1.0, 0.0, 0.0];
        assert!(outline_holds(&turned, across_y, [5.0, 0.0, 5.0]));
        assert!(!outline_holds(&turned, across_y, [-5.0, 0.0, 5.0]));
    }

    /// The product test at 53 bits, as on 12340's x87 unit: of two points on a door's slanted post
    /// the first is in and the second out, where floats answer the other way.
    #[test]
    fn a_slanted_post_is_counted_at_53_bits() {
        let x = 1234.5;
        let corners = [
            [x, -2.5, 0.0],
            [x, 2.5, 0.0],
            [x, 1.75, 4.25],
            [x, -2.5, 4.25],
        ];
        let at = |y, z| outline_holds(&corners, [1.0, 0.0, 0.0, -x], [x, y, z]);
        assert!(at(2.366_129_6, 0.758_598_7), "in");
        assert!(!at(2.277_716, 1.259_609_8), "out");
    }

    /// A normal whose two largest components tie drops the later axis (`0x9829b0`); one whose x is
    /// not a number drops y when |y| is over |z|, since every comparison with it is false.
    #[test]
    fn an_outline_drops_the_later_axis_of_a_tie() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let wall = [
            [-5.0, 5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, -5.0, 10.0],
            [-5.0, 5.0, 10.0],
        ];
        // Counted as across y, along x: the post at +x is in, the lintel out.
        assert!(outline_holds(&wall, [s, s, 0.0, 0.0], [5.0, -5.0, 5.0]));
        assert!(!outline_holds(&wall, [s, s, 0.0, 0.0], [0.0, 0.0, 10.0]));
        let nan_x = [f32::NAN, s, 0.0, 0.0];
        assert!(outline_holds(&wall, nan_x, [5.0, -5.0, 5.0]));
    }

    /// An INT batch reads its vertices' alpha as self-illumination past the TRANS end alone.
    #[test]
    fn an_int_batch_does_not_glow_by_the_doorway_fade() {
        let mut colors = vec![[0.5, 0.5, 0.5, 0.6]; 3];
        drop_trans_glow(&mut colors, &[9, 3, 10], 10);
        let alpha: Vec<f32> = colors.iter().map(|c| c[3]).collect();
        assert_eq!(alpha, [0.0, 0.0, 0.6]);
    }

    /// `MOMT.blendMode` is the device blend: 3 adds, where 2 only blends.
    #[test]
    fn momt_blend_3_is_additive() {
        assert_eq!(wmo_blend(0), (ModelBlend::Opaque, false));
        assert_eq!(wmo_blend(1), (ModelBlend::AlphaTest, false));
        assert_eq!(wmo_blend(2), (ModelBlend::Blend, false));
        assert_eq!(wmo_blend(3), (ModelBlend::Blend, true));
        assert_eq!(wmo_blend(4), (ModelBlend::Mod, false));
        assert_eq!(wmo_blend(5), (ModelBlend::Mod2x, false));
    }

    /// The effect table by MOMT shader: Composite only under the unified drawer and with its
    /// layers, Env only with texture 2, the alpha-dropping effects only off an opaque blend.
    #[test]
    fn momt_shaders_pick_their_effect() {
        // Whether the material is off an opaque blend.
        let (shows, hidden) = (true, false);
        let e = |shader, unified, shows, t2, layers| wmo_effect(shader, unified, shows, t2, layers);
        assert_eq!(e(0, true, shows, true, true), None, "Diffuse");
        assert_eq!(e(1, false, hidden, false, false), None, "no alpha to drop");
        assert_eq!(e(2, false, shows, false, false), Some(WmoEffect::Opaque));
        assert_eq!(e(3, false, hidden, true, false), Some(WmoEffect::Env));
        assert_eq!(e(5, false, hidden, true, false), Some(WmoEffect::EnvMetal));
        assert_eq!(e(3, false, shows, false, false), Some(WmoEffect::Opaque));
        assert_eq!(e(6, true, hidden, true, true), Some(WmoEffect::Composite));
        assert_eq!(
            e(6, false, hidden, true, true),
            None,
            "classic slot 6: no stock effect, Diffuse"
        );
        assert_eq!(
            e(6, true, shows, false, true),
            Some(WmoEffect::Opaque),
            "no texture 2: loaded as 4"
        );
        assert_eq!(e(6, true, hidden, true, false), None, "no second MOTV/MOCV");
        assert_eq!(e(9, true, hidden, true, true), None);
    }

    /// MOMT `0x02` drops a batch's fog, under the unified drawer only a TRANS batch's.
    #[test]
    fn momt_unfogged_drops_the_fog() {
        use WmoBatchClass::{Ext, Int, Trans};
        for class in [Trans, Int, Ext] {
            assert_eq!(wmo_fog(0x02, false, class), FogPolicy::Off);
            assert_eq!(wmo_fog(0xfd, false, class), FogPolicy::Scene);
        }
        assert_eq!(wmo_fog(0x02, true, Trans), FogPolicy::Off);
        assert_eq!(wmo_fog(0x02, true, Int), FogPolicy::Scene);
        assert_eq!(wmo_fog(0x02, true, Ext), FogPolicy::Scene);
    }

    /// Wyrmrest Temple's root carries `0xf`: unified, no fix-up, no doorway fade.
    #[test]
    fn mohd_flags_pick_the_light_law() {
        let amb = [94, 112, 119];
        let wyrmrest = WmoLightLaw::from_flags(0xf, amb);
        assert_eq!(wyrmrest.unified, Some(amb));
        assert!(!wyrmrest.mocv_fixup && !wyrmrest.doorway_fade);
        let classic = WmoLightLaw::from_flags(0x0, amb);
        assert_eq!(classic.unified, None);
        assert!(classic.mocv_fixup && classic.doorway_fade);
        let unified_faded = WmoLightLaw::from_flags(0x2, amb);
        assert!(unified_faded.mocv_fixup && unified_faded.doorway_fade);
    }

    /// An antiportal draws nothing in the classic drawer without MOCV, whose loop its zeroed EXT
    /// count ends at once.
    #[test]
    fn an_antiportal_without_mocv_draws_only_unified() {
        assert!(!antiportal_draws(false, false));
        assert!(antiportal_draws(false, true));
        assert!(antiportal_draws(true, false));
    }

    /// The footprint sampler: `clamp(2·s + ambient)` (`0x7c82d8`), the ambient MOHD `0x2`'s alone.
    #[test]
    fn a_footprint_sample_doubles_and_adds_a_unified_roots_ambient() {
        let fp = FootprintTris {
            positions: Vec::new(),
            indices: Vec::new(),
            mocv: Vec::new(),
            mopy_flags: Vec::new(),
            sample_ambient: [94, 112, 119],
        };
        assert_eq!(fp.sample_light([13, 0, 100]), [120, 112, 255]);
        let classic = FootprintTris {
            sample_ambient: [0; 3],
            ..fp
        };
        assert_eq!(classic.sample_light([13, 0, 200]), [26, 0, 255]);
    }

    #[test]
    fn builds_wmo_water_mesh_skipping_holes() {
        // A 3×2-vertex grid (2×1 tiles): left tile wet (lake_a, nibble 4), right tile a hole (0xf).
        let lq = WmoLiquid {
            xverts: 3,
            yverts: 2,
            xtiles: 2,
            ytiles: 1,
            base: [100.0, 200.0, -3.0],
            material_id: 0,
            heights: vec![-3.0; 6],
            // Byte 0 per vertex, the authored opacity index.
            opacity: vec![0, 51, 102, 153, 204, 255],
            texcoords: vec![[i16::MAX; 2]; 6], // not water's
            tile_flags: vec![0x44, 0x0f],      // wet (type 4 + fishable), hole
        };
        let m = build_wmo_liquid_mesh(&lq, LEGACY, 0xf, 0).expect("a wet mesh");
        assert_eq!(m.kind, LiquidKind::Still);
        assert_eq!(m.positions.len(), 6); // full 3×2 grid emitted
        assert_eq!(m.indices.len(), 6); // one wet tile → 2 tris → 6 indices
        assert!((m.positions[1][0] - (100.0 + MLIQ_CELL_STEP)).abs() < 1e-3);
        assert_eq!(m.positions[0], [100.0, 200.0, -3.0]);
        // Opacity is the vertex's own authored byte, normalised.
        for (n, &v) in m.depths.iter().enumerate() {
            assert!(
                (v - f32::from(lq.opacity[n]) / 255.0).abs() < 1e-6,
                "vertex {n}: depth channel {v} should carry byte {}/255",
                lq.opacity[n]
            );
        }
        // The wet tile is the left one, corners 0, 1, 3 and 4.
        assert!(m.indices.iter().all(|&i| [0u32, 1, 3, 4].contains(&i)));
    }

    /// Surface B starts at A's last column (2·STEP east), so their shared vertex must get one UV.
    #[test]
    fn adjacent_surfaces_share_a_continuous_uv_field() {
        let base = [100.0, 200.0, -3.0];
        let a = WmoLiquid {
            xverts: 3,
            yverts: 2,
            xtiles: 2,
            ytiles: 1,
            base,
            material_id: 0,
            heights: vec![-3.0; 6],
            opacity: Vec::new(),
            texcoords: Vec::new(),
            tile_flags: vec![0x44, 0x44], // both tiles wet
        };
        let b = WmoLiquid {
            xverts: 3,
            yverts: 2,
            xtiles: 2,
            ytiles: 1,
            base: [base[0] + 2.0 * MLIQ_CELL_STEP, base[1], base[2]],
            material_id: 0,
            heights: vec![-3.0; 6],
            opacity: Vec::new(),
            texcoords: Vec::new(),
            tile_flags: vec![0x44, 0x44],
        };
        let ma = build_wmo_liquid_mesh(&a, LEGACY, 0xf, 0).unwrap();
        let mb = build_wmo_liquid_mesh(&b, LEGACY, 0xf, 0).unwrap();
        // A's vertex (2, 0) and B's (0, 0) are the same point.
        let (ua, ub) = (ma.uvs[2], mb.uvs[0]);
        assert!(
            (ua[0] - ub[0]).abs() < 1e-4 && (ua[1] - ub[1]).abs() < 1e-4,
            "seam: shared-vertex UVs differ A={ua:?} B={ub:?}"
        );
        // One repeat per cell, the reference's `u = (float)i`.
        assert!((ma.uvs[1][0] - ma.uvs[0][0] - 1.0).abs() < 1e-4);
    }

    /// Magma and slime take the stored pair over 256 (`0x7a7bc8`), signed, wherever the pool lies.
    /// The values are the first drawn cell of Ironforge's Great Forge (`ironforge_065`).
    #[test]
    fn magma_and_slime_take_the_stored_texture_coordinates() {
        let at = |base, texcoords: [[i16; 2]; 4]| WmoLiquid {
            xverts: 2,
            yverts: 2,
            xtiles: 1,
            ytiles: 1,
            base,
            material_id: 0,
            heights: vec![0.0; 4],
            opacity: Vec::new(),
            texcoords: texcoords.to_vec(),
            tile_flags: vec![0x40],
        };
        let stored = [[1, -1715], [1, -1639], [69, -1715], [69, -1639]];
        let (left, right) = (1.0 / 256.0, 69.0 / 256.0);
        let (near, far) = (-1715.0 / 256.0, -1639.0 / 256.0);
        let want = [[left, near], [left, far], [right, near], [right, far]];
        for nibble in [2, 3] {
            for base in [[0.0; 3], [100.0, 200.0, -3.0]] {
                let m = build_wmo_liquid_mesh(&at(base, stored), LEGACY, nibble, 0).unwrap();
                assert_eq!(m.uvs, want, "nibble {nibble} at {base:?}");
            }
        }
        // Water reads the first byte as its opacity and never the pair.
        let water = |tc| build_wmo_liquid_mesh(&at([100.0, 200.0, -3.0], tc), LEGACY, 0, 0);
        assert_eq!(water(stored).unwrap().uvs, water([[7; 2]; 4]).unwrap().uvs);
    }

    #[test]
    fn wmo_liquid_type_override_and_all_holes() {
        // groupLiquid override = 2 (magma) forces the kind regardless of the wet tile's nibble.
        let lq = WmoLiquid {
            xverts: 2,
            yverts: 2,
            xtiles: 1,
            ytiles: 1,
            base: [0.0, 0.0, 0.0],
            material_id: 0,
            heights: vec![0.0; 4],
            opacity: Vec::new(),
            texcoords: Vec::new(),
            tile_flags: vec![0x40], // nibble 0 (would be Still), but the override wins
        };
        let m = build_wmo_liquid_mesh(&lq, LEGACY, 2, 0).expect("magma mesh");
        assert_eq!(m.kind, LiquidKind::Magma);
        assert!(m.depths.iter().all(|&v| v == 0.0)); // fullbright ⇒ depth V unused

        let all_holes = WmoLiquid {
            tile_flags: vec![0x0f],
            ..lq
        };
        assert!(build_wmo_liquid_mesh(&all_holes, LEGACY, 0xf, 0).is_none());
    }

    #[test]
    fn reads_group_header_flags_and_portal_ref_span() {
        let mut hdr = vec![0u8; 68];
        hdr[8..12].copy_from_slice(&0x8u32.to_le_bytes()); // EXTERIOR
        hdr[0x24..0x26].copy_from_slice(&5u16.to_le_bytes());
        hdr[0x26..0x28].copy_from_slice(&3u16.to_le_bytes());
        hdr[0x30..0x34].copy_from_slice(&[2, 0, 0, 0]); // fog indices
        let mut group = Vec::new();
        group.extend(chunk(b"REVM", &17u32.to_le_bytes()));
        group.extend(chunk(b"PGOM", &hdr));

        let h = wmo_group_header(&group).expect("group header");
        assert_eq!(h.flags, 0x8);
        assert_eq!(h.portal_ref_start, 5);
        assert_eq!(h.portal_ref_count, 3);
        assert_eq!(h.fog_indices, [2, 0, 0, 0]);
        assert_eq!(
            h.group_liquid, 0,
            "0x34 is read raw: a zeroed header says liquid type 0, NOT the 0xf sentinel — the \
             reader must never conflate 'no liquid' with 'this whole group is water'"
        );
    }

    /// All 13 shipped overrides are `0`, water, so the no-liquid sentinel cannot be zero.
    #[test]
    fn reads_the_whole_group_liquid_override() {
        let group_with = |liquid: u32| {
            let mut hdr = vec![0u8; 68];
            hdr[0x34..0x38].copy_from_slice(&liquid.to_le_bytes());
            let mut group = Vec::new();
            group.extend(chunk(b"REVM", &17u32.to_le_bytes()));
            group.extend(chunk(b"PGOM", &hdr));
            group
        };

        // The shipped case: the whole group is water, with no MLIQ.
        let flooded = wmo_group_header(&group_with(0)).expect("group header");
        assert_eq!(flooded.group_liquid, 0);
        assert_ne!(flooded.group_liquid, NO_GROUP_LIQUID);

        // The other 5207 groups.
        assert_eq!(
            wmo_group_header(&group_with(NO_GROUP_LIQUID))
                .expect("group header")
                .group_liquid,
            NO_GROUP_LIQUID
        );

        // A header short of 0x34 reads as no liquid.
        let mut short = Vec::new();
        short.extend(chunk(b"REVM", &17u32.to_le_bytes()));
        short.extend(chunk(b"PGOM", &[0u8; 0x30]));
        assert_eq!(
            wmo_group_header(&short)
                .expect("a short header still parses")
                .group_liquid,
            NO_GROUP_LIQUID
        );
    }

    /// Under MOHD `0x4`: `groupLiquid` is a `LiquidType` id, 0 dry. The ids are the shipped
    /// ones: Stormwind's canals 5, Ironforge's forge 3, Naxxramas 4, Blackrock Depths 7.
    #[test]
    fn wotlk_reads_group_liquid_as_a_liquid_type_id_under_mohd_0x4() {
        let rule = WmoLiquidRule { mohd_ids: true };
        assert_eq!(rule.group_liquid(0, 0), NO_GROUP_LIQUID, "0 is no liquid");
        assert_eq!(rule.group_liquid(1, 0), 0);
        assert_eq!(rule.group_liquid(5, 0), 0, "slow water is water");
        assert_eq!(rule.group_liquid(5, MOGP_WATER_IS_OCEAN), 1);
        assert_eq!(rule.group_liquid(3, 0), 2, "magma");
        assert_eq!(rule.group_liquid(7, 0), 2, "slow magma");
        assert_eq!(rule.group_liquid(4, 0), 3, "slime");
        assert_eq!(rule.group_liquid(14, 0), 1, "WMO ocean");
        assert_eq!(rule.group_liquid(20, 0), 3, "WMO slime");
        assert_eq!(rule.group_liquid(21, 0), NO_GROUP_LIQUID, "class unread");
        assert_eq!(
            rule.group_liquid(NO_GROUP_LIQUID, 0),
            2,
            "0xf is id 15, magma"
        );
    }

    /// A group with an MLIQ grid is never flooded, whatever its id (Stormwind's canals, id 5).
    #[test]
    fn only_a_gridless_group_floods() {
        let ids = WmoLiquidRule { mohd_ids: true };
        assert_eq!(
            ids.flood(5, 0, true),
            NO_GROUP_LIQUID,
            "a canal is not a flood"
        );
        assert_eq!(ids.flood(1, 0, false), 0, "Gundrak's gridless water floods");
        assert_eq!(ids.flood(0, 0, false), NO_GROUP_LIQUID);
    }

    /// Without MOHD `0x4`: the type nibble, shifted to an id, with `0xf` still dry.
    #[test]
    fn wotlk_reads_a_legacy_group_liquid_as_the_nibble() {
        let rule = LEGACY;
        assert_eq!(rule.group_liquid(NO_GROUP_LIQUID, 0), NO_GROUP_LIQUID);
        assert_eq!(rule.group_liquid(0, 0), 0);
        assert_eq!(rule.group_liquid(0, MOGP_WATER_IS_OCEAN), 1);
        for nibble in 1..4 {
            assert_eq!(rule.group_liquid(nibble, 0), nibble);
        }
    }

    /// An MLIQ under MOHD `0x4` carries tile nibble 0 and its kind in `groupLiquid`; with
    /// none there, the first wet tile names it, by class.
    #[test]
    fn wotlk_mliq_kind_comes_from_the_liquid_type_id() {
        let lq = WmoLiquid {
            xverts: 2,
            yverts: 2,
            xtiles: 1,
            ytiles: 1,
            base: [0.0, 0.0, 0.0],
            material_id: 0,
            heights: vec![0.0; 4],
            opacity: Vec::new(),
            texcoords: Vec::new(),
            tile_flags: vec![0x00],
        };
        let ids = WmoLiquidRule { mohd_ids: true };
        let mesh =
            |rule, group_liquid, flags| build_wmo_liquid_mesh(&lq, rule, group_liquid, flags);
        assert_eq!(mesh(ids, 3, 0).expect("forge").kind, LiquidKind::Magma);
        assert_eq!(mesh(ids, 5, 0).expect("canal").kind, LiquidKind::Still);
        assert_eq!(mesh(ids, 0, 0).expect("tile").kind, LiquidKind::Still);
        let legacy = LEGACY;
        assert_eq!(
            mesh(legacy, NO_GROUP_LIQUID, MOGP_WATER_IS_OCEAN)
                .expect("ocean")
                .kind,
            LiquidKind::Ocean
        );
        // The old rapids nibble 8 is class 0.
        let eight = WmoLiquid {
            tile_flags: vec![0x08],
            ..lq
        };
        assert_eq!(
            build_wmo_liquid_mesh(&eight, legacy, NO_GROUP_LIQUID, 0)
                .expect("water")
                .kind,
            LiquidKind::Still
        );
    }
}
