//! WMO asset loader: a root file plus its group files (`<stem>_NNN.wmo`), one [`ModelSubmesh`] per
//! group render batch. Groups are read with [`LoadContext::read_asset_bytes`], not `load()`, which
//! would recurse into this loader. The app builds the meshes, paced, as a city's thousands of
//! batches would land in one frame.

use crate::column_grid::ColumnGrid;
use std::sync::Arc;

use benilla_formats::{
    parse_wmo_root, wmo_group_doodad_refs, wmo_group_has_liquid_grid, wmo_group_header, Chain,
    CollisionMesh, FootprintTris, LiquidMesh, RenderSubmesh, WmoDoodad, WmoDoodadSet, WmoFog,
    WmoGroupFile, WmoGroupInfo, WmoLiquidRule, WmoPortalInfo, WmoPortalRef, WmoRoot,
};
use bevy::asset::io::Reader;
use bevy::asset::{Asset, AssetLoader, LoadContext};
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::tasks::AsyncComputeTaskPool;

use crate::model::ModelSubmesh;

/// One WMO group's portal-cull data: MOGP flags (the flood defers on EXTERIOR `0x8`), the MOGI box
/// and its slice of [`WmoModel::portal_refs`]; an unreadable group never floods.
#[derive(Clone, Copy)]
pub struct WmoGroupNav {
    pub flags: u32,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub ref_start: u16,
    pub ref_count: u16,
    /// The `WMOAreaTable.WMOGroupID` key, MOGP `uniqueID`; 0 when none.
    pub area_table_id: u32,
    /// MOGP fog indices (disk `+0x30`) into [`WmoModel::fogs`], for the fog selector.
    pub fog_indices: [u8; 4],
    /// The kind the whole group is submerged in, a type nibble from the target's
    /// [`benilla_formats::WmoLiquidRule::flood`] (`0xf` = none): when set, it reads submerged at
    /// every Z.
    pub group_liquid: u32,
}

/// A loaded WMO building; `Default` is an empty test scaffold, never a loader product.
#[derive(Asset, TypePath, Clone, Default)]
pub struct WmoModel {
    /// The `WMOAreaTable.WMOID` key (root `MOHD.wmoID`).
    pub wmo_id: u32,
    /// The WMO file path's zero-seed string hash (`0x7b0ccd` -> `0x76f340`): the map object's
    /// hash the zone step keys on (`0x7a1958`-`0x7a195e`, `0xadf328`).
    pub hash: u32,
    /// The root `MOHD` bounding box `(min, max)` in model space: the whole-WMO minimap's grid.
    pub root_bbox: Option<([f32; 3], [f32; 3])>,
    /// The root's `MCVP` convex volume in model space, `[nx, ny, nz, d]` with outside at
    /// `n·p + d > 0`: a transport's hull, inside which a passenger who leaves the deck stays aboard
    /// ([`benilla_formats::wmo_root_convex_volume`]). Empty for most roots.
    pub convex_volume: Vec<[f32; 4]>,
    pub submeshes: Vec<ModelSubmesh>,
    /// The group of each entry in [`Self::submeshes`], so the portal cull can hide a whole group.
    pub submesh_group: Vec<u16>,
    /// The portal graph (MOPV, MOPT, MOPR) in model space; with none, every group stays visible.
    pub portal_vertices: Vec<[f32; 3]>,
    pub portal_infos: Vec<WmoPortalInfo>,
    pub portal_refs: Vec<WmoPortalRef>,
    /// Per-group cull data, indexed by absolute group index.
    pub group_nav: Vec<WmoGroupNav>,
    /// Per-group antiportal occluder segments (MOGP group named `antiportal`, `0x007d81c0`), model
    /// space WoW axes: each triangle's edge between the two vertices above its mean height.
    pub group_occluder_segments: Vec<Vec<([f32; 3], [f32; 3])>>,
    /// Per-group loaded bit (`group+0x198 & 1`, stored at `0x7d8411` at create): true for a group
    /// whose file parsed, false for a skipped one.
    pub group_loaded: Vec<bool>,
    /// The root's MFOG records; record 0 is the building default.
    pub fogs: Vec<WmoFog>,
    /// The root's MOSB skybox model, drawn while the camera is in a group flagged `0x40000`.
    pub skybox: Option<String>,
    /// Per-group walking-collision faces (non-DETAIL, no orientation filter): the reference's
    /// walking BSP set (mask `0x84`); the current-group down-ray casts on it and
    /// [`Self::group_detail_tris`].
    pub group_collision_tris: Vec<Vec<[[f32; 3]; 3]>>,
    /// Per-group DETAIL faces (`0x04`), whatever their other bits: with
    /// [`Self::group_collision_tris`], every face of the group, the set the current-group down-ray
    /// casts on (the viewer's room search tests every face, `0x7d59b0`).
    pub group_detail_tris: Vec<Vec<[[f32; 3]; 3]>>,
    /// Per-group [`ColumnGrid`] over [`Self::group_detail_tris`]; `None` when too few to index.
    pub group_detail_grids: Vec<Option<ColumnGrid>>,
    /// Per-group AABB of [`Self::group_collision_tris`], from the faces rather than MOGI: an
    /// authored MOGI box can sit above its own floor (Northshire Abbey group 3, by 1.5 yd).
    pub group_collision_bounds: Vec<Option<([f32; 3], [f32; 3])>>,
    /// Per-group [`ColumnGrid`] over [`Self::group_collision_tris`]; `None` when too few to index.
    pub group_collision_grids: Vec<Option<ColumnGrid>>,
    /// The union of [`Self::group_collision_bounds`]: the whole-building broad phase.
    pub collision_bounds: Option<([f32; 3], [f32; 3])>,
    /// Walking collision across all groups in WMO-local coords, DETAIL faces excluded.
    pub collision: Option<CollisionMesh>,
    /// Camera and line-of-sight collision: DETAIL kept, NOCAMCOLLIDE dropped.
    pub collision_camera: Option<CollisionMesh>,
    /// The faces an object's room link casts on ([`WmoLinkFaces`]), wider than the walking set.
    pub link_faces: WmoLinkFaces,
    /// The mouse pick's occluder faces: every face but MOPY `0x88` and blended materials, DETAIL
    /// kept, the set the world trace's ignore mask `0x188` leaves.
    pub collision_pick: Option<CollisionMesh>,
    /// The blended faces past the same mask: the pick passes them, ground decals drape them. With
    /// [`Self::collision_pick`] they are the decal receivers' WMO faces, every face but MOPY `0x88`.
    pub collision_decal_blended: Option<CollisionMesh>,
    /// The root's MODD doodads in WMO model space, spawned by doodad set.
    pub doodads: Vec<WmoDoodad>,
    /// The MODS ranges into [`Self::doodads`]: set 0 always, plus the one a placement picks.
    pub doodad_sets: Vec<WmoDoodadSet>,
    /// Per-group MOGI interior flag and box, in WMO model space.
    pub group_bounds: Vec<WmoGroupInfo>,
    /// Per-MODD lighting base, parallel to [`Self::doodads`]. A MODD doodad never takes the
    /// footprint down-ray: its create never sets the doodad's matrix.
    pub doodad_base: Vec<DoodadBase>,
    /// Per-MODD first referencing group; the interior/exterior class reads
    /// [`Self::doodad_groups`].
    pub doodad_owner: Vec<Option<u16>>,
    /// Per-MODD every group whose MODR names it: the portal-cull key, as the reference admits a
    /// group's props each frame its portal walk visits it.
    pub doodad_groups: Vec<Arc<[u16]>>,
    /// Per-MODD, per [`Self::doodad_groups`] entry, its modular index in that group's MODR list
    /// (`0x7bf740` walks a group's MODR list in order), the exterior-group cull's tie key.
    pub doodad_modr: Vec<Arc<[u16]>>,
    /// Per-group footprint faces (render faces, MOCV, MOPY flags); `None` for exterior groups and
    /// groups without MOCV. A GameObject M2 down-rays them for its MOCV lighting.
    pub group_footprints: Vec<Option<FootprintTris>>,
    /// Root MOMT `diffColor` per material, RGB 0..1: an interior MLIQ pool's colour, by material.
    pub material_diff_color: Vec<[f32; 3]>,
    /// Per-group AABB of the faces [`Self::group_footprints`] uses: the footprint broad phase.
    pub group_footprint_bounds: Vec<Option<([f32; 3], [f32; 3])>>,
    /// Per-group [`ColumnGrid`] over [`Self::group_footprints`]; `None` when not indexed.
    pub group_footprint_grids: Vec<Option<ColumnGrid>>,
    /// Per-group MLIQ liquid surface in WMO model space; `None` for a group without one.
    pub group_liquids: Vec<Option<LiquidMesh>>,
    /// Per-group MODR refs into [`Self::doodads`], in file order: the doodads the map links into
    /// each placed group (`0x7bf740`).
    pub group_doodad_refs: Vec<Vec<u16>>,
    /// The root and its groups as the map's facet query reads them (`0x7a55e0`); `None` only in a
    /// test scaffold.
    pub movement: Option<Arc<benilla_movement::wmo::Model>>,
}

/// One MODD doodad's lighting base. The reference fills an interior doodad's words at create from
/// the MODD colour, diffuse floor `0x70`, ambient cap `0x60`.
#[derive(Clone, PartialEq, Debug)]
pub enum DoodadBase {
    /// The sky-lit lane of an exterior-group doodad.
    Exterior,
    /// An interior-group doodad: the MODD-colour base.
    Interior(InteriorPropBase),
}

/// An interior MODD doodad's base light, independent of the time of day.
#[derive(Clone, PartialEq, Debug)]
pub struct InteriorPropBase {
    /// The ambient word, [`cap96`] of the MODD colour, RGB 0..1.
    pub ambient: [f32; 3],
    /// The diffuse word, [`floor112`] of the MODD colour, lit along the fixed axis
    /// (−0.30822, −0.30822, −0.9), never the sun.
    pub diffuse: [f32; 3],
}

/// Per-group AABBs of the vertices the footprint faces index, not of every position; shared with
/// the test fixtures.
pub fn footprint_tri_bounds(
    footprints: &[Option<FootprintTris>],
) -> Vec<Option<([f32; 3], [f32; 3])>> {
    footprints
        .iter()
        .map(|fp| {
            let fp = fp.as_ref()?;
            let mut bounds: Option<([f32; 3], [f32; 3])> = None;
            for &i in &fp.indices {
                let Some(v) = fp.positions.get(i as usize) else {
                    continue;
                };
                let (min, max) = bounds.get_or_insert((*v, *v));
                for a in 0..3 {
                    min[a] = min[a].min(v[a]);
                    max[a] = max[a].max(v[a]);
                }
            }
            bounds
        })
        .collect()
}

/// Per-group column indexes over the footprint faces, shared with the test fixtures.
pub fn footprint_tri_grids(footprints: &[Option<FootprintTris>]) -> Vec<Option<ColumnGrid>> {
    footprints
        .iter()
        .map(|fp| {
            let fp = fp.as_ref()?;
            let tris: Vec<&[u16; 3]> = fp.indices.as_chunks::<3>().0.iter().collect();
            ColumnGrid::build(tris.len(), |i| {
                let mut lo = [f32::MAX; 2];
                let mut hi = [f32::MIN; 2];
                for &vi in tris[i] {
                    if let Some(v) = fp.positions.get(vi as usize) {
                        for a in 0..2 {
                            lo[a] = lo[a].min(v[a]);
                            hi[a] = hi[a].max(v[a]);
                        }
                    }
                }
                (lo, hi)
            })
        })
        .collect()
}

/// The faces the object-link segment query (`0x7c6600`) hits, per group: every face past MOPY
/// `0x82` that is `RENDER`, `COLLISION` or `DETAIL`. Unlike the walking set, a render-only detail face
/// (the coals a Utgarde forge fire sits on) takes a link. The query keeps its nearest interior hit
/// (`RENDER` or `COLLISION`) and falls back to its nearest ground hit only without one (`0x7c2700`),
/// so the two classes are kept apart.
#[derive(Clone, Default)]
pub struct WmoLinkFaces {
    /// `RENDER` or `COLLISION` faces, per group, WMO-local.
    pub interior: Vec<Vec<[[f32; 3]; 3]>>,
    /// `DETAIL` faces with neither, per group.
    pub ground: Vec<Vec<[[f32; 3]; 3]>>,
    /// Per-group face bounds of [`Self::interior`] and [`Self::ground`].
    pub interior_bounds: Vec<Option<([f32; 3], [f32; 3])>>,
    pub ground_bounds: Vec<Option<([f32; 3], [f32; 3])>>,
    /// Per-group column indexes of the two sets.
    pub interior_grids: Vec<Option<ColumnGrid>>,
    pub ground_grids: Vec<Option<ColumnGrid>>,
    /// The union of every link face's bounds: the whole-building broad phase.
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

impl WmoLinkFaces {
    /// One group file's two link classes, interior then ground-only, WMO-local.
    #[allow(clippy::type_complexity)]
    pub fn group_faces(group_bytes: &[u8]) -> (Vec<[[f32; 3]; 3]>, Vec<[[f32; 3]; 3]>) {
        WmoGroupFile::parse(group_bytes).map_or_else(Default::default, |f| Self::file_faces(&f))
    }

    /// [`Self::group_faces`] of a group file parsed once.
    #[allow(clippy::type_complexity)]
    pub fn file_faces(file: &WmoGroupFile<'_>) -> (Vec<[[f32; 3]; 3]>, Vec<[[f32; 3]; 3]>) {
        let (mut ipos, mut iidx, mut gpos, mut gidx) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        file.accumulate_link_faces((&mut ipos, &mut iidx), (&mut gpos, &mut gidx));
        (
            indexed_tris(&ipos, &iidx).collect(),
            indexed_tris(&gpos, &gidx).collect(),
        )
    }

    /// Index the two per-group sets.
    pub fn new(interior: Vec<Vec<[[f32; 3]; 3]>>, ground: Vec<Vec<[[f32; 3]; 3]>>) -> Self {
        let (interior_bounds, interior_union) = collision_tri_bounds(&interior);
        let (ground_bounds, ground_union) = collision_tri_bounds(&ground);
        let bounds = union_bounds(interior_union, ground_union);
        Self {
            interior_grids: collision_tri_grids(&interior),
            ground_grids: collision_tri_grids(&ground),
            interior,
            ground,
            interior_bounds,
            ground_bounds,
            bounds,
        }
    }
}

/// Per-group column indexes over a per-group triangle set.
pub fn collision_tri_grids(tris: &[Vec<[[f32; 3]; 3]>]) -> Vec<Option<ColumnGrid>> {
    tris.iter()
        .map(|group| {
            ColumnGrid::build(group.len(), |i| {
                let t = &group[i];
                (
                    [
                        t[0][0].min(t[1][0]).min(t[2][0]),
                        t[0][1].min(t[1][1]).min(t[2][1]),
                    ],
                    [
                        t[0][0].max(t[1][0]).max(t[2][0]),
                        t[0][1].max(t[1][1]).max(t[2][1]),
                    ],
                )
            })
        })
        .collect()
}

/// The box holding both boxes; either alone when the other is absent.
#[allow(clippy::type_complexity)]
pub fn union_bounds(
    a: Option<([f32; 3], [f32; 3])>,
    b: Option<([f32; 3], [f32; 3])>,
) -> Option<([f32; 3], [f32; 3])> {
    match (a, b) {
        (Some((amin, amax)), Some((bmin, bmax))) => Some((
            std::array::from_fn(|i| amin[i].min(bmin[i])),
            std::array::from_fn(|i| amax[i].max(bmax[i])),
        )),
        (a, b) => a.or(b),
    }
}

/// The triangles an indexed list names; a short or out-of-range triple is skipped.
fn indexed_tris<'a>(
    pos: &'a [[f32; 3]],
    idx: &'a [u32],
) -> impl Iterator<Item = [[f32; 3]; 3]> + 'a {
    idx.as_chunks::<3>().0.iter().filter_map(|t| {
        Some([
            *pos.get(t[0] as usize)?,
            *pos.get(t[1] as usize)?,
            *pos.get(t[2] as usize)?,
        ])
    })
}

/// Per-group AABBs of a per-group triangle set, and their union; shared with the down-ray tests.
#[allow(clippy::type_complexity)]
pub fn collision_tri_bounds(
    tris: &[Vec<[[f32; 3]; 3]>],
) -> (
    Vec<Option<([f32; 3], [f32; 3])>>,
    Option<([f32; 3], [f32; 3])>,
) {
    let per_group: Vec<Option<([f32; 3], [f32; 3])>> = tris
        .iter()
        .map(|group| {
            let mut bounds: Option<([f32; 3], [f32; 3])> = None;
            for tri in group {
                for v in tri {
                    let (min, max) = bounds.get_or_insert((*v, *v));
                    for a in 0..3 {
                        min[a] = min[a].min(v[a]);
                        max[a] = max[a].max(v[a]);
                    }
                }
            }
            bounds
        })
        .collect();
    let union = per_group.iter().copied().fold(None, union_bounds);
    (per_group, union)
}

/// The ambient cap, in its fixed point: a colour whose max channel exceeds 96 scales per channel to
/// `(c·scale + 255) >> 8`, `scale = round(96·255/max − 0.5)`; otherwise it is raw.
pub fn cap96(c: [u8; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    if max <= 96 {
        return c.map(|v| f32::from(v) / 255.0);
    }
    let scale = ((96.0 * 255.0 / f32::from(max)) - 0.5).round_ties_even() as u32;
    c.map(|v| ((u32::from(v) * scale + 255) >> 8) as f32 / 255.0)
}

/// The diffuse floor: a colour whose max channel is below `thresh` is raised by the reference's HSV
/// round trip at value `thresh`, a scale by `thresh/max` truncated per channel.
fn floor_raise(c: [u8; 3], thresh: u8) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    if max >= thresh || max == 0 {
        return c.map(|v| f32::from(v) / 255.0);
    }
    // Integer math: a float `v · (thresh/max)` can land under `thresh`, truncating to `thresh − 1`.
    c.map(|v| ((u32::from(v) * u32::from(thresh)) / u32::from(max)) as f32 / 255.0)
}

/// [`floor_raise`] at the MODD create site's diffuse threshold `0x70` (112).
pub fn floor112(c: [u8; 3]) -> [f32; 3] {
    floor_raise(c, 112)
}

/// [`floor_raise`] at the GameObject footprint attach site's diffuse threshold `0xA8` (168), the
/// entity twin of the ADT-MDDF attach.
pub fn floor168(c: [u8; 3]) -> [f32; 3] {
    floor_raise(c, 168)
}

/// MODD index to its first referencing group. The reference
/// creates a group's props once, when the group enters the streaming window (MODR at `+0xe8`, count
/// `+0x144`), and never one no group names.
fn modr_owners(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Option<u16>> {
    let mut owner: Vec<Option<u16>> = vec![None; doodad_count];
    for (gi, refs) in group_doodad_refs.iter().enumerate() {
        for &di in refs {
            if let Some(slot) = owner.get_mut(di as usize) {
                slot.get_or_insert(gi as u16);
            }
        }
    }
    owner
}

/// MODD index to every group whose MODR names it: the reference admits a group's props in each
/// frame its portal walk visits it, so a prop shows while any is visible.
fn modr_refs(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Arc<[u16]>> {
    let mut refs: Vec<Vec<u16>> = vec![Vec::new(); doodad_count];
    for (gi, group) in group_doodad_refs.iter().enumerate() {
        for &di in group {
            if let Some(slot) = refs.get_mut(di as usize) {
                // MODR may name the same doodad twice in one group; the cull only needs the set.
                if slot.last() != Some(&(gi as u16)) {
                    slot.push(gi as u16);
                }
            }
        }
    }
    refs.into_iter().map(Arc::from).collect()
}

/// Per-MODD, per referencing group, its first index in that group's MODR list: the reference's
/// doodad link order (`0x7bf740` walks each group's MODR list in file order).
fn modr_indices(
    doodad_count: usize,
    groups: &[Arc<[u16]>],
    group_doodad_refs: &[Vec<u16>],
) -> Vec<Arc<[u16]>> {
    (0..doodad_count)
        .map(|di| {
            groups
                .get(di)
                .map(|gs| {
                    gs.iter()
                        .map(|&g| {
                            group_doodad_refs
                                .get(g as usize)
                                .and_then(|refs| refs.iter().position(|&r| usize::from(r) == di))
                                .and_then(|p| u16::try_from(p).ok())
                                .unwrap_or(u16::MAX)
                        })
                        .collect::<Vec<_>>()
                        .into()
                })
                .unwrap_or_else(|| Arc::from(Vec::new()))
        })
        .collect()
}

/// Every MODD doodad's lighting base, from MODR ownership, never a spatial test; an unnamed MODD is
/// Exterior. Exterior wins: the reference keeps one def per (MODD, placement), and its classify
/// never re-marks an exterior def interior while an exterior group clears the interior bit, so any
/// exterior referrer makes the prop sky-lit.
fn resolve_doodad_bases(
    doodads: &[WmoDoodad],
    groups: &[WmoGroupInfo],
    owner: &[Option<u16>],
    refs: &[Arc<[u16]>],
) -> Vec<DoodadBase> {
    let interior_group = |gi: &u16| -> bool {
        groups
            .get(*gi as usize)
            .is_some_and(|g: &WmoGroupInfo| g.interior)
    };
    doodads
        .iter()
        .enumerate()
        .map(|(di, d)| {
            if owner.get(di).copied().flatten().is_none() {
                return DoodadBase::Exterior;
            }
            // Exterior is absorbing across the whole referrer set.
            let all_interior = refs
                .get(di)
                .is_some_and(|gs| !gs.is_empty() && gs.iter().all(interior_group));
            if !all_interior {
                return DoodadBase::Exterior;
            }
            let rgb = [d.color[0], d.color[1], d.color[2]];
            DoodadBase::Interior(InteriorPropBase {
                ambient: cap96(rgb),
                diffuse: floor112(rgb),
            })
        })
        .collect()
}

/// Loads a WMO root and its group files into a [`WmoModel`].
#[derive(Default, TypePath)]
pub struct WmoModelLoader {
    /// Shared MPQ chain for parallel multi-group reads across [`AsyncComputeTaskPool`]; `None`
    /// falls back to sequential [`LoadContext::read_asset_bytes`].
    chain: Option<Arc<Chain>>,
}

impl WmoModelLoader {
    /// Loader backed by `chain` so multi-group WMOs read and parse their groups in parallel.
    pub fn with_chain(chain: Option<Arc<Chain>>) -> Self {
        Self { chain }
    }
}

/// One WMO group's parsed geometry, collision, portal-nav, and metadata, built independently per
/// group so multi-group WMOs can fan out across [`AsyncComputeTaskPool`] and merge in group order.
struct ParsedWmoGroup {
    nav: Option<(u32, u16, u16, u32, [u8; 4], u32)>,
    gpos: Vec<[f32; 3]>,
    gidx: Vec<u32>,
    collision_tris: Vec<[[f32; 3]; 3]>,
    cam_pos: Vec<[f32; 3]>,
    cam_idx: Vec<u32>,
    pick_pos: Vec<[f32; 3]>,
    pick_idx: Vec<u32>,
    blend_pos: Vec<[f32; 3]>,
    blend_idx: Vec<u32>,
    link_interior: Vec<[[f32; 3]; 3]>,
    link_ground: Vec<[[f32; 3]; 3]>,
    detail_tris: Vec<[[f32; 3]; 3]>,
    subs: Vec<RenderSubmesh>,
    doodad_refs: Vec<u16>,
    footprints: Option<FootprintTris>,
    liquid: Option<LiquidMesh>,
    movement: Option<Arc<benilla_movement::wmo::Group>>,
    occluder_segments: Vec<([f32; 3], [f32; 3])>,
}

fn parse_wmo_group(
    gbytes: &[u8],
    gi: usize,
    root: &WmoRoot,
    material_blended: &[bool],
    liquid_rule: WmoLiquidRule,
) -> Result<ParsedWmoGroup, std::io::Error> {
    let to_io = |e: anyhow::Error| std::io::Error::other(format!("{e:#}"));
    // One parse, which every reader below shares and the movement group takes last, as 12340's
    // group load reads the file once and keeps pointers into it (`0x7d82e0`). A file that does not
    // parse as a group gives every reader nothing.
    let file = WmoGroupFile::parse(gbytes);
    let nav = wmo_group_header(gbytes).map(|h| {
        (
            h.flags,
            h.portal_ref_start,
            h.portal_ref_count,
            h.area_table_id,
            h.fog_indices,
            liquid_rule.flood(h.group_liquid, h.flags, wmo_group_has_liquid_grid(gbytes)),
        )
    });
    let mut gpos: Vec<[f32; 3]> = Vec::new();
    let mut gidx: Vec<u32> = Vec::new();
    if let Some(f) = &file {
        f.accumulate_collision(&mut gpos, &mut gidx);
    }
    let mut collision_tris = Vec::with_capacity(gidx.len() / 3);
    for t in gidx.as_chunks::<3>().0 {
        if let (Some(&a), Some(&b), Some(&c)) = (
            gpos.get(t[0] as usize),
            gpos.get(t[1] as usize),
            gpos.get(t[2] as usize),
        ) {
            collision_tris.push([a, b, c]);
        }
    }
    let mut cam_pos = Vec::new();
    let mut cam_idx = Vec::new();
    if let Some(f) = &file {
        f.accumulate_camera_collision(&mut cam_pos, &mut cam_idx);
    }
    let mut pick_pos = Vec::new();
    let mut pick_idx = Vec::new();
    let mut blend_pos = Vec::new();
    let mut blend_idx = Vec::new();
    if let Some(f) = &file {
        f.accumulate_pick_collision(
            material_blended,
            (&mut pick_pos, &mut pick_idx),
            (&mut blend_pos, &mut blend_idx),
        );
    }
    let (link_interior, link_ground) = file
        .as_ref()
        .map_or_else(Default::default, WmoLinkFaces::file_faces);
    let (mut dpos, mut didx): (Vec<[f32; 3]>, Vec<u32>) = (Vec::new(), Vec::new());
    if let Some(f) = &file {
        f.accumulate_detail_faces(&mut dpos, &mut didx);
    }
    let mut detail_tris = Vec::with_capacity(didx.len() / 3);
    for t in didx.as_chunks::<3>().0 {
        if let (Some(&a), Some(&b), Some(&c)) = (
            dpos.get(t[0] as usize),
            dpos.get(t[1] as usize),
            dpos.get(t[2] as usize),
        ) {
            detail_tris.push([a, b, c]);
        }
    }
    let subs = match &file {
        Some(f) => f.submeshes_in(root, gi).map_err(to_io)?,
        None => Vec::new(),
    };
    let doodad_refs = wmo_group_doodad_refs(gbytes);
    let footprints = file.as_ref().and_then(|f| f.footprint_tris(root));
    let liquid = file.as_ref().and_then(|f| f.liquid_mesh(liquid_rule));
    let occluder_segments = group_occluders(gbytes, file.as_ref(), root);
    let movement = file
        .map(|f| crate::movement::wmo_group_of(f, u32::from(root.flags())))
        .map(Arc::new);
    Ok(ParsedWmoGroup {
        nav,
        gpos,
        gidx,
        collision_tris,
        cam_pos,
        cam_idx,
        pick_pos,
        pick_idx,
        blend_pos,
        blend_idx,
        link_interior,
        link_ground,
        detail_tris,
        subs,
        doodad_refs,
        footprints,
        liquid,
        movement,
        occluder_segments,
    })
}

/// A group's occluder segments when its MOGP header names it `antiportal` (`0x7d8448`), else none.
fn group_occluders(
    gbytes: &[u8],
    file: Option<&WmoGroupFile<'_>>,
    root: &benilla_formats::WmoRoot,
) -> Vec<([f32; 3], [f32; 3])> {
    let is_antiportal =
        wmo_group_header(gbytes).and_then(|h| root.group_name(h.name_offset)) == Some("antiportal");
    match file {
        Some(f) if is_antiportal => f.antiportal_segments(),
        _ => Vec::new(),
    }
}

impl AssetLoader for WmoModelLoader {
    type Asset = WmoModel;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        ctx: &mut LoadContext<'_>,
    ) -> Result<WmoModel, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let to_io = |e: anyhow::Error| std::io::Error::other(format!("{e:#}"));
        let root = parse_wmo_root(&bytes).map_err(to_io)?;
        let liquid_rule = WmoLiquidRule::for_root(&root);

        // Lowercased so the `.wmo` strip matches; MPQ lookup is case-insensitive anyway.
        let root_path = ctx.path().path().to_string_lossy().to_ascii_lowercase();
        let stem = root_path
            .strip_suffix(".wmo")
            .unwrap_or(&root_path)
            .to_string();

        let group_count = root.group_count() as usize;
        let material_blended = root.material_blended();

        // Multi-group WMOs (cities, dungeons) fan out group reads + parses across the async
        // compute pool (leaving `ComputeTaskPool` free for main-thread ECS schedules) when the
        // shared MPQ chain is wired, then merge in strict `0..group_count` order below.
        let parsed_groups: Vec<Result<Option<ParsedWmoGroup>, std::io::Error>> =
            match (self.chain.as_ref(), AsyncComputeTaskPool::try_get()) {
                (Some(chain), Some(pool)) if group_count >= 4 => pool.scope(|s| {
                    for gi in 0..group_count {
                        let root = &root;
                        let material_blended = &material_blended;
                        let stem = &stem;
                        s.spawn(async move {
                            let internal = format!("{stem}_{gi:03}.wmo");
                            let Ok(gbytes) = chain.read(&internal) else {
                                return Ok(None); // a missing or unreadable group is skipped
                            };
                            parse_wmo_group(&gbytes, gi, root, material_blended, liquid_rule)
                                .map(Some)
                        });
                    }
                }),
                _ => {
                    let mut out = Vec::with_capacity(group_count);
                    for gi in 0..group_count {
                        let group_url = format!("mpq://{stem}_{gi:03}.wmo");
                        let Ok(gbytes) = ctx.read_asset_bytes(group_url).await else {
                            out.push(Ok(None));
                            continue;
                        };
                        out.push(
                            parse_wmo_group(&gbytes, gi, &root, &material_blended, liquid_rule)
                                .map(Some),
                        );
                    }
                    out
                }
            };

        let mut submeshes = Vec::new();
        let mut submesh_group: Vec<u16> = Vec::new();
        // Pre-sized to the group count so MOPR group indices line up when a group file is skipped;
        // boxes from the root MOGI, the rest from each MOGP header.
        let mut group_nav: Vec<WmoGroupNav> = (0..group_count)
            .map(|gi| {
                let (bbox_min, bbox_max) = root
                    .group_infos()
                    .get(gi)
                    .map_or(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]), |g| {
                        (g.bbox_min, g.bbox_max)
                    });
                WmoGroupNav {
                    flags: 0,
                    bbox_min,
                    bbox_max,
                    ref_start: 0,
                    ref_count: 0,
                    area_table_id: 0,
                    fog_indices: [0; 4],
                    group_liquid: benilla_formats::NO_GROUP_LIQUID,
                }
            })
            .collect();
        let mut group_collision_tris: Vec<Vec<[[f32; 3]; 3]>> = vec![Vec::new(); group_count];
        let mut group_detail_tris: Vec<Vec<[[f32; 3]; 3]>> = vec![Vec::new(); group_count];
        let mut link_interior: Vec<Vec<[[f32; 3]; 3]>> = vec![Vec::new(); group_count];
        let mut link_ground: Vec<Vec<[[f32; 3]; 3]>> = vec![Vec::new(); group_count];
        let mut col_pos: Vec<[f32; 3]> = Vec::new();
        let mut col_idx: Vec<u32> = Vec::new();
        let mut cam_pos: Vec<[f32; 3]> = Vec::new();
        let mut cam_idx: Vec<u32> = Vec::new();
        let mut pick_pos: Vec<[f32; 3]> = Vec::new();
        let mut pick_idx: Vec<u32> = Vec::new();
        let mut blend_pos: Vec<[f32; 3]> = Vec::new();
        let mut blend_idx: Vec<u32> = Vec::new();
        let mut group_doodad_refs: Vec<Vec<u16>> = vec![Vec::new(); group_count];
        let mut group_occluder_segments: Vec<Vec<([f32; 3], [f32; 3])>> =
            vec![Vec::new(); group_count];
        let mut group_loaded: Vec<bool> = vec![false; group_count];
        let mut group_liquids: Vec<Option<LiquidMesh>> = (0..group_count).map(|_| None).collect();
        let mut group_footprints: Vec<Option<FootprintTris>> =
            (0..group_count).map(|_| None).collect();
        let mut group_movement: Vec<Option<Arc<benilla_movement::wmo::Group>>> =
            vec![None; group_count];

        for (gi, parsed) in parsed_groups.into_iter().enumerate() {
            let Some(g) = parsed? else {
                continue;
            };
            group_loaded[gi] = true;
            if let (
                Some((flags, ref_start, ref_count, area_table_id, fog_indices, liq)),
                Some(nav),
            ) = (g.nav, group_nav.get_mut(gi))
            {
                nav.flags = flags;
                nav.ref_start = ref_start;
                nav.ref_count = ref_count;
                nav.area_table_id = area_table_id;
                nav.fog_indices = fog_indices;
                nav.group_liquid = liq;
            }
            group_collision_tris[gi] = g.collision_tris;
            let base = col_pos.len() as u32;
            col_pos.extend_from_slice(&g.gpos);
            col_idx.extend(g.gidx.iter().map(|i| i + base));
            let cbase = cam_pos.len() as u32;
            cam_pos.extend_from_slice(&g.cam_pos);
            cam_idx.extend(g.cam_idx.iter().map(|i| i + cbase));
            let pbase = pick_pos.len() as u32;
            pick_pos.extend_from_slice(&g.pick_pos);
            pick_idx.extend(g.pick_idx.iter().map(|i| i + pbase));
            let bbase = blend_pos.len() as u32;
            blend_pos.extend_from_slice(&g.blend_pos);
            blend_idx.extend(g.blend_idx.iter().map(|i| i + bbase));
            link_interior[gi] = g.link_interior;
            link_ground[gi] = g.link_ground;
            group_detail_tris[gi] = g.detail_tris;
            group_doodad_refs[gi] = g.doodad_refs;
            group_occluder_segments[gi] = g.occluder_segments;
            group_footprints[gi] = g.footprints;
            group_liquids[gi] = g.liquid;
            group_movement[gi] = g.movement;
            for sub in g.subs {
                let texture = sub
                    .texture
                    .as_deref()
                    .map(|t| ctx.load::<Image>(crate::texture_url(t, (sub.wrap_x, sub.wrap_y))));
                // Stage 1 of the Env, EnvMetal and Composite effects: MOMT texture 2.
                // Lowercased: Bevy's loader lookup is case-sensitive, and an uppercase `.BLP` falls
                // to type-based resolution, ambiguous with Bevy's own image loader.
                let texture2 = sub
                    .combiner
                    .as_ref()
                    .and_then(|c| c.texture2.as_deref())
                    .map(|t| {
                        ctx.load::<Image>(format!(
                            "mpq://{}",
                            t.replace('\\', "/").to_ascii_lowercase()
                        ))
                    });
                submeshes.push(ModelSubmesh {
                    texture,
                    texture2,
                    skin_slot: sub.skin_slot,
                    geoset_id: 0,
                    char_slot: None,
                    icon_slot: false,
                    blend: sub.blend,
                    two_sided: sub.two_sided,
                    interior: sub.interior,
                    emissive: sub.emissive,
                    sidn: sub.sidn, // MOMT SIDN (0x10): the authored night-glow colour
                    window: sub.window, // MOMT WINDOW (0x20): the interior midpoint light
                    additive: sub.additive,
                    env_map: false,
                    no_depth_write: false,
                    no_depth_test: false,
                    fog_policy: sub.fog_policy,
                    billboard: None,
                    alpha_anim: None,
                    uv_anim: None,
                    uv_seq: None,
                    uv_rot_seq: None,
                    uv_scale_seq: None,
                    rgb_anim: None,
                    rgb_seq: None,
                    wmo_batch: sub.wmo_batch, // the MOBA section: an interior group's lighting
                    ground_quad: None,
                    geometry: std::sync::Arc::new(sub),
                });
                submesh_group.push(gi as u16);
            }
        }
        let doodad_owner = modr_owners(root.doodads().len(), &group_doodad_refs);
        let doodad_groups = modr_refs(root.doodads().len(), &group_doodad_refs);
        let doodad_modr = modr_indices(root.doodads().len(), &doodad_groups, &group_doodad_refs);
        let doodad_base = resolve_doodad_bases(
            root.doodads(),
            root.group_infos(),
            &doodad_owner,
            &doodad_groups,
        );

        let collision = (!col_idx.is_empty()).then_some(CollisionMesh {
            positions: col_pos,
            indices: col_idx,
        });
        let collision_camera = (!cam_idx.is_empty()).then_some(CollisionMesh {
            positions: cam_pos,
            indices: cam_idx,
        });
        let collision_pick = (!pick_idx.is_empty()).then_some(CollisionMesh {
            positions: pick_pos,
            indices: pick_idx,
        });
        let collision_decal_blended = (!blend_idx.is_empty()).then_some(CollisionMesh {
            positions: blend_pos,
            indices: blend_idx,
        });
        resolve_shared_liquid_cells(&mut group_liquids);
        let portals = root.portals();
        let (group_collision_bounds, collision_bounds) =
            collision_tri_bounds(&group_collision_tris);
        let group_footprint_bounds = footprint_tri_bounds(&group_footprints);
        let group_collision_grids = collision_tri_grids(&group_collision_tris);
        let group_detail_grids = collision_tri_grids(&group_detail_tris);
        let group_footprint_grids = footprint_tri_grids(&group_footprints);
        let movement = Arc::new(crate::movement::wmo_model(
            &bytes,
            root.group_infos(),
            root.material_ground_types(),
            root.material_blended(),
            root.portals(),
            group_movement,
        ));
        Ok(WmoModel {
            wmo_id: benilla_formats::wmo_root_id(&bytes),
            // The path hash folds case and `/` to `\`, so this matches the raw model reference.
            hash: benilla_formats::sstr_hash(root_path.as_bytes()),
            root_bbox: benilla_formats::wmo_root_bbox(&bytes),
            convex_volume: benilla_formats::wmo_root_convex_volume(&bytes),
            submeshes,
            submesh_group,
            portal_vertices: portals.vertices.clone(),
            portal_infos: portals.infos.clone(),
            portal_refs: portals.refs.clone(),
            group_nav,
            group_occluder_segments,
            group_loaded,
            fogs: root.fogs().to_vec(),
            skybox: root.skybox().map(str::to_owned),
            group_collision_tris,
            group_detail_tris,
            group_detail_grids,
            group_collision_bounds,
            group_collision_grids,
            collision_bounds,
            collision,
            collision_camera,
            link_faces: WmoLinkFaces::new(link_interior, link_ground),
            collision_pick,
            collision_decal_blended,
            doodads: root.doodads().to_vec(),
            doodad_sets: root.doodad_sets().to_vec(),
            group_bounds: root.group_infos().to_vec(),
            doodad_base,
            doodad_owner,
            doodad_groups,
            doodad_modr,
            group_footprints,
            material_diff_color: root.material_diff_colors(),
            group_footprint_bounds,
            group_footprint_grids,
            group_liquids,
            group_doodad_refs,
            movement: Some(movement),
        })
    }

    fn extensions(&self) -> &[&str] {
        &["wmo"]
    }
}

/// The MLIQ shared-cell gate: a cell flagged `0x80` ([`LiquidMesh::shared`]) is authored in two
/// groups and only one may draw it, or the sheet composites twice. The reference picks the drawer
/// by the portal flood's depth parity each frame; the lowest group index draws the same pixels, as
/// both claimants carry the same alpha and heights. Cells match on their XY centre, quantised to
/// 0.01 yd only to hash.
fn resolve_shared_liquid_cells(group_liquids: &mut [Option<LiquidMesh>]) {
    let key = |m: &LiquidMesh, c: usize| -> Option<(i32, i32)> {
        let (cols, rows) = (m.grid[0] as usize, m.grid[1] as usize);
        let (xt, yt) = (cols.checked_sub(1)?, rows.checked_sub(1)?);
        let (tx, ty) = (c % xt, c / xt);
        if ty >= yt {
            return None;
        }
        let a = m.positions.get(ty * cols + tx)?;
        let b = m.positions.get((ty + 1) * cols + tx + 1)?;
        #[allow(clippy::cast_possible_truncation)]
        Some((
            (0.5 * (a[0] + b[0]) * 100.0).round() as i32,
            (0.5 * (a[1] + b[1]) * 100.0).round() as i32,
        ))
    };
    // First claimant wins, walking groups in index order.
    let mut owner: bevy::platform::collections::HashMap<(i32, i32), usize> =
        bevy::platform::collections::HashMap::default();
    for (gi, slot) in group_liquids.iter().enumerate() {
        let Some(m) = slot else { continue };
        for c in 0..m.wet.len() {
            if !m.wet[c] || !m.shared[c] {
                continue;
            }
            if let Some(k) = key(m, c) {
                owner.entry(k).or_insert(gi);
            }
        }
    }
    if owner.is_empty() {
        return;
    }
    for (gi, slot) in group_liquids.iter_mut().enumerate() {
        let Some(m) = slot else { continue };
        let keys: Vec<Option<(i32, i32)>> = (0..m.wet.len()).map(|c| key(m, c)).collect();
        let shared = m.shared.clone();
        m.retain_cells(|c| !shared[c] || keys[c].is_none_or(|k| owner.get(&k) == Some(&gi)));
        if m.indices.is_empty() {
            *slot = None; // every cell this group held belonged to a neighbour
        }
    }
}

#[cfg(test)]
mod doodad_base_tests {
    use super::*;

    fn grp(interior: bool) -> WmoGroupInfo {
        WmoGroupInfo {
            interior,
            show_skybox: false,
            liquid_queried: !interior,
            flags: if interior { 0 } else { 0x8 },
            bbox_min: [-1.0; 3],
            bbox_max: [1.0; 3],
        }
    }

    fn prop(color: [u8; 4]) -> WmoDoodad {
        WmoDoodad {
            model: "candle.m2".into(),
            position: [0.0; 3],
            orientation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            color,
        }
    }

    /// Northshire Abbey's candle stands MODD[18] and MODD[24], as the reference commits them
    /// through (cap scales 182 and 173).
    #[test]
    fn cap96_matches_the_decoded_abbey_stands_bit_exact() {
        let as_bytes = |c: [f32; 3]| c.map(|v| (v * 255.0).round() as u8);
        assert_eq!(as_bytes(cap96([78, 76, 134])), [56, 55, 96]);
        assert_eq!(as_bytes(cap96([90, 86, 141])), [61, 59, 96]);
        assert_eq!(as_bytes(cap96([96, 40, 20])), [96, 40, 20]);
        assert_eq!(as_bytes(floor112([78, 76, 134])), [78, 76, 134]);
        assert_eq!(as_bytes(floor112([90, 86, 141])), [90, 86, 141]);
        let raised = as_bytes(floor112([56, 28, 14]));
        assert_eq!(raised[0], 112);
        assert_eq!(raised, [112, 56, 28]);
        // Black stays black in the reference too: it scales the HSV value by `thresh/max` and
        // forces max to 1 only to keep that divide finite.
        assert_eq!(as_bytes(floor112([0, 0, 0])), [0, 0, 0]);
    }

    #[test]
    fn floor168_matches_the_decoded_abbey_benches_bit_exact() {
        // The abbey inn benches as the reference commits them; 63·168/83 = 127.52 truncates to 127.
        let as_bytes = |c: [f32; 3]| c.map(|v| (v * 255.0).round() as u8);
        assert_eq!(as_bytes(cap96([59, 65, 92])), [59, 65, 92]);
        assert_eq!(as_bytes(cap96([69, 63, 83])), [69, 63, 83]);
        assert_eq!(as_bytes(floor168([59, 65, 92])), [107, 118, 168]);
        assert_eq!(as_bytes(floor168([69, 63, 83])), [139, 127, 168]);
        assert_eq!(as_bytes(floor168([200, 30, 10])), [200, 30, 10]);
    }

    #[test]
    fn modr_ownership_picks_the_lane() {
        let doodads = vec![
            prop([90, 86, 141, 255]), // owned by interior group 0
            prop([90, 86, 141, 255]), // owned by exterior group 1
            prop([90, 86, 141, 255]), // referenced by no group
        ];
        let groups = [grp(true), grp(false)];
        let modr = vec![vec![0u16], vec![1u16]];
        let owner = modr_owners(doodads.len(), &modr);
        let refs = modr_refs(doodads.len(), &modr);
        assert_eq!(owner, vec![Some(0), Some(1), None]);
        let bases = resolve_doodad_bases(&doodads, &groups, &owner, &refs);
        match &bases[0] {
            DoodadBase::Interior(b) => {
                assert_eq!(b.diffuse.map(|v| (v * 255.0).round() as u8), [90, 86, 141]);
                assert_eq!(b.ambient.map(|v| (v * 255.0).round() as u8), [61, 59, 96]);
            }
            other => panic!("interior-group doodad must take the MODD-colour base, got {other:?}"),
        }
        assert_eq!(bases[1], DoodadBase::Exterior);
        assert_eq!(bases[2], DoodadBase::Exterior);
    }

    #[test]
    fn one_exterior_referrer_makes_the_whole_prop_exterior() {
        let doodads = vec![
            prop([0, 0, 0, 255]), // g0 (interior) names it first, g1 (exterior) also names it
            prop([0, 0, 0, 255]), // interior groups only
        ];
        let groups = [grp(true), grp(false), grp(true)];
        // g0 names both props, g1 (exterior) names only prop 0, g2 (interior) names only prop 1.
        let modr = vec![vec![0u16, 1u16], vec![0u16], vec![1u16]];
        let owner = modr_owners(doodads.len(), &modr);
        let refs = modr_refs(doodads.len(), &modr);
        assert_eq!(
            owner,
            vec![Some(0), Some(0)],
            "g0 is the first referrer of both"
        );
        let bases = resolve_doodad_bases(&doodads, &groups, &owner, &refs);
        assert_eq!(
            bases[0],
            DoodadBase::Exterior,
            "the exterior referrer wins even though an interior group names it first"
        );
        match &bases[1] {
            DoodadBase::Interior(b) => {
                assert_eq!(b.ambient, [0.0; 3]);
                assert_eq!(b.diffuse, [0.0; 3]);
            }
            other => panic!("interior-only prop must keep the MODD-colour lane, got {other:?}"),
        }
    }

    /// Booty Bay's entrance arch, `BootyBay.wmo` MODD[3], named first by interior g22 and also by
    /// exterior g42, with a black MODD colour.
    #[test]
    fn booty_bays_entrance_arch_is_sky_lit_not_a_black_silhouette() {
        let data = benilla_formats::wow_data_or_skip!();
        let stem = "World\\wmo\\Azeroth\\Buildings\\Stranglethorn_BootyBay\\BootyBay";
        let chain = benilla_formats::Chain::open(&data).expect("open vanilla patch chain");
        let bytes = chain
            .read(&format!("{stem}.wmo"))
            .expect("read BootyBay.wmo");
        let root = parse_wmo_root(&bytes).expect("parse BootyBay.wmo");
        let refs: Vec<Vec<u16>> = (0..root.group_count())
            .map(|gi| {
                chain
                    .read(&format!("{stem}_{gi:03}.wmo"))
                    .map(|g| wmo_group_doodad_refs(&g))
                    .unwrap_or_default()
            })
            .collect();

        let arch = 3usize;
        assert!(
            root.doodads()[arch]
                .model
                .to_ascii_lowercase()
                .contains("bootybayentrance_02"),
            "MODD[3] should be the entrance arch, got {}",
            root.doodads()[arch].model
        );
        assert_eq!(
            root.doodads()[arch].color,
            [0, 0, 0, 255],
            "the arch's baked MODD colour is unlit black — that is what made the lane load-bearing"
        );
        let owner = modr_owners(root.doodads().len(), &refs);
        let groups = modr_refs(root.doodads().len(), &refs);
        assert_eq!(
            owner[arch],
            Some(22),
            "an INTERIOR group still names the arch first"
        );
        assert!(
            groups[arch]
                .iter()
                .any(|&g| !root.group_infos()[g as usize].interior),
            "…and an EXTERIOR group also names it — the case exterior-wins decides"
        );
        let bases = resolve_doodad_bases(root.doodads(), root.group_infos(), &owner, &groups);
        assert_eq!(
            bases[arch],
            DoodadBase::Exterior,
            "the entrance arch must take the sky-lit lane, not the all-zero MODD-colour base"
        );
    }

    #[test]
    fn a_shared_modd_is_owned_by_its_first_referencing_group() {
        // g0 names doodad 2; g1 names 0 and 2; g2 names 1, plus a ref past the end of the list.
        let modr = vec![vec![2u16], vec![0u16, 2u16], vec![1u16, 99u16]];
        assert_eq!(
            modr_owners(3, &modr),
            vec![Some(1), Some(2), Some(0)],
            "doodad 2 is named by g0 and g1 — g0 wins"
        );
        assert_eq!(modr_owners(2, &[]), vec![None, None]);
    }

    #[test]
    fn the_cull_key_is_every_referencing_group() {
        // The fixture above: g0 names 2; g1 names 0 and 2; g2 names 1 and an out-of-range ref.
        let modr = vec![vec![2u16], vec![0u16, 2u16], vec![1u16, 99u16]];
        let refs = modr_refs(3, &modr);
        assert_eq!(&*refs[0], &[1], "doodad 0 is named by g1 alone");
        assert_eq!(&*refs[1], &[2]);
        assert_eq!(
            &*refs[2],
            &[0, 1],
            "doodad 2 hangs in two rooms — either one draws it"
        );
        // A doodad named twice by one group counts once.
        assert_eq!(&*modr_refs(1, &[vec![0u16, 0u16]])[0], &[0]);
        assert!(modr_refs(2, &[])[0].is_empty());
    }

    /// Each prop's per-group MODR index at load matches its first position in that group's refs.
    #[test]
    fn each_prop_carries_its_modr_index_in_every_referencing_group() {
        let modr = vec![vec![2u16], vec![1u16, 0u16, 2u16], vec![2u16, 1u16]];
        let groups = modr_refs(3, &modr);
        let idx = modr_indices(3, &groups, &modr);
        assert_eq!(&*idx[0], &[1], "doodad 0 sits at g1 index 1");
        assert_eq!(&*idx[1], &[0, 1], "g1 index 0, g2 index 1");
        assert_eq!(&*idx[2], &[0, 2, 0], "g0 index 0, g1 index 2, g2 index 0");
        assert_eq!(
            &*modr_indices(1, &modr_refs(1, &[vec![0u16, 0u16]]), &[vec![0u16, 0u16]])[0],
            &[0]
        );
        assert!(modr_indices(2, &modr_refs(2, &[]), &[])[0].is_empty());
    }
}

#[cfg(test)]
mod antiportal_tests {
    use super::*;

    fn chunk(magic: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(magic);
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    fn group_named(offset: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 68];
        payload[0..4].copy_from_slice(&offset.to_le_bytes());
        payload.extend(chunk(b"YPOM", &[0, 0]));
        payload.extend(chunk(b"IVOM", &[0, 0, 1, 0, 2, 0]));
        let mut movt = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 10.0], [2.0, 0.0, 8.0]] {
            for c in p {
                movt.extend_from_slice(&c.to_le_bytes());
            }
        }
        payload.extend(chunk(b"TVOM", &movt));
        let mut group = Vec::new();
        group.extend(chunk(b"REVM", &17u32.to_le_bytes()));
        group.extend(chunk(b"PGOM", &payload));
        group
    }

    /// The loader takes occluder segments only from a group its MOGP name offset resolves to
    /// `antiportal` in the root's MOGN table (`0x7d8448`).
    #[test]
    fn only_the_antiportal_named_group_yields_occluder_segments() {
        let mut root_bytes = Vec::new();
        root_bytes.extend(chunk(b"DHOM", &[0u8; 64]));
        root_bytes.extend(chunk(b"NGOM", b"room\0antiportal\0"));
        let root = parse_wmo_root(&root_bytes).expect("a synthetic root");
        let rule = benilla_formats::WmoLiquidRule::for_root(&root);
        let anti = parse_wmo_group(&group_named(5), 0, &root, &[], rule)
            .expect("the antiportal group parses")
            .occluder_segments;
        assert_eq!(anti, vec![([1.0, 0.0, 10.0], [2.0, 0.0, 8.0])]);
        let plain = parse_wmo_group(&group_named(0), 0, &root, &[], rule)
            .expect("the room group parses")
            .occluder_segments;
        assert!(plain.is_empty(), "a group named room yields no occluders");
    }

    /// The loader parses a group file once for all its readers (the face lists, the meshes, the
    /// render batches, the footprint, the liquid, the movement group and the antiportal
    /// occluders), as 12340's group load reads the file once and keeps pointers into it
    /// (`0x7d82e0`).
    #[test]
    fn a_group_is_parsed_once_for_every_reader() {
        let mut root_bytes = Vec::new();
        root_bytes.extend(chunk(b"DHOM", &[0u8; 64]));
        root_bytes.extend(chunk(b"NGOM", b"room\0antiportal\0"));
        let root = parse_wmo_root(&root_bytes).expect("a synthetic root");
        let rule = benilla_formats::WmoLiquidRule::for_root(&root);
        for (offset, name) in [(0, "room"), (5, "antiportal")] {
            let bytes = group_named(offset);
            let before = benilla_wmo::parses_on_this_thread();
            let group = parse_wmo_group(&bytes, 0, &root, &[], rule).expect("the group parses");
            assert_eq!(
                benilla_wmo::parses_on_this_thread() - before,
                1,
                "the {name} group is parsed once"
            );
            assert_eq!(
                group.collision_tris.len(),
                1,
                "the {name} group's faces were read"
            );
            assert!(
                group.movement.is_some(),
                "the {name} group's movement was built"
            );
            assert_eq!(group.occluder_segments.is_empty(), name == "room");
        }
    }
}

#[cfg(test)]
mod broken_group_tests {
    use super::*;

    fn chunk(magic: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(magic);
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    /// A group named `antiportal` (name offset 5) with two faces, a batch and a liquid grid.
    fn group() -> Vec<u8> {
        let mut header = vec![0u8; 68];
        header[0..4].copy_from_slice(&5u32.to_le_bytes());
        // MOGP flags: MLIQ (0x1000).
        header[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        let mut payload = header;
        payload.extend(chunk(b"YPOM", &[0, 0, 0x04, 0]));
        payload.extend(chunk(b"IVOM", &[0, 0, 1, 0, 2, 0, 0, 0, 2, 0, 3, 0]));
        let mut movt = Vec::new();
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 10.0],
            [2.0, 0.0, 8.0],
            [0.0, 3.0, 9.0],
        ] {
            for c in p {
                movt.extend_from_slice(&c.to_le_bytes());
            }
        }
        payload.extend(chunk(b"TVOM", &movt));
        payload.extend(chunk(b"RNOM", &[0u8; 48]));
        payload.extend(chunk(b"VTOM", &[0u8; 32]));
        let mut moba = vec![0u8; 24];
        moba[16..18].copy_from_slice(&6u16.to_le_bytes());
        moba[20..22].copy_from_slice(&3u16.to_le_bytes());
        payload.extend(chunk(b"ABOM", &moba));
        let mut mliq = Vec::new();
        for n in [2u32, 2, 1, 1] {
            mliq.extend_from_slice(&n.to_le_bytes());
        }
        mliq.extend_from_slice(&[0u8; 14]);
        mliq.extend_from_slice(&[0u8; 32]);
        mliq.push(0);
        payload.extend(chunk(b"QILM", &mliq));
        let mut file = chunk(b"REVM", &17u32.to_le_bytes());
        file.extend(chunk(b"PGOM", &payload));
        file
    }

    /// The broken forms of `good`: cut at every length, the MOGP size and each sub-chunk's size
    /// set past the end, one short, one long and to nothing, and a root file's bytes.
    fn broken(good: &[u8], root_bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = (0..good.len()).map(|n| good[..n].to_vec()).collect();
        let mut sizes = vec![16];
        let mut at = 20 + 68;
        while at + 8 <= good.len() {
            sizes.push(at + 4);
            at += 8 + u32::from_le_bytes(good[at + 4..at + 8].try_into().unwrap()) as usize;
        }
        for &s in &sizes {
            let size = u32::from_le_bytes(good[s..s + 4].try_into().unwrap());
            for bad in [u32::MAX, size.wrapping_sub(1), size + 1, 0] {
                let mut b = good.to_vec();
                b[s..s + 4].copy_from_slice(&bad.to_le_bytes());
                out.push(b);
            }
        }
        out.push(root_bytes.to_vec());
        out
    }

    fn footprint_text(f: &Option<FootprintTris>) -> String {
        f.as_ref().map_or_else(
            || "None".into(),
            |t| {
                format!(
                    "{:?} {:?} {:?} {:?} {:?}",
                    t.positions, t.indices, t.mocv, t.mopy_flags, t.sample_ambient
                )
            },
        )
    }

    /// The two outputs print alike: their whole `Debug` text, so a NaN equals itself.
    fn same(loaded: &impl std::fmt::Debug, alone: &impl std::fmt::Debug, form: usize, what: &str) {
        assert_eq!(
            format!("{loaded:?}"),
            format!("{alone:?}"),
            "form {form}: {what}"
        );
    }

    /// A broken or cut group file gives each of the loader's readers what that reader gives the
    /// same bytes alone: the faces, meshes, batches, footprint, liquid, movement group and
    /// occluders of what parses, or nothing where it doesn't, and the same error.
    #[test]
    fn a_broken_group_gives_each_reader_what_its_bytes_give() {
        let mut root_bytes = chunk(b"DHOM", &[0u8; 64]);
        root_bytes.extend(chunk(b"NGOM", b"room\0antiportal\0"));
        let root = parse_wmo_root(&root_bytes).expect("a synthetic root");
        let rule = benilla_formats::WmoLiquidRule::for_root(&root);
        let blended = [true];
        let (mut groups, mut not_groups) = (0, 0);
        for (i, g) in broken(&group(), &root_bytes).iter().enumerate() {
            let alone = benilla_formats::wmo_group_submeshes_in(g, &root, 0);
            let p = match (parse_wmo_group(g, 0, &root, &blended, rule), alone) {
                (Ok(p), Ok(subs)) => {
                    same(&p.subs, &subs, i, "subs");
                    p
                }
                (Err(a), Err(b)) => {
                    assert_eq!(a.to_string(), format!("{b:#}"), "form {i}: the error");
                    continue;
                }
                (a, b) => panic!("form {i}: loaded {:?}, alone {:?}", a.is_ok(), b.is_ok()),
            };
            let movement = crate::movement::wmo_group(g, u32::from(root.flags()));
            if movement.is_some() {
                groups += 1;
            } else {
                not_groups += 1;
            }
            same(&p.movement.as_deref(), &movement.as_ref(), i, "movement");
            let (mut pos, mut idx) = (Vec::new(), Vec::new());
            benilla_formats::accumulate_wmo_group_collision(g, &mut pos, &mut idx);
            same(&(&p.gpos, &p.gidx), &(&pos, &idx), i, "collision");
            let tris: Vec<_> = indexed_tris(&pos, &idx).collect();
            same(&p.collision_tris, &tris, i, "collision faces");
            let (mut pos, mut idx) = (Vec::new(), Vec::new());
            benilla_formats::accumulate_wmo_group_camera_collision(g, &mut pos, &mut idx);
            same(&(&p.cam_pos, &p.cam_idx), &(&pos, &idx), i, "camera");
            let (mut a, mut b, mut c, mut d) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            benilla_formats::accumulate_wmo_group_pick_collision(
                g,
                &blended,
                (&mut a, &mut b),
                (&mut c, &mut d),
            );
            let pick = (&p.pick_pos, &p.pick_idx, &p.blend_pos, &p.blend_idx);
            same(&pick, &(&a, &b, &c, &d), i, "pick");
            let links = (&p.link_interior, &p.link_ground);
            same(&links, &WmoLinkFaces::group_faces(g), i, "links");
            let (mut pos, mut idx) = (Vec::new(), Vec::new());
            benilla_formats::accumulate_wmo_group_detail_faces(g, &mut pos, &mut idx);
            let tris: Vec<_> = indexed_tris(&pos, &idx).collect();
            same(&p.detail_tris, &tris, i, "detail faces");
            assert_eq!(
                footprint_text(&p.footprints),
                footprint_text(&benilla_formats::wmo_group_footprint_tris(g, &root)),
                "form {i}: footprint"
            );
            let liquid = benilla_formats::wmo_group_liquid_mesh(g, rule);
            same(&p.liquid, &liquid, i, "liquid");
            let named = benilla_formats::wmo_group_header(g)
                .and_then(|h| root.group_name(h.name_offset))
                == Some("antiportal");
            let segments = if named {
                benilla_formats::wmo_group_antiportal_segments(g)
            } else {
                Vec::new()
            };
            same(&p.occluder_segments, &segments, i, "occluders");
        }
        assert!(
            groups > 0 && not_groups > 0,
            "{groups} groups, {not_groups} not"
        );
    }
}
