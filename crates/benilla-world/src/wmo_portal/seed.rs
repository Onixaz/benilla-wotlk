//! The current-group down-ray: which room the camera is in, and which flood roots follow.
//!
//! The client locates the viewer each frame (`0x795d40`) by casting 1760 yd down from the camera's
//! own position (stored at `0x795400`), and the nearest crossing wins:
//!
//! - Leg A, faces: every face of the group, whatever its MOPY bits, with no orientation filter. The
//!   room search (`0x7d59b0`) hands the group's segment query (`0x7cb0c0`) an ignore mask of 0, to
//!   which the query adds only its visited bit, so a DETAIL rim or pit floor counts as much as a
//!   walkable floor. Stored as the walking set (non-DETAIL) and the DETAIL set, each with its
//!   column index.
//! - Leg B, portal crossings: the eye's side of the portal plane picks the group
//!   (`group_a iff (signed_dist ≥ 0) == (side > 0)`). An eye within 0.1 yd of a portal's
//!   plane crosses it where it is (`0x983062`), and a crossing within about 1e-4 of the
//!   nearest face hit still wins.
//! - The terrain race: terrain is tested first (`0x7a39f0` with `0x100`) and its hit bounds the
//!   room search's segment, so the WMO hit is dropped only when terrain on the same segment is
//!   strictly nearer. Terrain above the eye is off the segment, so a tunnel under a hill stays
//!   inside.
//!
//! The verdict is the in-group plus, for a portal win, the across-group: the containing-group set,
//! each flooded as its own root. An exterior winner or no crossing is outside.

use benilla_assets::column_grid::ColumnGrid;
use benilla_assets::{WmoGroupNav, WmoLinkFaces, WmoModel, WmoPortalInfo, WmoPortalRef};
pub use benilla_formats::triangle_z_at as floor_z_at;
use benilla_movement::portal::{crossing, SNAP};

use super::{portal_poly, EXTERIOR, LINK_GROUP_SKIP, MAX_FLOOR_DROP, NEAREST_TIE_EPS};

/// The down-ray's verdict: the camera's group and, when the nearest crossing was a portal, the
/// group across it, both flood roots. Outside, both are `None`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct DownRaySeeds {
    pub in_group: Option<usize>,
    pub(crate) across: Option<usize>,
}

/// One placement's nearest crossing under the viewer (`0x7d59b0`), whatever its group's flags.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ViewerHit {
    pub(crate) seeds: DownRaySeeds,
    /// The drop from the eye to the crossing.
    pub(crate) depth: f32,
    /// The crossing is a portal's, which wins within [`NEAREST_TIE_EPS`] of the nearest hit.
    pub(crate) portal: bool,
    /// The group is an exterior (`0x8`) one, which leaves the viewer in no building.
    pub(crate) exterior: bool,
}

impl ViewerHit {
    /// Whether this placement's crossing takes the slot from the nearest one so far, the earlier
    /// placement keeping a tie of faces and a portal taking one.
    pub(crate) fn takes(&self, nearest: Option<f32>) -> bool {
        nearest.is_none_or(|n| self.depth < n || (self.portal && self.depth - n < NEAREST_TIE_EPS))
    }
}

/// One face set Leg A casts on: per-group triangles and their per-group column index (`None`, or a
/// short slice, scans the group's triangles).
#[derive(Clone, Copy)]
pub(crate) struct FaceSet<'a> {
    pub(crate) tris: &'a [Vec<[[f32; 3]; 3]>],
    pub(crate) grids: &'a [Option<ColumnGrid>],
}

/// [`down_ray_pick`] over the asset's stored pieces; `terrain_z` is in this model's local space.
pub fn down_ray_seeds(model: &WmoModel, eye: [f32; 3], terrain_z: Option<f32>) -> DownRaySeeds {
    inside(viewer_hit(model, eye, terrain_z))
}

/// The seeds of a hit on a room, none for one on an exterior group.
fn inside(hit: Option<ViewerHit>) -> DownRaySeeds {
    hit.filter(|h| !h.exterior)
        .map_or_else(DownRaySeeds::default, |h| h.seeds)
}

/// [`down_ray_hit`] over the asset's stored pieces; `terrain_z` is in this model's local space.
pub(crate) fn viewer_hit(
    model: &WmoModel,
    eye: [f32; 3],
    terrain_z: Option<f32>,
) -> Option<ViewerHit> {
    down_ray_hit(
        [
            FaceSet {
                tris: &model.group_collision_tris,
                grids: &model.group_collision_grids,
            },
            FaceSet {
                tris: &model.group_detail_tris,
                grids: &model.group_detail_grids,
            },
        ],
        &model.group_nav,
        &model.portal_vertices,
        &model.portal_infos,
        &model.portal_refs,
        eye,
        terrain_z,
    )
}

/// [`down_ray_hit`]'s seeds, none over an exterior group.
#[cfg(test)]
pub(crate) fn down_ray_pick(
    faces: [FaceSet<'_>; 2],
    nav: &[WmoGroupNav],
    portal_vertices: &[[f32; 3]],
    portal_infos: &[WmoPortalInfo],
    portal_refs: &[WmoPortalRef],
    eye: [f32; 3],
    terrain_z: Option<f32>,
) -> DownRaySeeds {
    inside(down_ray_hit(
        faces,
        nav,
        portal_vertices,
        portal_infos,
        portal_refs,
        eye,
        terrain_z,
    ))
}

/// The group under the eye, by the module doc's mechanism. `terrain_z` is the terrain height under
/// the eye in WMO model space, or `None` where there is none to hit: off the streamed tiles, or a
/// hole cut through the ground into this interior.
fn down_ray_hit(
    faces: [FaceSet<'_>; 2],
    nav: &[WmoGroupNav],
    portal_vertices: &[[f32; 3]],
    portal_infos: &[WmoPortalInfo],
    portal_refs: &[WmoPortalRef],
    eye: [f32; 3],
    terrain_z: Option<f32>,
) -> Option<ViewerHit> {
    // Broad phase: the column inside the group's XY bounds, its bottom at or below the eye.
    let in_column = |g: &WmoGroupNav| {
        eye[0] >= g.bbox_min[0]
            && eye[0] <= g.bbox_max[0]
            && eye[1] >= g.bbox_min[1]
            && eye[1] <= g.bbox_max[1]
            && g.bbox_min[2] <= eye[2]
    };

    // Leg A, every face: the highest crossing at or below the eye.
    let mut best_z = f32::NEG_INFINITY;
    let mut best: Option<usize> = None;
    for (gi, g) in nav.iter().enumerate() {
        // The locate casts on no `0x410080` group's faces (`0x7d59b0`).
        if g.flags & LINK_GROUP_SKIP != 0 || !in_column(g) {
            continue;
        }
        // The column index, where the group has one, yields the same faces in the same order.
        let mut consider = |tri: &[[f32; 3]; 3]| {
            if let Some(z) = floor_z_at(tri, eye[0], eye[1]) {
                if z <= eye[2] && z > best_z {
                    best_z = z;
                    best = Some(gi);
                }
            }
        };
        for set in &faces {
            let group_tris = set.tris.get(gi).map(Vec::as_slice).unwrap_or_default();
            match set.grids.get(gi).and_then(Option::as_ref) {
                Some(grid) => {
                    for i in grid.candidates(eye[0], eye[1]) {
                        if let Some(tri) = group_tris.get(i) {
                            consider(tri);
                        }
                    }
                }
                None => group_tris.iter().for_each(&mut consider),
            }
        }
    }

    // Leg B, portal crossings, racing the face hit; a coincident portal wins the tie.
    let mut across: Option<usize> = None;
    let mut portal = false;
    for (gi, g) in nav.iter().enumerate() {
        if !in_column(g) {
            continue;
        }
        let start = g.ref_start as usize;
        let end = (start + g.ref_count as usize).min(portal_refs.len());
        // A start past the table (a portal-less group's) reads no refs, not a panic.
        for r in portal_refs.get(start..end).unwrap_or(&[]) {
            let Some(info) = portal_infos.get(r.portal as usize) else {
                continue;
            };
            let Some(verts) = portal_poly(portal_vertices, info) else {
                continue;
            };
            let Some(depth) = crossing(info.plane, verts, eye, [0.0, 0.0, -1.0], SNAP) else {
                continue;
            };
            let z = eye[2] - depth;
            if z < best_z - NEAREST_TIE_EPS {
                continue; // a face hit is strictly nearer
            }
            // The plane-side pick: the eye's side, oriented by `side`, picks the walked group or
            // the neighbour.
            let [nx, ny, nz, d] = info.plane;
            let d_signed = nx * eye[0] + ny * eye[1] + nz * eye[2] + d;
            let chosen = if (d_signed >= 0.0) == (r.side > 0) {
                gi
            } else {
                r.group as usize
            };
            // A dead neighbour ref (`0xffff`) is no room: leave the crossing to the mirrored ref.
            if nav.get(chosen).is_none() {
                continue;
            }
            let other = if chosen == gi { r.group as usize } else { gi };
            best_z = z;
            best = Some(chosen);
            portal = true;
            // An exterior far side is no second containing group (`0x7d5c36`-`0x7d5c3e`).
            across = (other != chosen && nav.get(other).is_some_and(|g| g.flags & EXTERIOR == 0))
                .then_some(other);
        }
    }

    // Nothing within the ray; the client appends no seeds.
    let in_group = best?;
    let depth = eye[2] - best_z;
    if depth > MAX_FLOOR_DROP {
        return None;
    }
    // The terrain race: terrain above the eye is off the segment; terrain strictly nearer than the
    // WMO hit is open ground, outside; a tie keeps the WMO (the client's strict `<`).
    if terrain_z.is_some_and(|tz| tz <= eye[2] && tz > best_z) {
        return None;
    }
    Some(ViewerHit {
        seeds: DownRaySeeds {
            in_group: Some(in_group),
            across,
        },
        depth,
        portal,
        exterior: nav.get(in_group).is_none_or(|g| g.flags & EXTERIOR != 0),
    })
}

/// The zone-text ray length, the client's 1000.0; the render probe's is 1760.
const ZONE_RAY_LEN: f32 = 1000.0;

/// The position-cast indoor predicate, faces only: the light node's down-ray attach casts
/// [`ZONE_RAY_LEN`] down, races terrain against WMO faces with the WMO winning ties, and classifies
/// the winning group's flags against `outdoor_mask`. The classify has two sinks:
///
/// - zone-text (`[node+0x90]` bit 0): [`EXTERIOR`] alone, so a `0x40`-only street is indoors;
/// - unit lighting (`[node+0xc]`): `EXTERIOR | EXTERIOR_LIT`, the fork on `MOGI & 0x48`.
///
/// The portal leg belongs to the camera's render seed and the object link ([`link_ray`]), never
/// to a position cast: a doorway plane under the eye must not claim the interior. `None` is outdoors; [`down_ray_claim`] keeps an outdoor-class winner,
/// which every live caller reads, so the collapse serves the audits alone.
#[cfg(test)]
pub(crate) fn area_down_ray(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
) -> Option<usize> {
    down_ray_claim(tris, bounds, grids, nav, eye, terrain_z, outdoor_mask)
        .and_then(|c| (!c.outdoor).then_some(c.group))
}

/// [`down_ray_claim`]'s interior winner for linking a world object to a group (the map's object
/// link, `0x7c25d0`): an interior group takes part only when the object's own point `mid` lies in
/// its authored box, so a cast through a hole in an exterior floor cannot claim a room beneath it.
/// It casts on the link query's faces ([`WmoLinkFaces`], not the walking set): the nearest
/// interior-class hit, else the nearest ground-only hit (`0x7c2700`), and only then the terrain race
/// (`0x7c28f0`). The room claim runs [`link_ray`] itself, for the retry's hit test; this is the
/// one-placement form its tests and the audit read.
#[cfg(test)]
pub(crate) fn link_down_ray(
    links: &WmoLinkFaces,
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    mid: [f32; 3],
    terrain_z: Option<f32>,
) -> Option<usize> {
    let hit = link_ray(links, nav, LinkPortals::NONE, eye, mid, false)?;
    // Strictly nearer terrain wins the column, as in [`ray_claim`].
    if terrain_z.is_some_and(|tz| tz <= eye[2] && eye[2] - tz < hit.depth) {
        return None;
    }
    hit.interior.then_some(hit.group)
}

/// A placement's portal graph, for the link cast's portal leg ([`link_ray`]).
#[derive(Clone, Copy)]
pub(crate) struct LinkPortals<'a> {
    pub(crate) vertices: &'a [[f32; 3]],
    pub(crate) infos: &'a [WmoPortalInfo],
    pub(crate) refs: &'a [WmoPortalRef],
}

impl LinkPortals<'_> {
    /// No portals: the face legs alone.
    #[cfg(test)]
    pub(crate) const NONE: LinkPortals<'static> = LinkPortals {
        vertices: &[],
        infos: &[],
        refs: &[],
    };

    /// The model's own portal graph.
    pub(crate) fn of(model: &WmoModel) -> LinkPortals<'_> {
        LinkPortals {
            vertices: &model.portal_vertices,
            infos: &model.portal_infos,
            refs: &model.portal_refs,
        }
    }
}

/// The link cast's accept window for a portal crossing past the interior face hit: the group
/// query's `portal_t - face_t < 0.0001` (`0x7c1dc0`), in fractions of the 1000 yd cast.
const LINK_PORTAL_TIE: f32 = 1.0e-4 * ZONE_RAY_LEN;

/// One link cast on a placement, before the terrain race, split by face class (`0x7c2700`): the
/// face-interior hit the link prefers (render/collision faces or a portal crossing) and the
/// ground-only (detail) hit it takes only with no interior-class hit anywhere.
///
/// The interior slot also takes portal crossings: each interior group the cast admits intersects
/// its own portals with the segment (`0x7af520`), and a crossing no further than
/// [`LINK_PORTAL_TIE`] past the interior face hit links the group on the cast start's side of the
/// plane (`0x7c1dc0`). A body standing on a floor-hole portal links into the room it stands in
/// even when the floor face under it belongs to the group below, whose box does not hold it.
pub(crate) fn link_legs(
    links: &WmoLinkFaces,
    nav: &[WmoGroupNav],
    portals: LinkPortals<'_>,
    eye: [f32; 3],
    point: LinkPoint,
    up: bool,
) -> LinkLegs {
    let cast = |tris: &[Vec<[[f32; 3]; 3]>], bounds: &[_], grids: &[_]| {
        ray_claim(
            tris,
            bounds,
            grids,
            nav,
            eye,
            None,
            EXTERIOR,
            up,
            Some(point),
        )
    };
    let interior = cast(
        &links.interior,
        &links.interior_bounds,
        &links.interior_grids,
    );
    let face_depth = interior.map_or(f32::INFINITY, |c| c.depth);
    let face = match link_portal_crossing(nav, portals, eye, point, up)
        .filter(|&(_, depth)| depth - face_depth < LINK_PORTAL_TIE)
    {
        Some((group, depth)) => Some(LinkHit {
            group,
            depth,
            interior: nav.get(group).is_none_or(|g| g.flags & EXTERIOR == 0),
        }),
        None => interior.map(|c| LinkHit {
            group: c.group,
            depth: c.depth,
            interior: !c.outdoor,
        }),
    };
    let ground = cast(&links.ground, &links.ground_bounds, &links.ground_grids).map(|c| LinkHit {
        group: c.group,
        depth: c.depth,
        interior: !c.outdoor,
    });
    LinkLegs { face, ground }
}

/// A placement's link hit before the terrain race: the face-interior leg, else the ground leg.
#[cfg(test)]
pub(crate) fn link_ray(
    links: &WmoLinkFaces,
    nav: &[WmoGroupNav],
    portals: LinkPortals<'_>,
    eye: [f32; 3],
    mid: [f32; 3],
    up: bool,
) -> Option<LinkHit> {
    let point = LinkPoint { mid, moved: false };
    let legs = link_legs(links, nav, portals, eye, point, up);
    legs.face.or(legs.ground)
}

/// The point a group's box must hold to take a link, on a placement that is `moved` or not.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkPoint {
    pub(crate) mid: [f32; 3],
    /// The placement's def carries `0x400`.
    pub(crate) moved: bool,
}

/// A placement's two link-cast classes ([`link_legs`]): the face-interior hit first, the
/// ground-only hit behind it (`0x7c2700`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LinkLegs {
    pub(crate) face: Option<LinkHit>,
    pub(crate) ground: Option<LinkHit>,
}

/// The link cast's portal leg (`0x7af520` per group, `0x7c1dc0`): the nearest crossing of an
/// admitted interior group's own portals within the cast, and the group on the cast start's side of
/// that portal, with its depth. A group takes part as in the face legs: its box spans the segment
/// and holds the link's point. A cast that starts within 0.1 yd of a portal's plane crosses it at its
/// start, as in the camera seed ([`crossing`]).
fn link_portal_crossing(
    nav: &[WmoGroupNav],
    portals: LinkPortals<'_>,
    eye: [f32; 3],
    point: LinkPoint,
    up: bool,
) -> Option<(usize, f32)> {
    let (lo, hi) = if up {
        (eye[2], eye[2] + ZONE_RAY_LEN)
    } else {
        (eye[2] - ZONE_RAY_LEN, eye[2])
    };
    let toward = if up { 1.0 } else { -1.0 };
    let mut best: Option<(usize, f32)> = None;
    for (gi, g) in nav.iter().enumerate() {
        let spans = eye[0] >= g.bbox_min[0]
            && eye[0] <= g.bbox_max[0]
            && eye[1] >= g.bbox_min[1]
            && eye[1] <= g.bbox_max[1]
            && g.bbox_min[2] <= hi
            && g.bbox_max[2] >= lo;
        if g.flags & (EXTERIOR | LINK_GROUP_SKIP) != 0 || !spans || !admits_link(Some(g), point) {
            continue;
        }
        let start = g.ref_start as usize;
        let end = (start + g.ref_count as usize).min(portals.refs.len());
        for r in portals.refs.get(start..end).unwrap_or(&[]) {
            let Some(info) = portals.infos.get(r.portal as usize) else {
                continue;
            };
            let Some(verts) = portal_poly(portals.vertices, info) else {
                continue;
            };
            let Some(depth) = crossing(info.plane, verts, eye, [0.0, 0.0, toward], SNAP) else {
                continue;
            };
            // The intersect runs to the group query's initial `t` of 1.05 of the cast, and a later
            // crossing wins a tie (`0x7af66d`).
            if depth > 1.05 * ZONE_RAY_LEN || best.is_some_and(|(_, b)| depth > b) {
                continue;
            }
            // The start's side of the plane, oriented by `side`, picks the walked group or the
            // neighbour; a dead neighbour ref (`0xffff`) is no room.
            let [nx, ny, nz, d] = info.plane;
            let signed = nx * eye[0] + ny * eye[1] + nz * eye[2] + d;
            let chosen = if (signed >= 0.0) == (r.side > 0) {
                gi
            } else {
                r.group as usize
            };
            if nav.get(chosen).is_some() {
                best = Some((chosen, depth));
            }
        }
    }
    best
}

/// A link cast's hit ([`link_ray`]): the group, its depth along the cast, and whether the group is
/// interior (no `0x8`), the class that links the object into rooms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LinkHit {
    pub(crate) group: usize,
    pub(crate) depth: f32,
    pub(crate) interior: bool,
}

/// Whether a group can take a link from an object at `point`: only when its MOGI box contains it
/// (`0x7c26a1`, a box containment test, no slack), but for an exterior group of a placement that
/// never moved, always (`0x7c2684`-`0x7c2694`). A missing row admits.
fn admits_link(nav: Option<&WmoGroupNav>, LinkPoint { mid, moved }: LinkPoint) -> bool {
    nav.is_none_or(|g| {
        (g.flags & EXTERIOR != 0 && !moved)
            || (0..3).all(|i| mid[i] >= g.bbox_min[i] && mid[i] <= g.bbox_max[i])
    })
}

/// A position-cast ray's claim on one placement before the outdoor collapse: the winning face's
/// group, its depth, and its outdoor class under the caller's mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DownRayClaim {
    pub(crate) group: usize,
    /// Depth (yd) of the winning face along the cast. Placements are rigid, so depths compare
    /// across placements: the light chain's one global nearest hit.
    pub(crate) depth: f32,
    /// The winning group carries a flag in the caller's `outdoor_mask`.
    pub(crate) outdoor: bool,
}

/// The position cast's claim with its outdoor class: the light chain tells an outdoor-class face
/// (a deck) from open terrain, and the area tracker reads an exterior group's id.
pub(crate) fn down_ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
) -> Option<DownRayClaim> {
    ray_claim(
        tris,
        bounds,
        grids,
        nav,
        eye,
        terrain_z,
        outdoor_mask,
        false,
        None,
    )
}

/// The same claim cast upward: the containment lane's retry, and only that. The reference anchors a
/// GameObject's light node at its world bounding-box centre (`[node+0x5c]`), and that box is the M2
/// header's authored one (the model load copies `MD20+0xB4`, not the collision box), which can put
/// a particle-heavy model's anchor 40 yd under its floor. The reference retries 1000 yd upward. No
/// terrain race: a cast up from under a floor cannot lose to the ground below it.
pub(crate) fn up_ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    outdoor_mask: u32,
) -> Option<DownRayClaim> {
    ray_claim(
        tris,
        bounds,
        grids,
        nav,
        eye,
        None,
        outdoor_mask,
        true,
        None,
    )
}

/// The shared body: `up` flips which side of the probe a face must lie on; the nearest in the
/// cast's direction wins.
fn ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
    up: bool,
    // An object link's own point ([`link_ray`]); `None` for the position casts.
    link: Option<LinkPoint>,
) -> Option<DownRayClaim> {
    // Candidates are per face: the client's query has no bbox, portals or camera. The broad phase
    // is the AABB of the faces themselves (`group_collision_bounds`), never a group's authored box,
    // which can float above its own floor; so the cull is exact.
    let column_owned = |gi: usize| {
        bounds.get(gi).copied().flatten().is_some_and(|(min, max)| {
            eye[0] >= min[0]
                && eye[0] <= max[0]
                && eye[1] >= min[1]
                && eye[1] <= max[1]
                && if up {
                    max[2] >= eye[2]
                } else {
                    min[2] <= eye[2]
                }
        })
    };
    let mut best_z = if up { f32::INFINITY } else { f32::NEG_INFINITY };
    let mut best: Option<usize> = None;
    for (gi, group_tris) in tris.iter().enumerate() {
        // The object link skips `0x410080` groups (`0x7c2664`) and those whose box must hold its
        // point and does not ([`admits_link`]); the position casts do neither.
        let link_skip = link.is_some_and(|point| {
            nav.get(gi).is_some_and(|g| g.flags & LINK_GROUP_SKIP != 0)
                || !admits_link(nav.get(gi), point)
        });
        if !column_owned(gi) || link_skip {
            continue;
        }
        // Narrow phase: the column index, else every face. The index keeps ascending order, so an
        // exact-`z` tie resolves first-wins as the linear scan does.
        let mut consider = |tri: &[[f32; 3]; 3]| {
            if let Some(z) = floor_z_at(tri, eye[0], eye[1]) {
                let ahead = if up { z >= eye[2] } else { z <= eye[2] };
                let nearer = if up { z < best_z } else { z > best_z };
                if ahead && nearer {
                    best_z = z;
                    best = Some(gi);
                }
            }
        };
        match grids.get(gi).and_then(Option::as_ref) {
            Some(grid) => {
                for i in grid.candidates(eye[0], eye[1]) {
                    if let Some(tri) = group_tris.get(i) {
                        consider(tri);
                    }
                }
            }
            None => group_tris.iter().for_each(&mut consider),
        }
    }
    let in_group = best?;
    // Beyond the ray: no claim.
    let depth = if up { best_z - eye[2] } else { eye[2] - best_z };
    if depth > ZONE_RAY_LEN {
        return None;
    }
    // The terrain race: strictly nearer terrain wins the column; a tie keeps the WMO
    // (`t_wmo <= t_terr`).
    if terrain_z.is_some_and(|tz| tz <= eye[2] && tz > best_z) {
        return None;
    }
    // The winner's class under the caller's law (against `outdoor_mask`).
    let outdoor = nav
        .get(in_group)
        .is_none_or(|g| g.flags & outdoor_mask != 0);
    Some(DownRayClaim {
        group: in_group,
        depth,
        outdoor,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{EXTERIOR, EXTERIOR_LIT};
    use super::*;

    fn nav(
        flags: u32,
        min: [f32; 3],
        max: [f32; 3],
        ref_start: u16,
        ref_count: u16,
    ) -> WmoGroupNav {
        WmoGroupNav {
            flags,
            bbox_min: min,
            bbox_max: max,
            ref_start,
            ref_count,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }
    }

    /// A horizontal floor quad (two triangles, radius `r`) at height `z`, WoW-local.
    fn quad(z: f32, r: f32) -> Vec<[[f32; 3]; 3]> {
        vec![
            [[-r, -r, z], [r, -r, z], [r, r, z]],
            [[-r, -r, z], [r, r, z], [-r, r, z]],
        ]
    }

    /// `down_ray_pick` with no portal graph and no terrain (the face-only leg), in-group only.
    fn faces_only(
        tris: &[Vec<[[f32; 3]; 3]>],
        nav: &[WmoGroupNav],
        eye: [f32; 3],
    ) -> Option<usize> {
        down_ray_pick(
            [
                FaceSet {
                    tris,
                    grids: &benilla_assets::collision_tri_grids(tris),
                },
                FaceSet {
                    tris: &[],
                    grids: &[],
                },
            ],
            nav,
            &[],
            &[],
            &[],
            eye,
            None,
        )
        .in_group
    }

    /// `down_ray_pick` with a portal graph and no terrain.
    fn no_terrain(
        tris: &[Vec<[[f32; 3]; 3]>],
        nav: &[WmoGroupNav],
        portal_vertices: &[[f32; 3]],
        portal_infos: &[WmoPortalInfo],
        portal_refs: &[WmoPortalRef],
        eye: [f32; 3],
    ) -> DownRaySeeds {
        down_ray_pick(
            [
                FaceSet {
                    tris,
                    grids: &benilla_assets::collision_tri_grids(tris),
                },
                FaceSet {
                    tris: &[],
                    grids: &[],
                },
            ],
            nav,
            portal_vertices,
            portal_infos,
            portal_refs,
            eye,
            None,
        )
    }

    #[test]
    fn face_leg_picks_the_group_of_the_nearest_face_below() {
        // A tall outer group (floor z=0) with a small room nested inside it (floor z=10).
        let outer = nav(0, [-30.0, -30.0, 0.0], [30.0, 30.0, 100.0], 0, 0);
        let room = nav(0, [-5.0, -5.0, 10.0], [5.0, 5.0, 16.0], 0, 0);
        let groups = [outer, room];
        let tris = [quad(0.0, 30.0), quad(10.0, 5.0)];
        assert_eq!(faces_only(&tris, &groups, [0.0, 0.0, 12.0]), Some(1));
        // Below the room floor: only the outer floor is below.
        assert_eq!(faces_only(&tris, &groups, [0.0, 0.0, 5.0]), Some(0));
        assert_eq!(faces_only(&tris, &groups, [20.0, 20.0, 5.0]), Some(0));
        // Past MAX_FLOOR_DROP: outside.
        assert_eq!(faces_only(&tris, &groups, [0.0, 0.0, 5000.0]), None);
    }

    #[test]
    fn face_leg_is_orientation_agnostic() {
        // A near-wall ramp face (|n.z|/|n| ≈ 0.1) still owns the column: the down-ray's segment
        // query, run with the walking mask `0x84`, has no normal filter in its leaf.
        let g = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 120.0], 0, 0);
        let steep = vec![[[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 20.0]]];
        assert_eq!(faces_only(&[steep], &[g], [0.0, 0.0, 30.0]), Some(0));
    }

    #[test]
    fn face_leg_exterior_face_reads_as_outside() {
        let ext = nav(EXTERIOR, [-30.0, -30.0, 0.0], [30.0, 30.0, 100.0], 0, 0);
        assert_eq!(
            faces_only(&[quad(0.0, 30.0)], &[ext], [0.0, 0.0, 5.0]),
            None
        );
    }

    /// A horizontal portal quad (radius `r`) at height `z`, normal +Z, from vertex 0.
    fn horizontal_portal(z: f32, r: f32) -> (Vec<[f32; 3]>, WmoPortalInfo) {
        let verts = vec![[-r, -r, z], [r, -r, z], [r, r, z], [-r, r, z]];
        let info = WmoPortalInfo {
            start_vertex: 0,
            count: 4,
            plane: [0.0, 0.0, 1.0, -z],
        };
        (verts, info)
    }

    /// Per-group triangle sets, as the model stores them.
    type GroupTris = [Vec<[[f32; 3]; 3]>; 2];

    /// The Goldshire stairs: group 0 is the stairwell (floor z=0), group 1 the taproom whose
    /// floor-hole portal sits at z=10 over the stairwell.
    fn stairwell() -> ([WmoGroupNav; 2], GroupTris) {
        let stair = nav(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 11.0], 0, 1);
        let taproom = nav(0, [-20.0, -20.0, 10.0], [20.0, 20.0, 20.0], 1, 1);
        ([stair, taproom], [quad(0.0, 5.0), Vec::new()])
    }

    /// An exterior group across the crossed portal is no second containing group
    /// (`0x7d5c36`-`0x7d5c3e` store `0xffff` for it).
    #[test]
    fn an_exterior_group_across_the_portal_seeds_nothing() {
        let ([mut porch, taproom], tris) = stairwell();
        let (pverts, pinfo) = horizontal_portal(10.0, 5.0);
        let refs = [(1, -1), (0, 1)].map(|(group, side)| WmoPortalRef {
            portal: 0,
            group,
            side,
        });
        let mut across = |flags: u32| {
            porch.flags = flags;
            let groups = [porch, taproom];
            no_terrain(&tris, &groups, &pverts, &[pinfo], &refs, [0.0, 0.0, 12.0])
        };
        assert_eq!((across(0).in_group, across(0).across), (Some(1), Some(0)));
        assert_eq!((across(0x8).in_group, across(0x8).across), (Some(1), None));
    }

    #[test]
    fn portal_crossing_flips_the_group_and_seeds_both_sides() {
        let (groups, tris) = stairwell();
        let (pverts, pinfo) = horizontal_portal(10.0, 5.0);
        let infos = [pinfo];
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            }, // stair's ref: stair is on the −normal side
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            }, // taproom's ref: taproom is on the +normal side
        ];
        // Eye above the hole (z=12): the crossing beats the stair floor, the side pick names the
        // taproom, and the stairwell rides along as the across-group.
        assert_eq!(
            no_terrain(&tris, &groups, &pverts, &infos, &refs, [0.0, 0.0, 12.0]),
            DownRaySeeds {
                in_group: Some(1),
                across: Some(0)
            }
        );
        // Eye below the plane (z=5): the face leg alone, the stairs with no across-group.
        assert_eq!(
            no_terrain(&tris, &groups, &pverts, &infos, &refs, [0.0, 0.0, 5.0]),
            DownRaySeeds {
                in_group: Some(0),
                across: None
            }
        );
        // Above the plane but outside the hole: no crossing, no floor, outside.
        assert_eq!(
            no_terrain(&tris, &groups, &pverts, &infos, &refs, [10.0, 10.0, 12.0]),
            DownRaySeeds::default()
        );
    }

    #[test]
    fn portal_crossing_respects_the_side_orientation() {
        // The same stairwell with the portal normal pointing down (−Z): the side flags mirror.
        let (groups, tris) = stairwell();
        let verts = vec![
            [-5.0, -5.0, 10.0],
            [5.0, -5.0, 10.0],
            [5.0, 5.0, 10.0],
            [-5.0, 5.0, 10.0],
        ];
        let infos = [WmoPortalInfo {
            start_vertex: 0,
            count: 4,
            plane: [0.0, 0.0, -1.0, 10.0], // −z + 10 = 0: below the plane is the + side
        }];
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: 1,
            }, // stair's ref: stair on the +normal (lower) side
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: -1,
            },
        ];
        assert_eq!(
            no_terrain(&tris, &groups, &verts, &infos, &refs, [0.0, 0.0, 12.0]).in_group,
            Some(1)
        );
        assert_eq!(
            no_terrain(&tris, &groups, &verts, &infos, &refs, [0.0, 0.0, 5.0]).in_group,
            Some(0)
        );
    }

    #[test]
    fn coincident_portal_beats_the_slab_face_by_the_tie_eps() {
        // The slab's collision face and the floor-hole portal share z=10: the portal's side pick
        // (the taproom) wins the tie by the client's ~1e-4 nearest-accept.
        let (groups, mut tris) = stairwell();
        tris[0].extend(quad(10.0, 5.0)); // a slab face owned by the stair group, coincident with p0
        let (pverts, pinfo) = horizontal_portal(10.0, 5.0);
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            },
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            },
        ];
        assert_eq!(
            no_terrain(&tris, &groups, &pverts, &[pinfo], &refs, [0.0, 0.0, 12.0]).in_group,
            Some(1)
        );
    }

    #[test]
    fn the_tie_window_is_a_fraction_of_the_ray_not_a_yard() {
        // The client's `1e-4` compares hit fractions of the 1760 yd ray, 0.176 yd: a slab face
        // 0.05 yd over the floor-hole portal (the Gundrak landing) still loses to it, one 0.3 yd
        // over wins.
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            },
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            },
        ];
        let (pverts, pinfo) = horizontal_portal(10.0, 5.0);
        for (lift, room) in [(0.05, Some(1)), (0.3, Some(0))] {
            let (groups, mut tris) = stairwell();
            tris[0].extend(quad(10.0 + lift, 5.0));
            assert_eq!(
                no_terrain(&tris, &groups, &pverts, &[pinfo], &refs, [0.0, 0.0, 18.0]).in_group,
                room,
                "slab {lift} yd over the portal"
            );
        }
    }

    /// A vertical doorway in the x=0 plane between room A (x<0) and room B (x>0), spanning
    /// y ∈ [-2,2] and z ∈ [low,high].
    struct Doorway {
        rooms: [WmoGroupNav; 2],
        vertices: Vec<[f32; 3]>,
        infos: [WmoPortalInfo; 1],
        refs: [WmoPortalRef; 2],
    }

    /// The [`Doorway`] from `low` to `high`.
    fn doorway(low: f32, high: f32) -> Doorway {
        let room_a = nav(0, [-10.0, -10.0, 0.0], [0.5, 10.0, 10.0], 0, 1);
        let room_b = nav(0, [-0.5, -10.0, 0.0], [10.0, 10.0, 10.0], 1, 1);
        let verts = vec![
            [0.0, -2.0, low],
            [0.0, 2.0, low],
            [0.0, 2.0, high],
            [0.0, -2.0, high],
        ];
        let infos = [WmoPortalInfo {
            start_vertex: 0,
            count: 4,
            plane: [1.0, 0.0, 0.0, 0.0], // +normal points into room B (x > 0)
        }];
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            }, // room A is on the −normal side
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            }, // room B is on the +normal side
        ];
        Doorway {
            rooms: [room_a, room_b],
            vertices: verts,
            infos,
            refs,
        }
    }

    /// The down ray's seeds from `eye` by the [`Doorway`], with room A's floor running past it to
    /// x=0.5: the face under the column lags the room boundary.
    fn doorway_seeds(low: f32, high: f32, eye: [f32; 3]) -> DownRaySeeds {
        let door = doorway(low, high);
        let tris = [
            vec![
                [[-10.0, -10.0, 0.0], [0.5, -10.0, 0.0], [0.5, 10.0, 0.0]],
                [[-10.0, -10.0, 0.0], [0.5, 10.0, 0.0], [-10.0, 10.0, 0.0]],
            ],
            vec![
                [[0.5, -10.0, 0.0], [10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
                [[0.5, -10.0, 0.0], [10.0, 10.0, 0.0], [0.5, 10.0, 0.0]],
            ],
        ];
        no_terrain(
            &tris,
            &door.rooms,
            &door.vertices,
            &door.infos,
            &door.refs,
            eye,
        )
    }

    /// Eye 0.05 into room B, within the 0.1 yd snap: the doorway is crossed at the eye and beats
    /// room A's floor; B is the in-group and A rides along.
    const IN_THE_DOORWAY: DownRaySeeds = DownRaySeeds {
        in_group: Some(1),
        across: Some(0),
    };

    /// Room A's floor decides, and no portal is crossed.
    const ON_ROOM_AS_FLOOR: DownRaySeeds = DownRaySeeds {
        in_group: Some(0),
        across: None,
    };

    #[test]
    fn vertical_doorway_snaps_only_within_the_window() {
        assert_eq!(doorway_seeds(0.0, 4.0, [0.05, 0.0, 1.7]), IN_THE_DOORWAY);
        // Eye 0.3 in, beyond the snap: the doorway is not crossed and room A's floor decides. Real
        // collision meshes track the room boundary to sub-yard.
        assert_eq!(doorway_seeds(0.0, 4.0, [0.3, 0.0, 1.7]), ON_ROOM_AS_FLOOR);
    }

    /// `0x9830d0` on the doorway's outline itself: an eye at the height of the lintel is in the
    /// doorway, one at the height of the sill is not.
    #[test]
    fn a_doorway_holds_its_lintel_and_not_its_sill() {
        let eye = [0.05, 0.0, 1.7];
        assert_eq!(doorway_seeds(-2.3, 1.7, eye), IN_THE_DOORWAY, "the lintel");
        assert_eq!(doorway_seeds(1.7, 5.7, eye), ON_ROOM_AS_FLOOR, "the sill");
    }

    /// The link cast's portal leg (`0x7af69c`) on the [`Doorway`]'s outline itself, with no face
    /// to link: a body standing in the doorway at the height of its lintel links into room B at its
    /// start, one at the height of its sill links nowhere.
    #[test]
    fn a_links_portal_leg_holds_the_lintel_and_not_the_sill() {
        let links = WmoLinkFaces::new(vec![Vec::new(); 2], vec![Vec::new(); 2]);
        let body = [0.05, 0.0, 1.7];
        let link = |low, high| {
            let door = doorway(low, high);
            let portals = LinkPortals {
                vertices: &door.vertices,
                infos: &door.infos,
                refs: &door.refs,
            };
            link_ray(&links, &door.rooms, portals, body, body, false).map(|h| (h.group, h.depth))
        };
        assert_eq!(link(-2.3, 1.7), Some((1, 0.0)), "the lintel");
        assert_eq!(link(1.7, 5.7), None, "the sill");
        assert_eq!(link(0.0, 4.0), Some((1, 0.0)), "the middle");
    }

    /// `area_down_ray` on the zone-text law (`0x8` alone), with the loader's own face bounds.
    fn area_ray(
        tris: &[Vec<[[f32; 3]; 3]>],
        nav: &[WmoGroupNav],
        eye: [f32; 3],
        terrain_z: Option<f32>,
    ) -> Option<usize> {
        let (bounds, _) = benilla_assets::collision_tri_bounds(tris);
        let grids = benilla_assets::collision_tri_grids(tris);
        area_down_ray(tris, &bounds, &grids, nav, eye, terrain_z, EXTERIOR)
    }

    /// The column index never changes a down-ray claim: group, depth and outdoor class all match
    /// the linear scan, column for column.
    #[test]
    fn down_ray_column_index_is_exact() {
        // Three stacked storeys over the same XY range, so every group owns every column.
        let storey = |z: f32| -> Vec<[[f32; 3]; 3]> {
            let mut out = Vec::new();
            for ix in 0..10 {
                for iy in 0..10 {
                    let (x, y) = (ix as f32 * 3.0, iy as f32 * 3.0);
                    // Vary z within the storey so the winning tile is observable.
                    let tz = z + ((ix + iy) % 4) as f32 * 0.25;
                    out.push([[x, y, tz], [x + 3.0, y, tz], [x + 3.0, y + 3.0, tz]]);
                    out.push([[x, y, tz], [x + 3.0, y + 3.0, tz], [x, y + 3.0, tz]]);
                }
            }
            out
        };
        let tris = vec![storey(0.0), storey(8.0), storey(16.0)];
        let navs: Vec<WmoGroupNav> = (0..3)
            .map(|i| {
                nav(
                    0,
                    [0.0, 0.0, i as f32 * 8.0],
                    [30.0, 30.0, i as f32 * 8.0 + 8.0],
                    0,
                    0,
                )
            })
            .collect();
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        let grids = benilla_assets::collision_tri_grids(&tris);
        assert!(
            grids.iter().all(Option::is_some),
            "each storey must actually be indexed"
        );
        let mut hits = 0;
        for gx in -1..=32 {
            for gy in -1..=32 {
                for eye_z in [1.0f32, 9.5, 17.0, 25.0] {
                    let eye = [gx as f32 * 0.97, gy as f32 * 1.03, eye_z];
                    let linear = down_ray_claim(&tris, &bounds, &[], &navs, eye, None, EXTERIOR);
                    let indexed =
                        down_ray_claim(&tris, &bounds, &grids, &navs, eye, None, EXTERIOR);
                    assert_eq!(
                        linear, indexed,
                        "column {eye:?}: the index changed the down-ray claim"
                    );
                    hits += usize::from(linear.is_some());
                }
            }
        }
        assert!(
            hits > 1000,
            "the sweep must land on the storeys, got {hits}"
        );
    }

    #[test]
    fn area_ray_face_bounds_survive_a_lying_authored_box() {
        // Northshire Abbey group 3: the authored box bottom (z 1.84) floats above the group's own
        // floor (z 0.3), so a position probe (z 0.4) is under the box. Any authored-box cull fails.
        let lying_box = nav(0, [-10.0, -10.0, 1.84], [10.0, 10.0, 20.0], 0, 0);
        let tris = [quad(0.3, 10.0)]; // the group's real floor, below its authored box
        assert_eq!(
            area_ray(&tris, &[lying_box], [0.0, 0.0, 0.4], None),
            Some(0)
        );
    }

    #[test]
    fn area_ray_broad_phase_is_exactly_conservative() {
        // Two groups side by side: the broad phase never changes an answer.
        let g0 = nav(0, [-10.0, -10.0, 0.0], [0.0, 10.0, 10.0], 0, 0);
        let g1 = nav(0, [5.0, -10.0, 0.0], [15.0, 10.0, 10.0], 0, 0);
        let west = vec![
            [[-10.0, -10.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ];
        let east = vec![
            [[5.0, -10.0, 2.0], [15.0, -10.0, 2.0], [15.0, 10.0, 2.0]],
            [[5.0, -10.0, 2.0], [15.0, 10.0, 2.0], [5.0, 10.0, 2.0]],
        ];
        let tris = [west, east];
        let navs = [g0, g1];
        assert_eq!(area_ray(&tris, &navs, [-5.0, 0.0, 1.0], None), Some(0));
        assert_eq!(area_ray(&tris, &navs, [10.0, 0.0, 3.0], None), Some(1));
        // In the gap between the buildings: no face owns the column.
        assert_eq!(area_ray(&tris, &navs, [2.5, 0.0, 5.0], None), None);
        // Over a group but below its faces.
        assert_eq!(area_ray(&tris, &navs, [10.0, 0.0, 1.0], None), None);
    }

    /// `0x7c2664`: a link skips a group flagged `0x410080`; the position cast has no such skip.
    #[test]
    fn a_link_skips_a_group_flagged_410080() {
        let tris = [quad(0.0, 10.0)];
        let links = WmoLinkFaces::new(tris.to_vec(), vec![Vec::new()]);
        let eye = [0.0, 0.0, 1.0];
        let flagged = nav(0x80, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        assert_eq!(link_down_ray(&links, &[flagged], eye, eye, None), None);
        assert_eq!(
            link_ray(&links, &[flagged], LinkPortals::NONE, eye, eye, false),
            None
        );
        let open = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        assert_eq!(link_down_ray(&links, &[open], eye, eye, None), Some(0));
        // A position cast still claims the same flagged group's face.
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        assert_eq!(
            area_down_ray(&tris, &bounds, &[], &[flagged], eye, None, EXTERIOR),
            Some(0)
        );
    }

    #[test]
    fn a_link_cast_through_a_floor_hole_skips_the_room_below() {
        // Dalaran's fountain: the plaza (exterior) has a hole under the basin, so the cast from
        // the fountain's origin (z 40.1) meets only the sewer ceiling (z 5) of a room whose box
        // tops out at 10. The position cast claims the sewer; the link leaves the object outdoors.
        let plaza = nav(EXTERIOR, [-30.0, -30.0, 39.0], [30.0, 30.0, 60.0], 0, 0);
        let sewer = nav(0, [-30.0, -30.0, 0.0], [30.0, 30.0, 10.0], 0, 0);
        let hole = [[-30.0, 2.0, 40.0], [30.0, 2.0, 40.0], [30.0, 30.0, 40.0]];
        let tris = [vec![hole], quad(5.0, 30.0)];
        let navs = [plaza, sewer];
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        let links = WmoLinkFaces::new(tris.to_vec(), vec![Vec::new(); 2]);
        let feet = [0.0, 0.0, 40.1];
        assert_eq!(
            area_down_ray(&tris, &bounds, &[], &navs, feet, None, EXTERIOR),
            Some(1),
            "the position cast falls through to the sewer"
        );
        assert_eq!(link_down_ray(&links, &navs, feet, feet, None), None);
        // A candle in the sewer stands inside its box and links to it.
        let candle = [0.0, 0.0, 5.1];
        assert_eq!(link_down_ray(&links, &navs, candle, candle, None), Some(1));
        // On the plaza's own face the exterior group wins, box or no box.
        let street = [0.0, 10.0, 40.1];
        assert_eq!(link_down_ray(&links, &navs, street, street, None), None);
    }

    /// A cast that starts within 0.1 yd of any portal's plane crosses it at its start (`0x983062`),
    /// a level one over the start too: for the camera's seed (`0x7af3ee`) and the object link
    /// (`0x7af643`).
    #[test]
    fn a_level_portal_just_over_the_start_is_crossed() {
        let below = nav(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 10.0], 0, 1);
        let above = nav(0, [-5.0, -5.0, 10.0], [5.0, 5.0, 20.0], 1, 1);
        let navs = [below, above];
        let (verts, info) = horizontal_portal(10.0, 5.0);
        let infos = [info];
        let refs = [(1, -1), (0, 1)].map(|(group, side)| WmoPortalRef {
            portal: 0,
            group,
            side,
        });
        let tris = [quad(0.0, 5.0), Vec::new()];
        // No face for the link, so that the portal alone can answer.
        let links = WmoLinkFaces::new(vec![Vec::new(); 2], vec![Vec::new(); 2]);
        let portals = LinkPortals {
            vertices: &verts,
            infos: &infos,
            refs: &refs,
        };
        for (z, crossed) in [(9.95, true), (9.85, false)] {
            let at = [0.0, 0.0, z];
            let seeds = DownRaySeeds {
                in_group: Some(0),
                across: crossed.then_some(1),
            };
            assert_eq!(
                no_terrain(&tris, &navs, &verts, &infos, &refs, at),
                seeds,
                "{z}"
            );
            let link = link_ray(&links, &navs, portals, at, at, false).map(|h| (h.group, h.depth));
            assert_eq!(link, crossed.then_some((0, 0.0)), "{z}");
        }
    }

    /// Gundrak's top landing: the stairwell (group 0) owns the landing face at z 10, level with the
    /// floor-hole portal into the hall (group 1), and its box tops out 0.08 yd above it. A body on the
    /// landing is outside the stairwell's box, and the hall has no face under it: only the portal
    /// leg links it, into the hall on its side of the plane.
    #[test]
    fn a_link_cast_over_a_floor_hole_portal_links_the_room_above() {
        let stair = nav(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 10.08], 0, 1);
        let hall = nav(0, [-20.0, -20.0, 9.99], [20.0, 20.0, 30.0], 1, 1);
        let navs = [stair, hall];
        let links = WmoLinkFaces::new(vec![quad(10.0, 5.0), Vec::new()], vec![Vec::new(); 2]);
        let (pverts, pinfo) = horizontal_portal(10.0, 5.0);
        let infos = [pinfo];
        let refs = [
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            },
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            },
        ];
        let portals = LinkPortals {
            vertices: &pverts,
            infos: &infos,
            refs: &refs,
        };
        let probe = [0.0, 0.0, 10.1];
        let hit = link_ray(&links, &navs, portals, probe, probe, false).map(|h| h.group);
        assert_eq!(hit, Some(1), "the portal leg links the hall");
        assert_eq!(
            link_ray(&links, &navs, LinkPortals::NONE, probe, probe, false),
            None,
            "without it the landing face is refused and the body reads outdoors"
        );
        // Down in the stairwell, under the portal plane, the cast never crosses it: its own floor.
        let links = WmoLinkFaces::new(vec![quad(0.0, 5.0), Vec::new()], vec![Vec::new(); 2]);
        let low = [0.0, 0.0, 5.1];
        let hit = link_ray(&links, &navs, portals, low, low, false).map(|h| h.group);
        assert_eq!(hit, Some(0));
    }

    /// The Utgarde forge fire: it sits on a render-only `DETAIL` coal face (MOPY `0x24`) with nothing
    /// under it, in an interior room. The walking set has no face there; the link set links it.
    #[test]
    fn a_link_takes_a_render_detail_face_the_walking_set_lacks() {
        let room = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 50.0], 0, 0);
        let coals = quad(11.5, 2.0);
        let fire = [0.0, 0.0, 11.5];
        let walking = WmoLinkFaces::new(vec![Vec::new()], vec![Vec::new()]);
        assert_eq!(link_down_ray(&walking, &[room], fire, fire, None), None);
        let links = WmoLinkFaces::new(vec![coals], vec![Vec::new()]);
        assert_eq!(link_down_ray(&links, &[room], fire, fire, None), Some(0));
        // Terrain strictly nearer than the coals still wins the column.
        assert_eq!(
            link_down_ray(&links, &[room], [0.0, 0.0, 12.0], fire, Some(11.8)),
            None
        );
    }

    /// A ground-only `DETAIL` hit counts only when no interior-class face lies under the object,
    /// however near it is (`0x7c2700`).
    #[test]
    fn a_link_prefers_any_interior_class_hit_over_a_nearer_ground_hit() {
        let upper = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 50.0], 0, 0);
        let lower = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 50.0], 0, 0);
        let eye = [0.0, 0.0, 20.0];
        let links = WmoLinkFaces::new(
            vec![Vec::new(), quad(2.0, 5.0)],
            vec![quad(19.0, 5.0), Vec::new()],
        );
        assert_eq!(
            link_down_ray(&links, &[upper, lower], eye, eye, None),
            Some(1)
        );
        let only_ground = WmoLinkFaces::new(vec![Vec::new(); 2], vec![quad(19.0, 5.0), Vec::new()]);
        assert_eq!(
            link_down_ray(&only_ground, &[upper, lower], eye, eye, None),
            Some(0)
        );
    }

    #[test]
    fn area_ray_exterior_and_terrain_race_hold() {
        let ext = nav(EXTERIOR, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        assert_eq!(
            area_ray(&[quad(0.0, 10.0)], &[ext], [0.0, 0.0, 1.0], None),
            None
        );
        let int = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        assert_eq!(
            area_ray(&[quad(0.0, 10.0)], &[int], [0.0, 0.0, 1.0], Some(0.5)),
            None
        );
        assert_eq!(
            area_ray(&[quad(0.0, 10.0)], &[int], [0.0, 0.0, 1.0], Some(0.0)),
            Some(0)
        );
    }

    #[test]
    fn exterior_lit_group_splits_the_two_laws() {
        // A Stormwind street: a `0x40`-only group is indoors on the zone-text law (`0x8` alone)
        // but outdoors on the unit-lighting law (`MOGI & 0x48`).
        let street = nav(EXTERIOR_LIT, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        let tris = [quad(0.0, 10.0)];
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        let eye = [0.0, 0.0, 1.0];
        assert_eq!(
            area_down_ray(&tris, &bounds, &[], &[street], eye, None, EXTERIOR),
            Some(0),
            "zone-text law: indoors"
        );
        assert_eq!(
            area_down_ray(
                &tris,
                &bounds,
                &[],
                &[street],
                eye,
                None,
                EXTERIOR | EXTERIOR_LIT
            ),
            None,
            "lighting law: outdoors"
        );
    }

    #[test]
    fn the_upward_retry_recovers_a_floor_from_beneath_it() {
        // An Onyxia lava trap anchors about 40 yd under its chamber floor (its authored box reaches
        // 98 yd past its geometry): the downward cast finds nothing and the upward retry finds the
        // floor.
        let room = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        let tris = [quad(0.0, 10.0)]; // the chamber floor at z = 0
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        let mask = EXTERIOR | EXTERIOR_LIT;
        let under = [0.0, 0.0, -40.0];
        assert_eq!(
            down_ray_claim(&tris, &bounds, &[], &[room], under, None, mask),
            None,
            "nothing is below an anchor that is itself below the floor"
        );
        let c = up_ray_claim(&tris, &bounds, &[], &[room], under, mask)
            .expect("the floor above claims the column on the retry");
        assert!(!c.outdoor && c.group == 0);
        assert!(
            (c.depth - 40.0).abs() < 1e-6,
            "depth is measured along the cast's own direction, got {}",
            c.depth
        );
        // The retry is still a ray: a face below the probe never claims it.
        assert_eq!(
            up_ray_claim(&tris, &bounds, &[], &[room], [0.0, 0.0, 40.0], mask),
            None
        );
    }

    #[test]
    fn down_ray_claim_distinguishes_deck_from_terrain() {
        // A Booty Bay boardwalk: the claim tells an outdoor-class face from open terrain, which
        // `area_down_ray` collapses.
        let deck = nav(
            EXTERIOR | EXTERIOR_LIT,
            [-10.0, -10.0, 0.0],
            [10.0, 10.0, 10.0],
            0,
            0,
        );
        let tris = [quad(5.0, 10.0)]; // the deck surface, 30-ish yd over terrain at z -25
        let (bounds, _) = benilla_assets::collision_tri_bounds(&tris);
        let mask = EXTERIOR | EXTERIOR_LIT;
        // On the deck, terrain far below: an outdoor claim, depth = probe − face.
        let c = down_ray_claim(
            &tris,
            &bounds,
            &[],
            &[deck],
            [0.0, 0.0, 5.5],
            Some(-25.0),
            mask,
        )
        .expect("the deck face claims the column");
        assert!(c.outdoor && c.group == 0);
        assert!((c.depth - 0.5).abs() < 1e-6);
        // Terrain strictly nearer, over a buried deck: no claim.
        assert_eq!(
            down_ray_claim(
                &tris,
                &bounds,
                &[],
                &[deck],
                [0.0, 0.0, 8.0],
                Some(7.0),
                mask
            ),
            None
        );
        let room = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 10.0], 0, 0);
        let c = down_ray_claim(&tris, &bounds, &[], &[room], [0.0, 0.0, 5.5], None, mask)
            .expect("the room face claims the column");
        assert!(!c.outdoor);
    }

    #[test]
    fn floor_z_at_interpolates_inside_and_rejects_outside() {
        let flat = [[0.0, 0.0, 4.0], [10.0, 0.0, 4.0], [0.0, 10.0, 4.0]];
        assert_eq!(floor_z_at(&flat, 1.0, 1.0), Some(4.0)); // inside the triangle
        assert!(floor_z_at(&flat, 9.0, 9.0).is_none()); // outside (x+y > 10)
        let slope = [[0.0, 0.0, 0.0], [10.0, 0.0, 10.0], [0.0, 10.0, 0.0]];
        assert_eq!(floor_z_at(&slope, 5.0, 0.0), Some(5.0)); // halfway up the ramp
        let vertical = [[0.0, 0.0, 0.0], [0.0, 0.0, 10.0], [10.0, 0.0, 5.0]];
        assert!(floor_z_at(&vertical, 0.0, 0.0).is_none()); // degenerate in XY
    }

    #[test]
    fn terrain_race_drops_a_buried_interior_but_spares_one_under_the_hill() {
        // A mine tunnel with its floor at z=0, its box to z=10.
        let mine = nav(0, [-20.0, -20.0, 0.0], [20.0, 20.0, 10.0], 0, 0);
        let tris = [quad(0.0, 20.0)];
        // A camera 2 yd over the tunnel floor, no terrain: inside.
        assert_eq!(
            down_ray_pick(
                [
                    FaceSet {
                        tris: &tris,
                        grids: &[],
                    },
                    FaceSet {
                        tris: &[],
                        grids: &[],
                    },
                ],
                &[mine],
                &[],
                &[],
                &[],
                [0.0, 0.0, 2.0],
                None
            )
            .in_group,
            Some(0)
        );
        // Hillside terrain at z=8 is above the eye, off the segment: the tunnel stays inside.
        assert_eq!(
            down_ray_pick(
                [
                    FaceSet {
                        tris: &tris,
                        grids: &[],
                    },
                    FaceSet {
                        tris: &[],
                        grids: &[],
                    },
                ],
                &[mine],
                &[],
                &[],
                &[],
                [0.0, 0.0, 2.0],
                Some(8.0)
            )
            .in_group,
            Some(0)
        );
        // A camera 12 yd up over ground at z=8, above the tunnel floor: the terrain wins, outside.
        assert_eq!(
            down_ray_pick(
                [
                    FaceSet {
                        tris: &tris,
                        grids: &[],
                    },
                    FaceSet {
                        tris: &[],
                        grids: &[],
                    },
                ],
                &[mine],
                &[],
                &[],
                &[],
                [0.0, 0.0, 12.0],
                Some(8.0)
            )
            .in_group,
            None
        );
        // Terrain exactly at the WMO floor keeps the WMO (the client's strict `<`).
        assert_eq!(
            down_ray_pick(
                [
                    FaceSet {
                        tris: &tris,
                        grids: &[],
                    },
                    FaceSet {
                        tris: &[],
                        grids: &[],
                    },
                ],
                &[mine],
                &[],
                &[],
                &[],
                [0.0, 0.0, 2.0],
                Some(0.0)
            )
            .in_group,
            Some(0)
        );
        // Terrain just above the floor steals the column.
        assert_eq!(
            down_ray_pick(
                [
                    FaceSet {
                        tris: &tris,
                        grids: &[],
                    },
                    FaceSet {
                        tris: &[],
                        grids: &[],
                    },
                ],
                &[mine],
                &[],
                &[],
                &[],
                [0.0, 0.0, 2.0],
                Some(0.1)
            )
            .in_group,
            None
        );
    }

    /// `down_ray_pick` with the walking set and the DETAIL set, no portals.
    fn both_sets(
        walk: &[Vec<[[f32; 3]; 3]>],
        detail: &[Vec<[[f32; 3]; 3]>],
        nav: &[WmoGroupNav],
        eye: [f32; 3],
        terrain_z: Option<f32>,
    ) -> DownRaySeeds {
        down_ray_pick(
            [
                FaceSet {
                    tris: walk,
                    grids: &benilla_assets::collision_tri_grids(walk),
                },
                FaceSet {
                    tris: detail,
                    grids: &benilla_assets::collision_tri_grids(detail),
                },
            ],
            nav,
            &[],
            &[],
            &[],
            eye,
            terrain_z,
        )
    }

    #[test]
    fn a_detail_floor_names_its_room() {
        // The Deadmines pocket: an interior group floored only with DETAIL faces, which the walking
        // set skips and the room search (`0x7d59b0`, ignore mask 0) does not.
        let pocket = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 12.0], 0, 0);
        let walk: [Vec<[[f32; 3]; 3]>; 1] = [Vec::new()];
        let detail = [quad(0.0, 10.0)];
        let s = both_sets(&walk, &detail, &[pocket], [0.0, 0.0, 2.0], None);
        assert_eq!(s.in_group, Some(0));
        assert_eq!(s.across, None);
        // Terrain above the eye is off the segment.
        assert_eq!(
            both_sets(&walk, &detail, &[pocket], [0.0, 0.0, 2.0], Some(8.0)).in_group,
            Some(0)
        );
    }

    #[test]
    fn a_detail_face_races_the_terrain_and_the_walking_set_like_any_face() {
        let pocket = nav(0, [-10.0, -10.0, 0.0], [10.0, 10.0, 12.0], 0, 0);
        let detail = [quad(0.0, 10.0)];
        let none: [Vec<[[f32; 3]; 3]>; 1] = [Vec::new()];
        // Terrain strictly nearer than the DETAIL floor is open ground: outside.
        assert_eq!(
            both_sets(&none, &detail, &[pocket], [0.0, 0.0, 2.0], Some(1.9)).in_group,
            None
        );
        // A DETAIL floor above the terrain keeps the room: Azjol-Nerub's Brood Pit rim and pit
        // floor over the map's flat ground plane.
        assert_eq!(
            both_sets(&none, &detail, &[pocket], [0.0, 0.0, 2.0], Some(-5.0)).in_group,
            Some(0)
        );
        // The nearest face wins whichever set holds it: the pocket's DETAIL floor over another
        // group's lower walking floor.
        let hall = nav(0, [-30.0, -30.0, -5.0], [30.0, 30.0, 12.0], 0, 0);
        let walk = [Vec::new(), quad(-5.0, 30.0)];
        let det2: [Vec<[[f32; 3]; 3]>; 2] = [quad(0.0, 10.0), Vec::new()];
        assert_eq!(
            both_sets(&walk, &det2, &[pocket, hall], [0.0, 0.0, 2.0], None).in_group,
            Some(0)
        );
        // An EXTERIOR group's DETAIL surface reads as outside, as any exterior winner does.
        let ext = nav(EXTERIOR, [-10.0, -10.0, 0.0], [10.0, 10.0, 12.0], 0, 0);
        assert_eq!(
            both_sets(&none, &detail, &[ext], [0.0, 0.0, 2.0], None).in_group,
            None
        );
    }
}
