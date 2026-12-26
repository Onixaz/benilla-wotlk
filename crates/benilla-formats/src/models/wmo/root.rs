//! WMO root-file parsing: the shared tables a group resolves against, doodads (MODS/MODN/MODD),
//! group infos (MOGI), portals (MOPV/MOPT/MOPR) and fogs (MFOG), plus the root id.

use std::io::Cursor;

use anyhow::Result;
use benilla_wmo::{parse_wmo, ParsedWmo};

use super::{find_wmo_chunk, WmoLightLaw};

/// A placed WMO doodad (an MODD entry): an M2 prop in WMO model space (WoW axes, Z up), composed
/// with the instance's world transform at spawn (`benilla_assets::coords::wmo_doodad_local`).
#[derive(Debug, Clone)]
pub struct WmoDoodad {
    /// The M2 path as authored (`.mdx`/`.mdl`), normalized to `.m2` by the loaders; empty when the
    /// MODN offset does not resolve.
    pub model: String,
    pub position: [f32; 3],
    /// Orientation quaternion, `(x, y, z, w)`.
    pub orientation: [f32; 4],
    /// Uniform scale.
    pub scale: f32,
    /// The baked colour at `+0x24`, BGRA on disk, stored RGBA: an interior doodad's base light, set
    /// at create as diffuse (HSV value ≥ 112) and ambient (≤ 96), with no footprint sample.
    pub color: [u8; 4],
}

/// A doodad set (an MODS entry), the range `[start, start + count)` of [`WmoRoot::doodads`]. Set 0
/// always shows; a placement's MODF `doodad_set` adds one more.
#[derive(Debug, Clone, Copy)]
pub struct WmoDoodadSet {
    pub start: u32,
    pub count: u32,
}

/// A group's MOGI entry: its interior class and loose bounding box, WMO model space. A doodad's
/// class is its owning group's (the MODR list holding it); a moving entity's is the reference's
/// down-ray indoor bit, never these boxes, which can float above the group's floor.
#[derive(Debug, Clone, Copy)]
pub struct WmoGroupInfo {
    /// `groupFlags & 0x48 == 0`: neither exterior (`0x8`) nor exterior-lit (`0x40`), the test and
    /// in [`crate::models::RenderSubmesh::interior`].
    pub interior: bool,
    /// `groupFlags & 0x40000`: draw [`WmoRoot::skybox`] instead of the `Light.dbc` dome. A corpus
    /// correlation (`benilla-extract skyboxscan`): only roots with a non-empty MOSB set it.
    pub show_skybox: bool,
    /// `groupFlags & 0x2000 == 0`: the world liquid query searches this group's MLIQ for any
    /// subject, as `0x7a09d0` passes `0x2000` as the skip mask to `0x7aeb90`.
    pub liquid_queried: bool,
    /// The MOGI flags as stored, which the map's object links read (`0x7ae7b0`).
    pub flags: u32,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
}

impl WmoGroupInfo {
    /// The group's sphere in model space, `[x, y, z, radius]`: the centre of the MOGI box,
    /// `(max + min)·0.5`, and the distance from it to the box's max corner, `√((dz² + dy²) + dx²)`
    /// in 12340's order (`0x7ae670`). Each placement keeps it with the centre carried through its
    /// matrix and the radius as it is (`0x7bdf5d`-`0x7bdf6e`, `0x4c2300`); the draw gathers the M2
    /// point lights around it (`0x79670b`-`0x796727`).
    pub fn light_sphere(&self) -> [f32; 4] {
        let c = std::array::from_fn::<f32, 3, _>(|i| (self.bbox_max[i] + self.bbox_min[i]) * 0.5);
        let d = std::array::from_fn::<f32, 3, _>(|i| self.bbox_max[i] - c[i]);
        [
            c[0],
            c[1],
            c[2],
            ((d[2] * d[2] + d[1] * d[1]) + d[0] * d[0]).sqrt(),
        ]
    }
}

/// A parsed WMO root, the tables [`super::wmo_group_submeshes`] resolves each group against.
pub struct WmoRoot {
    /// The raw parse, whose material and texture tables the group batch build reads.
    pub(super) parsed: ParsedWmo,
    doodads: Vec<WmoDoodad>,
    doodad_sets: Vec<WmoDoodadSet>,
    group_infos: Vec<WmoGroupInfo>,
    /// MOGN's NUL-separated group-name strings, the offsets MOGI's `nameOff` and MOGP's name
    /// index point into.
    group_names: Vec<u8>,
    portals: WmoPortals,
    fogs: Vec<WmoFog>,
    skybox: Option<String>,
    flags: u16,
    ambient: [u8; 3],
}

impl WmoRoot {
    /// Whether the group whose MOGP names it at `offset` is an antiportal, an occluder rather than
    /// a room: its name is exactly `antiportal` (`0x7d842c`-`0x7d8444`, case-sensitive).
    pub(super) fn is_antiportal(&self, offset: u32) -> bool {
        self.group_names
            .get(offset as usize..)
            .and_then(|names| names.split(|&b| b == 0).next())
            == Some(b"antiportal")
    }

    /// Number of group files (`<stem>_NNN.wmo`) this root references.
    pub fn group_count(&self) -> u32 {
        match &self.parsed {
            ParsedWmo::Root(r) => r.n_groups,
            _ => 0,
        }
    }

    /// The placed doodads (MODD) with names resolved; [`Self::doodad_sets`] index into it.
    pub fn doodads(&self) -> &[WmoDoodad] {
        &self.doodads
    }

    /// The doodad sets (MODS), ranges into [`Self::doodads`].
    pub fn doodad_sets(&self) -> &[WmoDoodadSet] {
        &self.doodad_sets
    }

    /// Per-group info (MOGI), in group order.
    pub fn group_infos(&self) -> &[WmoGroupInfo] {
        &self.group_infos
    }

    /// Per-material `TerrainType.dbc` id (MOMT `+0x20`), the footstep sound, indexed by MOPY face
    /// material. When the down-ray hits a building, the reference re-rays that group's render faces
    /// and reads `MOMT[MOPY[face].material_id] + 0x20`.
    pub fn material_ground_types(&self) -> Vec<u32> {
        match &self.parsed {
            ParsedWmo::Root(r) => r.materials.iter().map(|m| m.ground_type).collect(),
            _ => Vec::new(),
        }
    }

    /// Per-material MOMT `diffColor` (`+0x1C`), RGB 0..1, by [`LiquidMesh::material_id`]: an
    /// interior liquid's raw body colour, the reference's interior water being unlit.
    pub fn material_diff_colors(&self) -> Vec<[f32; 3]> {
        match &self.parsed {
            ParsedWmo::Root(r) => r
                .materials
                .iter()
                .map(|m| {
                    let [red, green, blue] = m.diff_color;
                    [
                        f32::from(red) / 255.0,
                        f32::from(green) / 255.0,
                        f32::from(blue) / 255.0,
                    ]
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Per-material whether MOMT `blendMode` (`+0x08`) is nonzero, by MOPY material id: the
    /// blended class the segment query's face test (`0x7c6c30`) checks, which the mouse pick's
    /// trace skips.
    pub fn material_blended(&self) -> Vec<bool> {
        match &self.parsed {
            ParsedWmo::Root(r) => r.materials.iter().map(|m| m.blend_mode != 0).collect(),
            _ => Vec::new(),
        }
    }

    /// The portal graph (MOPV/MOPT/MOPR); empty for most single-group props.
    pub fn portals(&self) -> &WmoPortals {
        &self.portals
    }

    /// The fog records (MFOG), indexed by [`super::WmoGroupHeader::fog_indices`].
    pub fn fogs(&self) -> &[WmoFog] {
        &self.fogs
    }

    /// MOHD `flags` at `0x3c`; 0 if MOHD is short.
    pub fn flags(&self) -> u16 {
        self.flags
    }

    /// MOHD `ambColor` at `0x1c` as RGB bytes (BGRA on disk), which the client copies to
    /// `mapObj+0x1a0` (`0x7d7ec6`); black if MOHD is short.
    pub fn ambient(&self) -> [u8; 3] {
        self.ambient
    }

    /// The root's lighting law, from its MOHD flags.
    pub fn light_law(&self) -> WmoLightLaw {
        WmoLightLaw::from_flags(self.flags, self.ambient)
    }

    /// The MOSB skybox model a [`WmoGroupInfo::show_skybox`] group draws; five 5875 roots have one.
    pub fn skybox(&self) -> Option<&str> {
        self.skybox.as_deref()
    }

    /// The MOGN group name at `offset`, its NUL-terminated string, as a group's MOGP header names
    /// it (`0x7d843d` compares it to `"antiportal"`).
    pub fn group_name(&self, offset: u32) -> Option<&str> {
        let rest = self.group_names.get(offset as usize..)?;
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        std::str::from_utf8(&rest[..end]).ok()
    }
}

/// Parse a WMO root file.
pub fn parse_wmo_root(bytes: &[u8]) -> Result<WmoRoot> {
    let parsed =
        parse_wmo(&mut Cursor::new(bytes)).map_err(|e| anyhow::anyhow!("parsing WMO root: {e}"))?;
    if !matches!(parsed, ParsedWmo::Root(_)) {
        anyhow::bail!("not a WMO root file");
    }
    let (doodads, doodad_sets) = parse_wmo_doodads(bytes);
    let group_infos = parse_wmo_group_infos(bytes);
    let group_names = find_wmo_chunk(bytes, b"NGOM")
        .map(<[u8]>::to_vec)
        .unwrap_or_default();
    let portals = parse_wmo_portals(bytes);
    let fogs = parse_wmo_fogs(bytes);
    let skybox = parse_skybox(bytes);
    let mohd = find_wmo_chunk(bytes, b"DHOM");
    let flags = mohd
        .and_then(|m| m.get(0x3c..0x3e))
        .map_or(0, |f| u16::from_le_bytes([f[0], f[1]]));
    let ambient = mohd
        .and_then(|m| m.get(0x1c..0x1f))
        .map_or([0; 3], |c| [c[2], c[1], c[0]]);
    Ok(WmoRoot {
        parsed,
        doodads,
        doodad_sets,
        group_infos,
        group_names,
        portals,
        fogs,
        skybox,
        flags,
        ambient,
    })
}

/// MOSB: one NUL-terminated `.mdx` path, or four zero bytes for none; returned as `.m2`.
fn parse_skybox(bytes: &[u8]) -> Option<String> {
    let mosb = find_wmo_chunk(bytes, b"BSOM")?;
    let end = mosb.iter().position(|&b| b == 0).unwrap_or(mosb.len());
    let raw = std::str::from_utf8(&mosb[..end]).ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(crate::models::model_path(raw))
}

/// MOGI, stride 32: `flags: u32, bbox: 6 × f32, nameOff: i32`; the flags mirror each group's MOGP
/// header flags.
fn parse_wmo_group_infos(bytes: &[u8]) -> Vec<WmoGroupInfo> {
    let Some(mogi) = find_wmo_chunk(bytes, b"IGOM") else {
        return Vec::new();
    };
    mogi.as_chunks::<32>()
        .0
        .iter()
        .map(|rec| {
            let f = |i: usize| f32::from_le_bytes([rec[i], rec[i + 1], rec[i + 2], rec[i + 3]]);
            let flags = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            WmoGroupInfo {
                interior: (flags & 0x48) == 0,
                show_skybox: (flags & 0x40000) != 0,
                liquid_queried: (flags & 0x2000) == 0,
                flags,
                bbox_min: [f(4), f(8), f(12)],
                bbox_max: [f(16), f(20), f(24)],
            }
        })
        .collect()
}

/// The portal graph in WMO model space, driving per-group visibility. A group's portals:
/// [`Self::refs`] from its header's `portal_ref_start`, `portal_ref_count` long.
#[derive(Debug, Clone, Default)]
pub struct WmoPortals {
    /// MOPV: the pooled portal polygon vertices.
    pub vertices: Vec<[f32; 3]>,
    /// MOPT: one entry per portal.
    pub infos: Vec<WmoPortalInfo>,
    /// MOPR: the graph's edges, each a portal from a group to a neighbour.
    pub refs: Vec<WmoPortalRef>,
}

/// One MOPT portal, 20 bytes: a run of [`WmoPortals::vertices`] and its plane `[nx, ny, nz, dist]`,
/// a point's signed distance being `normal·p + dist`.
#[derive(Debug, Clone, Copy)]
pub struct WmoPortalInfo {
    pub start_vertex: u16,
    pub count: u16,
    pub plane: [f32; 4],
}

/// The root load's repair of a degenerate portal (`0x7d7582`-`0x7d75d2`): a plane whose distance is
/// NaN becomes the level plane 800000 yd below (`0xa40570`), so every eye stands on its front side
/// and the portal opens one way, where a NaN would pass the side test both ways.
fn portal_plane(plane: [f32; 4]) -> [f32; 4] {
    if plane[3].is_nan() {
        [0.0, 0.0, 1.0, 800_000.0]
    } else {
        plane
    }
}

/// One MOPR reference, 8 bytes: `portal` indexes [`WmoPortals::infos`], `group` is the neighbour
/// behind it, and `side` (±1) is the half-space the camera must be in to enter.
#[derive(Debug, Clone, Copy)]
pub struct WmoPortalRef {
    pub portal: u16,
    pub group: u16,
    pub side: i16,
}

/// Parse MOPV/MOPT/MOPR at the strides the reference's root parser reads: MOPV `0xc` (`C3Vector`),
/// MOPT `0x14` (`u16 start, u16 count, C4Plane`), MOPR `0x8`
/// (`u16 portal, u16 group, i16 side, u16 filler`). An absent chunk is empty.
pub fn parse_wmo_portals(bytes: &[u8]) -> WmoPortals {
    let f = |b: &[u8], i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u16 = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let i16 = |b: &[u8], i: usize| i16::from_le_bytes([b[i], b[i + 1]]);

    let vertices = find_wmo_chunk(bytes, b"VPOM") // MOPV
        .map(|c| {
            c.as_chunks::<12>()
                .0
                .iter()
                .map(|r| [f(r, 0), f(r, 4), f(r, 8)])
                .collect()
        })
        .unwrap_or_default();
    let infos = find_wmo_chunk(bytes, b"TPOM") // MOPT
        .map(|c| {
            c.as_chunks::<20>()
                .0
                .iter()
                .map(|r| WmoPortalInfo {
                    start_vertex: u16(r, 0),
                    count: u16(r, 2),
                    plane: portal_plane([f(r, 4), f(r, 8), f(r, 12), f(r, 16)]),
                })
                .collect()
        })
        .unwrap_or_default();
    let refs = find_wmo_chunk(bytes, b"RPOM") // MOPR
        .map(|c| {
            c.as_chunks::<8>()
                .0
                .iter()
                .map(|r| WmoPortalRef {
                    portal: u16(r, 0),
                    group: u16(r, 2),
                    side: i16(r, 4),
                })
                .collect()
        })
        .unwrap_or_default();
    WmoPortals {
        vertices,
        infos,
        refs,
    }
}

/// One MFOG fog record, the v17 on-disk layout at the reference's stride `0x30` (map object
/// `+0x158`), read field for field. Position and radii are WMO model space.
#[derive(Debug, Clone, Copy)]
pub struct WmoFog {
    pub flags: u32,
    /// Fog sphere centre.
    pub pos: [f32; 3],
    /// Inner radius: full fog inside it.
    pub radius_inner: f32,
    /// Outer radius: no fog influence beyond it.
    pub radius_outer: f32,
    /// Land fog end, world units from the eye.
    pub fog_end: f32,
    /// Land fog start, as a fraction of `fog_end`.
    pub fog_start_scalar: f32,
    /// Land fog colour, the raw on-disk dword.
    pub color: u32,
    pub uw_fog_end: f32,
    /// Underwater fog start, as a fraction of `uw_fog_end`.
    pub uw_fog_start_scalar: f32,
    /// Underwater fog colour, the raw on-disk dword.
    pub uw_color: u32,
}

/// Parse the MFOG records; every 5875 root carries at least one, a null fog with a huge `fog_end`.
pub fn parse_wmo_fogs(bytes: &[u8]) -> Vec<WmoFog> {
    let Some(mfog) = find_wmo_chunk(bytes, b"GOFM") else {
        return Vec::new();
    };
    let f = |b: &[u8], i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    mfog.as_chunks::<48>()
        .0
        .iter()
        .map(|r| WmoFog {
            flags: u(r, 0),
            pos: [f(r, 4), f(r, 8), f(r, 12)],
            radius_inner: f(r, 0x10),
            radius_outer: f(r, 0x14),
            fog_end: f(r, 0x18),
            fog_start_scalar: f(r, 0x1c),
            color: u(r, 0x20),
            uw_fog_end: f(r, 0x24),
            uw_fog_start_scalar: f(r, 0x28),
            uw_color: u(r, 0x2c),
        })
        .collect()
}

/// `MOHD.wmoID` at `0x20`, the building's `WMOAreaTable.WMOID` key; 0 for a short header.
pub fn wmo_root_id(root_bytes: &[u8]) -> u32 {
    find_wmo_chunk(root_bytes, b"DHOM")
        .filter(|mohd| mohd.len() >= 0x24)
        .map(|mohd| u32::from_le_bytes([mohd[0x20], mohd[0x21], mohd[0x22], mohd[0x23]]))
        .unwrap_or(0)
}

/// `MOHD`'s bounding box at `0x24`, `(min, max)` in model space, which 12340 cuts the whole-WMO
/// minimap tiles from (`0x7afe70`); `None` for a short header.
pub fn wmo_root_bbox(root_bytes: &[u8]) -> Option<([f32; 3], [f32; 3])> {
    let mohd = find_wmo_chunk(root_bytes, b"DHOM").filter(|mohd| mohd.len() >= 0x3c)?;
    let f = |o: usize| f32::from_le_bytes([mohd[o], mohd[o + 1], mohd[o + 2], mohd[o + 3]]);
    Some(([f(0x24), f(0x28), f(0x2c)], [f(0x30), f(0x34), f(0x38)]))
}

/// The root's optional `MCVP` convex volume, read at 16 bytes a plane, `[nx, ny, nz, d]` in model
/// space (`0x7d76db`): a point is outside when any plane gives `n·p + d > 0` (`0x7aea10`). The
/// transport WMOs carry one (the Icecrown gunships, ships, zeppelins); empty for most roots.
pub fn wmo_root_convex_volume(root_bytes: &[u8]) -> Vec<[f32; 4]> {
    let Some(mcvp) = find_wmo_chunk(root_bytes, b"PVCM") else {
        return Vec::new();
    };
    mcvp.as_chunks::<16>()
        .0
        .iter()
        .map(|rec| {
            let f = |i: usize| f32::from_le_bytes([rec[i], rec[i + 1], rec[i + 2], rec[i + 3]]);
            [f(0), f(4), f(8), f(12)]
        })
        .collect()
}

/// Parse MODS (32 B: `name[20], start: u32, count: u32, pad`), MODN and MODD (40 B: `nameOff +
/// flags: u32, pos: 3×f32, quat: 4×f32, scale: f32, color: 4×u8`) from the raw bytes: an MODD name
/// is a byte offset into MODN, which `benilla-wmo`'s split `Vec<String>` loses.
fn parse_wmo_doodads(bytes: &[u8]) -> (Vec<WmoDoodad>, Vec<WmoDoodadSet>) {
    let modn = find_wmo_chunk(bytes, b"NDOM").unwrap_or(&[]);
    let resolve = |off: usize| -> String {
        if off >= modn.len() {
            return String::new();
        }
        let end = modn[off..]
            .iter()
            .position(|&b| b == 0)
            .map_or(modn.len(), |p| off + p);
        String::from_utf8_lossy(&modn[off..end]).into_owned()
    };

    let mut doodads = Vec::new();
    if let Some(modd) = find_wmo_chunk(bytes, b"DDOM") {
        for rec in modd.as_chunks::<40>().0 {
            let f = |i: usize| f32::from_le_bytes([rec[i], rec[i + 1], rec[i + 2], rec[i + 3]]);
            let name_and_flags = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
            doodads.push(WmoDoodad {
                model: resolve((name_and_flags & 0x00FF_FFFF) as usize),
                position: [f(4), f(8), f(12)],
                orientation: [f(16), f(20), f(24), f(28)],
                scale: f(32),
                // The colour at `+0x24` is BGRA; stored RGBA.
                color: [rec[38], rec[37], rec[36], rec[39]],
            });
        }
    }

    let mut doodad_sets = Vec::new();
    if let Some(mods) = find_wmo_chunk(bytes, b"SDOM") {
        for rec in mods.as_chunks::<32>().0 {
            let u = |i: usize| u32::from_le_bytes([rec[i], rec[i + 1], rec[i + 2], rec[i + 3]]);
            doodad_sets.push(WmoDoodadSet {
                start: u(20),
                count: u(24),
            });
        }
    }
    (doodads, doodad_sets)
}

#[cfg(test)]
mod tests {
    use super::super::test_bytes::{chunk, f3};
    use super::*;

    /// A group's light sphere is its MOGI box's centre and half-diagonal, not the box's half-extents
    /// or a size of 0 as a model's gather has (`0x7ae670`).
    #[test]
    fn a_groups_light_sphere_is_its_mogi_box_centre_and_half_diagonal() {
        let info = WmoGroupInfo {
            interior: true,
            show_skybox: false,
            liquid_queried: true,
            flags: 0,
            bbox_min: [-16.0, -12.0, 3.0],
            bbox_max: [8.0, 20.0, 23.0],
        };
        // Half-extents (12, 16, 10): radius √(144 + 256 + 100) = √500.
        let [x, y, z, r] = info.light_sphere();
        assert_eq!([x, y, z], [-4.0, 4.0, 13.0]);
        assert!((r - 500f32.sqrt()).abs() < 1e-5, "{r}");
    }

    /// A NaN distance takes the client's stand-in plane, normal and all; a sound plane is kept.
    #[test]
    fn a_nan_portal_plane_is_replaced() {
        let mut mopt = Vec::new();
        for plane in [[f32::NAN; 4], [1.0, 0.0, 0.0, -2.5]] {
            mopt.extend_from_slice(&0u16.to_le_bytes());
            mopt.extend_from_slice(&3u16.to_le_bytes());
            for v in plane {
                mopt.extend_from_slice(&v.to_le_bytes());
            }
        }
        let p = parse_wmo_portals(&chunk(b"TPOM", &mopt));
        assert_eq!(p.infos[0].plane, [0.0, 0.0, 1.0, 800_000.0]);
        assert_eq!(p.infos[1].plane, [1.0, 0.0, 0.0, -2.5]);
    }

    #[test]
    fn parses_portal_vertices_infos_and_refs() {
        let mut mopv = Vec::new();
        for v in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            mopv.extend(f3(v));
        }
        let mut mopt = Vec::new();
        mopt.extend_from_slice(&0u16.to_le_bytes());
        mopt.extend_from_slice(&3u16.to_le_bytes());
        mopt.extend(f3([0.0, 0.0, 1.0]));
        mopt.extend_from_slice(&(-2.5f32).to_le_bytes());
        let mut mopr = Vec::new();
        for (p, g, s) in [(0u16, 1u16, 1i16), (0, 7, -1)] {
            mopr.extend_from_slice(&p.to_le_bytes());
            mopr.extend_from_slice(&g.to_le_bytes());
            mopr.extend_from_slice(&s.to_le_bytes());
            mopr.extend_from_slice(&0u16.to_le_bytes()); // filler
        }
        let mut bytes = Vec::new();
        bytes.extend(chunk(b"VPOM", &mopv));
        bytes.extend(chunk(b"TPOM", &mopt));
        bytes.extend(chunk(b"RPOM", &mopr));

        let p = parse_wmo_portals(&bytes);
        assert_eq!(p.vertices.len(), 3);
        assert_eq!(p.vertices[2], [0.0, 0.0, 1.0]);
        assert_eq!(p.infos.len(), 1);
        assert_eq!(p.infos[0].start_vertex, 0);
        assert_eq!(p.infos[0].count, 3);
        assert_eq!(p.infos[0].plane, [0.0, 0.0, 1.0, -2.5]);
        assert_eq!(p.refs.len(), 2);
        assert_eq!(
            (p.refs[0].portal, p.refs[0].group, p.refs[0].side),
            (0, 1, 1)
        );
        assert_eq!(
            (p.refs[1].portal, p.refs[1].group, p.refs[1].side),
            (0, 7, -1)
        );
    }

    /// A group is an antiportal by its whole name, in lower case, at its MOGP's offset into MOGN.
    #[test]
    fn an_antiportal_is_known_by_its_exact_name() {
        let mut bytes = chunk(b"REVM", &17u32.to_le_bytes());
        bytes.extend(chunk(b"DHOM", &[0; 64]));
        bytes.extend(chunk(b"NGOM", b"\0antiportal\0antiportal01\0Antiportal\0"));
        let root = parse_wmo_root(&bytes).unwrap();
        assert!(root.is_antiportal(1));
        assert!(!root.is_antiportal(0), "unnamed");
        assert!(!root.is_antiportal(12), "a longer name");
        assert!(!root.is_antiportal(25), "case matters");
        assert!(!root.is_antiportal(900), "past the table");
    }

    #[test]
    fn parses_mcvp_planes() {
        let mut mcvp = Vec::new();
        for v in [1.0f32, 0.0, 0.0, -4.0, 0.0, -1.0, 0.0, 2.5] {
            mcvp.extend_from_slice(&v.to_le_bytes());
        }
        let bytes = chunk(b"PVCM", &mcvp);
        assert_eq!(
            wmo_root_convex_volume(&bytes),
            vec![[1.0, 0.0, 0.0, -4.0], [0.0, -1.0, 0.0, 2.5]]
        );
        assert!(wmo_root_convex_volume(&[]).is_empty());
    }

    /// The Skybreaker's hull: its deck and a lower deck are inside, a point far above is not.
    #[test]
    fn skybreaker_mcvp_holds_its_decks() {
        let data = crate::wow_data_or_skip!();
        let chain = crate::Chain::open(&data).expect("open chain");
        let bytes = chain
            .read("World\\wmo\\Northrend\\Buildings\\Human\\ND_AllianceGunship_Icecrown.wmo")
            .expect("read the Skybreaker root");
        let planes = wmo_root_convex_volume(&bytes);
        assert_eq!(planes.len(), 52);
        let inside = |p: [f32; 3]| {
            planes
                .iter()
                .all(|n| n[0] * p[0] + n[1] * p[1] + n[2] * p[2] + n[3] <= 0.0)
        };
        // A player's `.gps` transport offset on the main deck, and a lower-deck floor a hovering
        // probe settled on.
        assert!(inside([-11.05, -22.71, 22.51]));
        assert!(inside([-1.37, -0.64, 13.25]));
        assert!(!inside([0.0, 0.0, 200.0]));
        assert!(!inside([0.0, 120.0, 20.0]));
    }

    #[test]
    fn reads_group_names_from_the_mogn_string_table() {
        let mut bytes = Vec::new();
        bytes.extend(chunk(b"DHOM", &[0u8; 64]));
        bytes.extend(chunk(b"NGOM", b"room\0antiportal\0"));
        let root = parse_wmo_root(&bytes).expect("a root");
        assert_eq!(root.group_name(0), Some("room"));
        assert_eq!(root.group_name(5), Some("antiportal"));
        assert_eq!(root.group_name(100), None);
    }

    #[test]
    fn absent_portal_chunks_yield_empty_graph() {
        let p = parse_wmo_portals(&[]);
        assert!(p.vertices.is_empty() && p.infos.is_empty() && p.refs.is_empty());
    }

    #[test]
    fn parses_mfog_records() {
        // A null fog (huge end) and a room fog.
        let mut mfog = Vec::new();
        for (pos, r_in, r_out, end, start_scalar, color) in [
            (
                [0.0f32, 0.0, 0.0],
                0.0f32,
                0.0f32,
                444.4445f32,
                0.25f32,
                0xff000000u32,
            ),
            ([10.0, -4.0, 2.5], 5.0, 20.0, 80.0, 0.1, 0xff102030),
        ] {
            mfog.extend_from_slice(&0u32.to_le_bytes()); // flags
            mfog.extend(f3(pos));
            for v in [r_in, r_out, end, start_scalar] {
                mfog.extend_from_slice(&v.to_le_bytes());
            }
            mfog.extend_from_slice(&color.to_le_bytes());
            // Underwater triple: end, start scalar, colour.
            for v in [222.2f32, 0.5] {
                mfog.extend_from_slice(&v.to_le_bytes());
            }
            mfog.extend_from_slice(&0xff445566u32.to_le_bytes());
        }
        let bytes = chunk(b"GOFM", &mfog);

        let fogs = parse_wmo_fogs(&bytes);
        assert_eq!(fogs.len(), 2);
        assert_eq!(fogs[0].fog_end, 444.4445);
        assert_eq!(fogs[0].color, 0xff000000);
        assert_eq!(fogs[1].pos, [10.0, -4.0, 2.5]);
        assert_eq!(fogs[1].radius_inner, 5.0);
        assert_eq!(fogs[1].radius_outer, 20.0);
        assert_eq!(fogs[1].fog_start_scalar, 0.1);
        assert_eq!(fogs[1].uw_fog_end, 222.2);
        assert_eq!(fogs[1].uw_color, 0xff445566);
        assert!(parse_wmo_fogs(&[]).is_empty());
    }
}
