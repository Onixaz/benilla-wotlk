//! The ground-decal projector, after the reference's projector chain: the faces of the terrain, of
//! the buildings and of the GameObjects' world models in a box ([`FacetMap::decal_faces`], never a
//! doodad's), clipped to it and emitted as world-space [`EffectVertex`] triangles with planar
//! top-down UVs, so a vertical face smears its texel column as in the reference. They are coplanar
//! with the drawn surface only through the world shaders' `clip_from_world` (`DECAL_WORLD_CLIP`).
//! Collector flags: the ring `0x200122`, the blob shadow `0x220122`, whose `0x20000` adds every
//! liquid surface, of the terrain (`0x7ce960`) and of the buildings (`0x7c94b0`): [`LiquidDecal`].
//!
//! The reference gathers again at every draw (`0x7e35f0`). A cached projection holds while its
//! [`ReceiverStamp`] does, which a model that moves elsewhere leaves alone.
//!
//! A decal with bit 0 of its mode ([`DecalFrame::lifts`]) is also drawn again on the model of each
//! lift in a building that its box meets (`0x7e35f6`, [`FacetMap::decal_lifts`]): the faces of the
//! lift's drawn batches ([`LiftDecalSurface`], `0x829aa0`), whichever way they point.

use benilla_movement::doodad::overlaps;
use benilla_movement::math::Bounds;
use bevy::math::bounding::{Aabb3d, BoundingVolume, IntersectsVolume};
use bevy::math::Vec3A;
use bevy::platform::hash::FixedHasher;
use bevy::prelude::*;
use std::hash::BuildHasher;
use std::sync::Arc;

use crate::particles::buffer::EffectVertex;
use crate::terrain_stream::FacetMap;

/// The faces of a model in its own space, in Bevy coordinates, shared by all that show it.
#[derive(Clone)]
pub struct ModelFaces {
    tris: Arc<[[Vec3; 3]]>,
    bounds: Aabb3d,
}

impl ModelFaces {
    /// `None` for no face.
    pub fn new(tris: Vec<[Vec3; 3]>) -> Option<Self> {
        let bounds = (!tris.is_empty()).then(|| bounds_of(tris.iter().flatten().copied()))?;
        Some(Self {
            tris: tris.into(),
            bounds,
        })
    }

    pub fn tris(&self) -> &[[Vec3; 3]] {
        &self.tris
    }

    /// Whether both are the one list, not lists alike.
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tris, &other.tris)
    }

    /// The world box of the faces posed by `pose`.
    fn posed_bounds(&self, pose: &Transform) -> Aabb3d {
        let to_world = pose.compute_affine();
        bounds_of(corners_of(&self.bounds).map(|v| to_world.transform_point3(v)))
    }

    /// Every face posed by `pose` whose bounds meet `gather`, both in the world: searched in the
    /// model's own space, by the box around the turned gather box.
    fn for_each_posed(&self, pose: &Transform, gather: &Aabb3d, mut f: impl FnMut([Vec3; 3])) {
        let pose = pose.compute_affine();
        let to_local = pose.inverse();
        let local = bounds_of(corners_of(gather).map(|v| to_local.transform_point3(v)));
        if !self.bounds.intersects(&local) {
            return;
        }
        for tri in self.tris.iter() {
            if bounds_of(*tri).intersects(&local) {
                f(tri.map(|p| pose.transform_point3(p)));
            }
        }
    }
}

/// The box round `points`, of which there is one at least.
fn bounds_of(points: impl IntoIterator<Item = Vec3>) -> Aabb3d {
    let (lo, hi) = points
        .into_iter()
        .fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(p), hi.max(p)));
    Aabb3d {
        min: lo.into(),
        max: hi.into(),
    }
}

fn corners_of(b: &Aabb3d) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        let on = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
        Vec3::new(
            on(1, b.min.x, b.max.x),
            on(2, b.min.y, b.max.y),
            on(4, b.min.z, b.max.z),
        )
    })
}

/// The faces that a lift's decal pass draws (`0x829aa0`), model-local, on the root entity of a
/// GameObject of type 11 whose model is an M2, whose `Transform` poses them; `guid` is the one the
/// facet map's lifts are listed by ([`FacetMap::decal_lifts`]). No trace hits it.
#[derive(Component)]
pub struct LiftDecalSurface {
    pub guid: u64,
    pub faces: ModelFaces,
}

/// A decal's projection box around `center` (the owner's feet): a yaw-rotated rectangle, bounds in
/// the rotated frame (`x' = dx·cos − dz·sin`, `z' = dz·cos + dx·sin`), times a vertical slab.
pub struct DecalFrame {
    pub center: Vec3,
    pub sin: f32,
    pub cos: f32,
    pub min_x: f32,
    pub max_x: f32,
    pub min_z: f32,
    pub max_z: f32,
    /// Vertical bounds relative to `center.y` (`min_y` below, `max_y` above).
    pub min_y: f32,
    pub max_y: f32,
    /// Whether the faces that point down take the decal too: bit `0x4` of the mode the reference's
    /// caller passes its projector. Liquid surfaces take one either way ([`LiquidDecal`]).
    pub down_faces: bool,
    /// Whether the lifts in a building take the decal too, on every face of their drawn model: bit
    /// `0x1` of the mode (`0x7e35f6`).
    pub lifts: bool,
}

impl DecalFrame {
    fn is_empty(&self) -> bool {
        self.max_x - self.min_x <= 0.0 || self.max_z - self.min_z <= 0.0
    }

    /// The rect's world corners in x and z, in `(min_x, min_z)`, `(max_x, min_z)`,
    /// `(min_x, max_z)`, `(max_x, max_z)` order: the inverse of [`Self::in_frame`].
    pub(crate) fn corners(&self) -> [Vec2; 4] {
        [
            (self.min_x, self.min_z),
            (self.max_x, self.min_z),
            (self.min_x, self.max_z),
            (self.max_x, self.max_z),
        ]
        .map(|(x, z)| {
            Vec2::new(
                self.center.x + x * self.cos + z * self.sin,
                self.center.z + z * self.cos - x * self.sin,
            )
        })
    }

    /// Whether a face takes the decal by the way it points.
    fn takes(&self, tri: [Vec3; 3]) -> bool {
        self.down_faces || faces_up_or_out(tri)
    }

    /// In-frame horizontal coordinates of a world point (the same −θ rotation the UVs use).
    fn in_frame(&self, p: Vec3) -> (f32, f32) {
        let (dx, dz) = (p.x - self.center.x, p.z - self.center.z);
        (dx * self.cos - dz * self.sin, dz * self.cos + dx * self.sin)
    }

    /// The texture square as the frame rectangle: `u` runs from its right side (`max_x`) to its
    /// left, `v` from its front (`min_z`) to its back, so from above the texture lies mirrored. The
    /// reference turns the box a quarter about the vertical (`0x7e2eb0`), which puts `u` along its
    /// west and `v` along its south, and then by the caller's angle (`0x7e2f05`).
    pub fn rect_uv(&self, x: f32, z: f32) -> [f32; 2] {
        [
            (self.max_x - x) / (self.max_x - self.min_x),
            (z - self.min_z) / (self.max_z - self.min_z),
        ]
    }

    /// The world-axis-aligned box about the rotated one, which its faces are gathered by.
    pub(crate) fn gather_aabb(&self) -> Aabb3d {
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for (x, z) in [
            (self.min_x, self.min_z),
            (self.min_x, self.max_z),
            (self.max_x, self.min_z),
            (self.max_x, self.max_z),
        ] {
            // Inverse of `in_frame`: world offset = R(θ)·(x', z').
            let dx = x * self.cos + z * self.sin;
            let dz = z * self.cos - x * self.sin;
            lo = lo.min(Vec2::new(dx, dz));
            hi = hi.max(Vec2::new(dx, dz));
        }
        Aabb3d {
            min: Vec3A::new(
                self.center.x + lo.x,
                self.center.y + self.min_y,
                self.center.z + lo.y,
            ),
            max: Vec3A::new(
                self.center.x + hi.x,
                self.center.y + self.max_y,
                self.center.z + hi.y,
            ),
        }
    }
}

/// Whether a face does not point down. Without bit `0x4` of its mode (`0x7e3388`, `0x7e3086`) the
/// reference's projector drops the ones that do (`0x7e34bd`-`0x7e34de`, `0x7e31f1`-`0x7e3212`), so a
/// storey's underside shows none of what stands on it. An upright face stays; the tolerance keeps
/// one whose world corners rounded it a hair downwards.
fn faces_up_or_out([a, b, c]: [Vec3; 3]) -> bool {
    let normal = (b - a).cross(c - a);
    normal.y >= -0.01 * normal.length()
}

/// Clip one triangle to the frame and push what is left.
fn emit_tri(
    out: &mut Vec<EffectVertex>,
    tri: [Vec3; 3],
    frame: &DecalFrame,
    alpha: &impl Fn(Vec3) -> f32,
    uv: &impl Fn(f32, f32) -> [f32; 2],
) {
    let (poly, n) = clip_to_frame(tri, frame);
    if n < 3 {
        return;
    }
    let vert = |p: Vec3| {
        let (u, v) = frame.in_frame(p);
        let a = alpha(Vec3::new(u, p.y - frame.center.y, v));
        EffectVertex {
            pos: p.to_array(),
            uv: uv(u, v),
            color: [1.0, 1.0, 1.0, a],
        }
    };
    // Fan-unrolled: the stream is a triangle list with no shared vertices.
    for k in 1..n - 1 {
        out.push(vert(poly[0]));
        out.push(vert(poly[k]));
        out.push(vert(poly[k + 1]));
    }
}

/// The box a patch gathers for a decal that needs `need`: half as large again, and a yard at the
/// least, so a walking unit's small shadow stays in it for a while too.
fn gathered(need: &Aabb3d) -> Aabb3d {
    const MARGIN: f32 = 1.5;
    const SLACK: f32 = 1.0;
    let half = need.half_size();
    Aabb3d::new(
        need.center(),
        (half * MARGIN).max(half + Vec3A::splat(SLACK)),
    )
}

/// The receiving triangles around a decal that grows, slides or spins, gathered over a box larger
/// than it needs, so most frames re-clip without walking the surfaces. It holds no face that points
/// down: the ground effects it serves pass the reference's projector mode 0 or 2 (`0x77f52c`).
#[derive(Default)]
pub struct GroundPatch {
    tris: Vec<[Vec3; 3]>,
    /// The gathered box and the stamp of the receivers it was gathered from.
    covers: Option<(Aabb3d, ReceiverStamp)>,
}

impl GroundPatch {
    /// Gather `need` with the margin unless it is held already; whether it walked.
    pub(crate) fn cover(
        &mut self,
        decals: &WorldDecal,
        receivers: &Receivers,
        need: Aabb3d,
    ) -> bool {
        if !self
            .covers
            .as_ref()
            .is_some_and(|(b, stamp)| b.contains(&need) && *stamp == receivers.stamp_in(b))
        {
            let wide = gathered(&need);
            self.tris.clear();
            decals.for_each_tri(&wide, &mut |tri| {
                if faces_up_or_out(tri) {
                    self.tris.push(tri);
                }
            });
            self.covers = Some((wide, receivers.stamp_in(&wide)));
            return true;
        }
        false
    }

    pub(crate) fn tris(&self) -> &[[Vec3; 3]] {
        &self.tris
    }

    /// [`WorldDecal::project`] through the patch, for a frame that takes no face that points down.
    pub fn project(
        &mut self,
        out: &mut Vec<EffectVertex>,
        decals: &WorldDecal,
        receivers: &Receivers,
        frame: &DecalFrame,
        alpha: impl Fn(Vec3) -> f32,
        uv: impl Fn(f32, f32) -> [f32; 2],
    ) {
        if frame.is_empty() {
            return;
        }
        debug_assert!(!frame.down_faces, "the patch holds none");
        self.cover(decals, receivers, frame.gather_aabb());
        for &tri in &self.tris {
            emit_tri(out, tri, frame, &alpha, &uv);
        }
    }
}

/// The liquid triangles around a decal that moves, kept as [`GroundPatch`] keeps the ground's, but
/// whichever way they face.
#[derive(Default)]
pub struct LiquidPatch {
    tris: Vec<[Vec3; 3]>,
    /// The gathered box and the stamp of the surfaces it was gathered from.
    covers: Option<(Aabb3d, LiquidStamp)>,
}

impl LiquidPatch {
    /// [`LiquidDecal::project`] through the patch, `stamp` being this frame's
    /// [`LiquidDecal::stamp`].
    pub fn project(
        &mut self,
        out: &mut Vec<EffectVertex>,
        liquids: &LiquidDecal,
        stamp: LiquidStamp,
        frame: &DecalFrame,
        alpha: impl Fn(Vec3) -> f32,
        uv: impl Fn(f32, f32) -> [f32; 2],
    ) {
        if frame.is_empty() {
            return;
        }
        let need = frame.gather_aabb();
        if !self
            .covers
            .is_some_and(|(b, held)| held == stamp && b.contains(&need))
        {
            let wide = gathered(&need);
            self.tris.clear();
            liquids.for_each_tri(&wide, &mut |tri| self.tris.push(tri));
            self.covers = Some((wide, stamp));
        }
        for &tri in &self.tris {
            emit_tri(out, tri, frame, &alpha, &uv);
        }
    }
}

/// Sutherland-Hodgman clip of a triangle to the frame's box, in the rotated frame so UVs stay in
/// `[0,1]` and never wrap; edges interpolate in 3D, so the result stays on the triangle's plane.
fn clip_to_frame(tri: [Vec3; 3], frame: &DecalFrame) -> ([Vec3; 9], usize) {
    let rx = |p: Vec3| frame.in_frame(p).0;
    let rz = |p: Vec3| frame.in_frame(p).1;
    // Signed inside-distances for the six half-planes of the box.
    let planes: [&dyn Fn(Vec3) -> f32; 6] = [
        &|p: Vec3| frame.max_x - rx(p),
        &|p: Vec3| rx(p) - frame.min_x,
        &|p: Vec3| frame.max_z - rz(p),
        &|p: Vec3| rz(p) - frame.min_z,
        &|p: Vec3| (frame.center.y + frame.max_y) - p.y,
        &|p: Vec3| p.y - (frame.center.y + frame.min_y),
    ];
    // A convex clip adds at most one vertex per plane, so 3 + 6 = 9 bounds both stack buffers.
    let mut poly = [Vec3::ZERO; 9];
    poly[..3].copy_from_slice(&tri);
    // Most triangles lie wholly inside the box, or wholly past one plane of it.
    let at = tri.map(|p| {
        let (x, z) = frame.in_frame(p);
        Vec3::new(x, p.y, z)
    });
    let lo = Vec3::new(frame.min_x, frame.center.y + frame.min_y, frame.min_z);
    let hi = Vec3::new(frame.max_x, frame.center.y + frame.max_y, frame.max_z);
    let (tri_lo, tri_hi) = (at[0].min(at[1]).min(at[2]), at[0].max(at[1]).max(at[2]));
    if tri_hi.cmplt(lo).any() || tri_lo.cmpgt(hi).any() {
        return (poly, 0);
    }
    if tri_lo.cmpge(lo).all() && tri_hi.cmple(hi).all() {
        return (poly, 3);
    }
    let mut next = [Vec3::ZERO; 9];
    let mut len = 3;
    for dist in planes {
        let mut out = 0;
        for i in 0..len {
            let (a, b) = (poly[i], poly[(i + 1) % len]);
            let (da, db) = (dist(a), dist(b));
            if da >= 0.0 {
                next[out] = a;
                out += 1;
            }
            // The edge crosses the plane: emit the intersection point.
            if (da >= 0.0) != (db >= 0.0) {
                next[out] = a + (b - a) * (da / (da - db));
                out += 1;
            }
        }
        std::mem::swap(&mut poly, &mut next);
        len = out;
        if len < 3 {
            return (poly, len);
        }
    }
    (poly, len)
}

/// A lift's drawn model as a decal's receiver, posed by its root's `Transform`. The listing alone
/// says whether it takes one (`0x7a2aa0` reads no hidden flag).
type LiftReceiver = (Entity, Ref<'static, LiftDecalSurface>, &'static Transform);

/// Projects decals onto the world's receiving surfaces, for every lane that draws flat on the
/// ground. The GameObjects' world models are among them: the reference's collector walks every
/// loaded world model, whoever placed it (`0x7a6997`), and skips a hidden one (`0x7a6a11`).
#[derive(bevy::ecs::system::SystemParam)]
pub struct WorldDecal<'w, 's> {
    // A lift is a GameObject's own entity, never an emitter, a draw or a strip the effect sims
    // write: the filter says so to the schedule.
    lifts: Query<'w, 's, LiftReceiver, crate::particles::NoEffect>,
    /// The ground, and which lifts are in a building; none without a map.
    map: Option<Res<'w, FacetMap>>,
}

impl WorldDecal<'_, '_> {
    /// Project a decal over the receiving surfaces into `out` as world-space, fan-unrolled white
    /// triangles, alpha from `alpha(x', y_rel, z')` and UVs from `uv(x', z')`. `false` when none is
    /// in its box: the caller hides the decal, the reference's no-ground gate (it skips the whole
    /// draw).
    pub fn project(
        &self,
        out: &mut Vec<EffectVertex>,
        frame: &DecalFrame,
        alpha: impl Fn(Vec3) -> f32,
        uv: impl Fn(f32, f32) -> [f32; 2],
    ) -> bool {
        if frame.is_empty() {
            return false;
        }
        let start = out.len();
        let gather = frame.gather_aabb();
        self.for_each_tri(&gather, &mut |tri| {
            if frame.takes(tri) {
                emit_tri(out, tri, frame, &alpha, &uv);
            }
        });
        if frame.lifts {
            // Once for each time the walk lists it, every face of it (`0x7e3d20`-`0x7e3e11`).
            for (_, surface, pose) in self.listed_lifts(&gather) {
                surface.faces.for_each_posed(pose, &gather, |tri| {
                    emit_tri(out, tri, frame, &alpha, &uv);
                });
            }
        }
        out.len() > start
    }

    /// The lifts the map lists in a box, each as often as it is listed, whose faces are here.
    fn listed_lifts(
        &self,
        gather: &Aabb3d,
    ) -> impl Iterator<Item = (Entity, Ref<'_, LiftDecalSurface>, &Transform)> {
        let listed = self
            .map
            .as_ref()
            .filter(|_| !self.lifts.is_empty())
            .map(|map| map.decal_lifts(&wow_bounds(gather)))
            .unwrap_or_default();
        listed.into_iter().filter_map(move |guid| {
            self.lifts
                .iter()
                .find(|(_, surface, _)| surface.guid == guid)
        })
    }

    /// Every receiving triangle that reaches into `gather`.
    fn for_each_tri(&self, gather: &Aabb3d, f: &mut dyn FnMut([Vec3; 3])) {
        if let Some(map) = &self.map {
            map.decal_faces(&wow_bounds(gather), false, f);
        }
    }

    /// The receivers as they stand, to stamp this frame's decals by.
    pub fn receivers(&self) -> Receivers<'_> {
        let map = self.map.as_deref();
        Receivers {
            ground: map.map_or(0, FacetMap::ground_revision),
            objects: map
                .into_iter()
                .flat_map(FacetMap::decal_objects)
                .map(|o| (o.bounds, o.version))
                .collect(),
            decals: self,
        }
    }

    /// The versions of the lifts whose model's box meets `gather`, summed.
    fn lift_versions(&self, gather: &Aabb3d) -> u64 {
        let versions = self.lifts.iter().filter_map(|(entity, surface, pose)| {
            let bounds = surface.faces.posed_bounds(pose);
            // The map is walked for the lifts in the box alone.
            if !bounds.intersects(gather) {
                return None;
            }
            // Where it is listed as well as where it stands: the map links it again as it moves,
            // and as the buildings about it come and go.
            let listed = self
                .map
                .as_ref()
                .map(|map| map.decal_lifts(&wow_bounds(&bounds)));
            let pose = [
                pose.translation.extend(0.0),
                pose.rotation.into(),
                pose.scale.extend(0.0),
            ]
            .map(|v| v.to_array().map(f32::to_bits));
            Some(FixedHasher.hash_one((entity, surface.last_changed().get(), pose, listed)))
        });
        versions.fold(0, u64::wrapping_add)
    }
}

/// A Bevy-space box as the map's, in WoW coordinates.
fn wow_bounds(b: &Aabb3d) -> Bounds {
    use benilla_assets::coords::bevy_to_wow;
    use benilla_movement::math::Vec3 as WowVec3;
    let [a, c] = [b.min, b.max].map(|p| bevy_to_wow(p.into()));
    let lo = WowVec3::new(a[0].min(c[0]), a[1].min(c[1]), a[2].min(c[2]));
    let hi = WowVec3::new(a[0].max(c[0]), a[1].max(c[1]), a[2].max(c[2]));
    Bounds::new(lo, hi)
}

/// What [`WorldDecal`] projects onto in one frame: the map's ground, and the box and version of each
/// GameObject's world model shown. The lifts are looked up by the stamp of a decal that lands on
/// them, as most decals (the blob shadows, the ground effects) don't.
pub struct Receivers<'a> {
    ground: u64,
    objects: Vec<(Bounds, u64)>,
    decals: &'a WorldDecal<'a, 'a>,
}

/// The receivers a projection was made from, for its cache key. It changes when a tile of the map
/// streams in or out, and when a GameObject's world model in the decal's box arrives, moves,
/// hides or leaves.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverStamp {
    ground: u64,
    objects: u64,
}

impl Receivers<'_> {
    /// The stamp of a decal projected through `frame`, the lifts in its box with it for one that
    /// lands on them.
    pub fn stamp(&self, frame: &DecalFrame) -> ReceiverStamp {
        let gather = frame.gather_aabb();
        let mut stamp = self.stamp_in(&gather);
        if frame.lifts {
            let lifts = self.decals.lift_versions(&gather);
            stamp.objects = stamp.objects.wrapping_add(lifts);
        }
        stamp
    }

    /// The stamp of what is gathered in a box.
    fn stamp_in(&self, gather: &Aabb3d) -> ReceiverStamp {
        let gather = wow_bounds(gather);
        self.stamp_where(|bounds| overlaps(&gather, bounds))
    }

    /// The stamp of every receiver but the lifts: while it holds, the stamp of every decal that
    /// does not land on them does.
    pub fn stamp_all(&self) -> ReceiverStamp {
        self.stamp_where(|_| true)
    }

    fn stamp_where(&self, reaches: impl Fn(&Bounds) -> bool) -> ReceiverStamp {
        let reached = self.objects.iter().filter(|(bounds, _)| reaches(bounds));
        ReceiverStamp {
            ground: self.ground,
            // A sum, as the query's order is no part of the answer.
            objects: reached.fold(0, |sum, (_, version)| sum.wrapping_add(*version)),
        }
    }
}

/// Projects decals onto the liquid surfaces, which the blob shadow lands on beside the ground,
/// whichever way their faces point.
#[derive(bevy::ecs::system::SystemParam)]
pub struct LiquidDecal<'w> {
    map: Option<Res<'w, FacetMap>>,
}

/// The liquid surfaces a projection was made from, for its cache key. It changes when a tile of the
/// map streams in or out, and when a GameObject's world model carries its pool along.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LiquidStamp {
    ground: u64,
    objects: u64,
}

impl LiquidDecal<'_> {
    /// [`WorldDecal::project`] over the liquid surfaces' wet cells, added to `out`; `false` when
    /// none is in the box.
    pub fn project(
        &self,
        out: &mut Vec<EffectVertex>,
        frame: &DecalFrame,
        alpha: impl Fn(Vec3) -> f32,
        uv: impl Fn(f32, f32) -> [f32; 2],
    ) -> bool {
        if frame.is_empty() {
            return false;
        }
        let start = out.len();
        self.for_each_tri(&frame.gather_aabb(), &mut |tri| {
            emit_tri(out, tri, frame, &alpha, &uv);
        });
        out.len() > start
    }

    /// Every liquid triangle that reaches into `gather`.
    fn for_each_tri(&self, gather: &Aabb3d, f: &mut dyn FnMut([Vec3; 3])) {
        if let Some(map) = &self.map {
            map.decal_faces(&wow_bounds(gather), true, f);
        }
    }

    /// The surfaces as they stand, to stamp this frame's decals by.
    pub fn stamp(&self) -> LiquidStamp {
        self.map.as_ref().map_or_else(default, |map| LiquidStamp {
            ground: map.ground_revision(),
            // A sum, as the order the map holds them in is no part of the answer.
            objects: map
                .decal_objects()
                .filter(|o| o.wet)
                .fold(0, |sum, o| sum.wrapping_add(o.version)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::{RunSystemOnce, SystemState};

    /// The guids of the game objects that the tests stand in the map.
    const NEAR: u64 = 1;
    const SHIP: u64 = 2;

    /// A world whose map holds these faces.
    fn world_of(faces: &[[Vec3; 3]]) -> World {
        let mut map = FacetMap::default();
        map.add_faces(faces, 0x20);
        let mut world = World::new();
        world.insert_resource(map);
        world
    }

    fn map(world: &mut World) -> Mut<'_, FacetMap> {
        world.resource_mut::<FacetMap>()
    }

    /// An axis-aligned 2×2×2 box around the origin, so in-frame coordinates are world `(x, z)`.
    fn frame() -> DecalFrame {
        DecalFrame {
            center: Vec3::ZERO,
            sin: 0.0,
            cos: 1.0,
            min_x: -1.0,
            max_x: 1.0,
            min_z: -1.0,
            max_z: 1.0,
            min_y: -1.0,
            max_y: 1.0,
            down_faces: false,
            lifts: false,
        }
    }

    /// The texture's left edge lies on the box's right side and its top on the box's front, in a box
    /// that is neither square nor centred, and turned (`0x7e2d60`).
    #[test]
    fn the_texture_lies_mirrored_from_above() {
        // North is -z and west is -x: the box reaches 1 west, 3 east, 2 north and 4 south.
        let mut frame = DecalFrame {
            max_x: 3.0,
            min_z: -2.0,
            max_z: 4.0,
            ..frame()
        };
        let uv = |frame: &DecalFrame, x: f32, z: f32| {
            let (x, z) = frame.in_frame(Vec3::new(x, 0.0, z));
            frame.rect_uv(x, z).map(|c| (c * 1e4).round() / 1e4)
        };
        assert_eq!(uv(&frame, -1.0, -2.0), [1.0, 0.0], "north-west");
        assert_eq!(uv(&frame, 3.0, -2.0), [0.0, 0.0], "north-east");
        assert_eq!(uv(&frame, -1.0, 4.0), [1.0, 1.0], "south-west");
        assert_eq!(uv(&frame, 3.0, 4.0), [0.0, 1.0], "south-east");
        assert_eq!(uv(&frame, 0.0, -0.5), [0.75, 0.25], "inside");
        // A quarter turn to the left: the front is west and the left side south.
        (frame.sin, frame.cos) = (1.0, 0.0);
        assert_eq!(uv(&frame, -2.0, 1.0), [1.0, 0.0], "front, left");
        assert_eq!(uv(&frame, -2.0, -3.0), [0.0, 0.0], "front, right");
        assert_eq!(uv(&frame, 4.0, 1.0), [1.0, 1.0], "back, left");
    }

    #[test]
    fn a_triangle_inside_the_box_passes_through_unchanged() {
        let tri = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.5, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 0.5),
        ];
        let (poly, n) = clip_to_frame(tri, &frame());
        assert_eq!(n, 3);
        // Same vertices, same order: the caller's fan rides it.
        assert_eq!(&poly[..3], &tri);
    }

    #[test]
    fn a_half_clipped_triangle_emits_the_hand_computed_polygon() {
        // Crosses only the `max_x` plane; every value below is exact in f32.
        let tri = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 0.5),
        ];
        let (poly, n) = clip_to_frame(tri, &frame());
        assert_eq!(n, 4);
        // Each surviving vertex first, then its edge's crossing point.
        assert_eq!(
            &poly[..4],
            &[
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.25),
                Vec3::new(0.0, 0.0, 0.5),
            ]
        );
    }

    /// A growing, turning decal through its kept patch covers what a fresh walk does each step, and
    /// a change of the ground gathers again.
    #[test]
    fn a_kept_patch_projects_what_a_fresh_walk_does() {
        // A bumpy 40 × 40 grid of 1 yd cells.
        let height = |x: i32, z: i32| ((x * 7 + z * 13) % 5) as f32 * 0.2;
        let at = |x: i32, z: i32| Vec3::new(x as f32, height(x, z), z as f32);
        let mut faces = Vec::new();
        for z in -20..20 {
            for x in -20..20 {
                let [a, b, c, d] = [at(x, z), at(x, z + 1), at(x + 1, z), at(x + 1, z + 1)];
                faces.extend([[a, b, c], [c, b, d]]);
            }
        }
        let mut world = world_of(&faces);
        let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
        let decals = state.get(&world);
        let receivers = decals.receivers();
        let mut patch = GroundPatch::default();
        let mut gathers = 0;
        for step in 1..=60 {
            let half = 1.0 + step as f32 * 0.1;
            let (sin, cos) = (step as f32 * 0.05).sin_cos();
            let frame = DecalFrame {
                center: Vec3::new(1.3, 0.4, -2.1),
                sin,
                cos,
                min_x: -half,
                max_x: half,
                min_z: -half,
                max_z: half,
                min_y: -2.0 * half,
                max_y: 2.0 * half,
                down_faces: false,
                lifts: false,
            };
            let before = patch.covers.map(|(b, _)| b);
            let (mut kept, mut fresh) = (Vec::new(), Vec::new());
            let height = |p: Vec3| p.y;
            patch.project(&mut kept, &decals, &receivers, &frame, height, |x, z| {
                [x, z]
            });
            decals.project(&mut fresh, &frame, height, |x, z| [x, z]);
            gathers += usize::from(before != patch.covers.map(|(b, _)| b));
            // The walk's order follows the gathered box, so the triangles compare as a set.
            let sorted = |v: &[EffectVertex]| {
                let mut tris: Vec<Vec<u32>> = v
                    .chunks(3)
                    .map(|t| bytemuck::cast_slice::<_, u32>(t).to_vec())
                    .collect();
                tris.sort_unstable();
                tris
            };
            assert!(!fresh.is_empty());
            assert_eq!(sorted(&kept), sorted(&fresh), "step {step}");
        }
        assert!(gathers < 15, "{gathers} walks in 60 steps");
        let need = frame().gather_aabb();
        assert!(!patch.cover(&decals, &receivers, need), "held");
        map(&mut world).add_faces(&[[Vec3::ZERO, Vec3::Z, Vec3::X]], 0x20);
        let decals = state.get(&world);
        assert!(patch.cover(&decals, &decals.receivers(), need));
    }

    /// A kept patch takes the deck that a GameObject's world model puts in it, gathers again when
    /// that moves, and holds while a ship sails elsewhere.
    #[test]
    fn a_kept_patch_follows_a_deck_in_it() {
        let put = |world: &mut World, guid: u64, x: f32, y: f32, shown: bool| {
            map(world).put_deck(guid, 20.0, Transform::from_xyz(x, y, 0.0), shown);
        };
        let mut world = world_of(&[]);
        put(&mut world, NEAR, 0.0, 0.5, true);
        put(&mut world, SHIP, 300.0, 0.5, true);
        let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
        let mut patch = GroundPatch::default();
        // Whether it walked, and the height of what it holds.
        let mut cover = |world: &World| {
            let decals = state.get(world);
            let walked = patch.cover(&decals, &decals.receivers(), frame().gather_aabb());
            (walked, patch.tris().first().map(|t| t[0].y))
        };
        assert_eq!(cover(&world), (true, Some(0.5)));
        put(&mut world, SHIP, 200.0, 0.5, true);
        assert_eq!(cover(&world), (false, Some(0.5)), "the ship elsewhere");
        put(&mut world, NEAR, 0.0, 0.25, true);
        assert_eq!(cover(&world), (true, Some(0.25)), "moved");
        put(&mut world, NEAR, 0.0, 0.25, false);
        assert_eq!(cover(&world), (true, None), "hidden");
    }

    /// A pool takes the liquid decal where it lies in the world, turned and moved with its building,
    /// and a pool out of the box takes none.
    #[test]
    fn a_buildings_pool_takes_a_liquid_decal_where_it_lies() {
        let pool = |pose: Transform| {
            let mut world = world_of(&[]);
            map(&mut world).put_pool(NEAR, 1, pose);
            let mut state: SystemState<LiquidDecal> = SystemState::new(&mut world);
            let mut out = Vec::new();
            let hit = state
                .get(&world)
                .project(&mut out, &frame(), |_| 1.0, |x, z| [x, z]);
            assert_eq!(hit, !out.is_empty());
            out
        };
        assert!(
            pool(Transform::from_xyz(5.0, 0.25, 0.0)).is_empty(),
            "five yards off"
        );
        // A quarter of a tile's turn leaves the box in reach of its corner alone.
        let turned = |x: f32| {
            Transform::from_xyz(x, 0.25, 0.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_4))
        };
        assert!(
            pool(Transform::from_xyz(3.5, 0.25, 0.0)).is_empty(),
            "unturned"
        );
        let out = pool(turned(3.5));
        assert!(!out.is_empty(), "under the decal");
        assert!(out.iter().all(|v| (v.pos[1] - 0.25).abs() < 1e-5));
    }

    /// A kept liquid patch projects what a fresh walk does as the decal wades through it, and
    /// gathers again when a surface streams in, is exchanged for another or moves, but not as a deck
    /// without water passes.
    #[test]
    fn a_kept_liquid_patch_projects_what_a_fresh_walk_does() {
        // Pools a tile wide in a row along x, each at its own height.
        const TILE: f32 = 100.0 / 24.0;
        let water = |i: i32| Vec3::new(i as f32 * TILE, (i % 3) as f32 * 0.1, 0.0);
        let mut world = world_of(&[]);
        for i in -5..5 {
            map(&mut world).add_water(water(i), 1);
        }
        let mut state: SystemState<LiquidDecal> = SystemState::new(&mut world);
        let mut patch = LiquidPatch::default();
        let mut gathers = 0;
        let sorted = |v: &[EffectVertex]| {
            let mut tris: Vec<Vec<u32>> = v
                .chunks(3)
                .map(|t| bytemuck::cast_slice::<_, u32>(t).to_vec())
                .collect();
            tris.sort_unstable();
            tris
        };
        let mut step = |world: &World, x: f32| {
            let liquids = state.get(world);
            let frame = DecalFrame {
                center: Vec3::new(x, 0.0, 0.0),
                ..frame()
            };
            let before = patch.covers.map(|(b, _)| b);
            let (mut kept, mut fresh) = (Vec::new(), Vec::new());
            let stamp = liquids.stamp();
            patch.project(&mut kept, &liquids, stamp, &frame, |_| 1.0, |x, z| [x, z]);
            liquids.project(&mut fresh, &frame, |_| 1.0, |x, z| [x, z]);
            gathers += usize::from(before != patch.covers.map(|(b, _)| b));
            assert_eq!(sorted(&kept), sorted(&fresh), "at {x}");
            fresh.len()
        };
        for i in 0..100 {
            assert!(step(&world, i as f32 * 0.05) > 0);
        }
        // Past the last pool: dry until another streams in under the still decal.
        assert_eq!(step(&world, 21.0), 0);
        map(&mut world).put_pool(NEAR, 1, Transform::from_translation(water(5)));
        assert!(step(&world, 21.0) > 0);
        // One leaves as another arrives elsewhere, so there are as many as before.
        map(&mut world).take_object(NEAR);
        map(&mut world).put_pool(SHIP, 1, Transform::from_translation(water(40)));
        assert_eq!(step(&world, 21.0), 0);
        // One carried in under the still decal.
        map(&mut world).put_pool(SHIP, 1, Transform::from_translation(water(5)));
        assert!(step(&world, 21.0) > 0);
        assert!(gathers < 12, "{gathers} walks in 104 steps");
        let mut state: SystemState<LiquidDecal> = SystemState::new(&mut world);
        let held = state.get(&world).stamp();
        map(&mut world).put_deck(NEAR, 20.0, Transform::default(), true);
        assert_eq!(state.get(&world).stamp(), held, "a deck without water");
    }

    /// A box too wide to ask at once gives each face in it once, those astride its parts too.
    #[test]
    fn a_wide_box_gives_each_face_once() {
        let mut faces = Vec::new();
        for z in -12..12 {
            for x in -12..12 {
                let at = |x: i32, z: i32| Vec3::new(x as f32 * 3.0, 0.0, z as f32 * 3.0);
                faces.push([at(x, z), at(x, z + 1), at(x + 1, z)]);
            }
        }
        let mut world = world_of(&faces);
        // Turned, so the building's own box about a part takes in more than the part.
        let pose = Transform::from_xyz(0.0, 1.0, 0.0).with_rotation(Quat::from_rotation_y(0.6));
        map(&mut world).put_deck(NEAR, 30.0, pose, true);
        let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
        let mut got = Vec::new();
        let wide = Aabb3d::new(Vec3::ZERO, Vec3::new(40.0, 5.0, 40.0));
        state
            .get(&world)
            .for_each_tri(&wide, &mut |tri| got.push(tri));
        let ground = got.iter().filter(|t| t[0].y == 0.0).count();
        assert_eq!((ground, got.len()), (faces.len(), faces.len() + 2));
    }

    /// A storey takes a decal on its floor and its wall, and on its underside only from a caller
    /// that keeps the faces that point down (`0x7e3388`), which a kept patch never does.
    #[test]
    fn a_face_that_points_down_takes_only_a_decal_that_keeps_it() {
        let (a, b, c) = (
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 0.5),
            Vec3::new(0.5, 0.0, 0.0),
        );
        let up = Vec3::new(0.0, 0.5, 0.0);
        // By a decal that drops them, by one that keeps them, and through a patch.
        let taken = |tri: [Vec3; 3]| {
            let mut world = world_of(&[tri]);
            let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
            let decals = state.get(&world);
            let [drops, keeps] = [false, true].map(|down_faces| {
                let frame = DecalFrame {
                    down_faces,
                    ..frame()
                };
                let mut out = Vec::new();
                decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z])
            });
            let mut out = Vec::new();
            let mut patch = GroundPatch::default();
            let receivers = decals.receivers();
            patch.project(
                &mut out,
                &decals,
                &receivers,
                &frame(),
                |_| 1.0,
                |x, z| [x, z],
            );
            [drops, keeps, !out.is_empty()]
        };
        assert_eq!(taken([a, b, c]), [true; 3], "a floor");
        assert_eq!(taken([a, c, b]), [false, true, false], "its underside");
        for wall in [[a, b, up], [a, up, b]] {
            assert_eq!(taken(wall), [true; 3], "a wall, either way");
        }
    }

    /// A building of one outdoor group at the WoW origin, 18 yards wide and 9 high, as the map
    /// holds a GameObject's world model, `copies` times over in one place.
    fn building(copies: u8) -> crate::terrain_stream::FacetMap {
        building_of(copies, true)
    }

    /// [`building`], solid or not.
    fn building_of(copies: u8, solid: bool) -> crate::terrain_stream::FacetMap {
        use crate::terrain_stream::{FacetMap, FacetModels, FacetWmoObject};
        use benilla_assets::WmoModel;
        use benilla_movement::math::{Bounds, Matrix, Vec3 as WowVec3};
        use benilla_movement::{doodad, wmo};
        use std::sync::Arc;
        struct Root(WmoModel);
        impl FacetModels for Root {
            fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
                None
            }
            fn wmo(&self, _: &str) -> Option<&WmoModel> {
                Some(&self.0)
            }
        }
        let bounds = Bounds::new(WowVec3::new(-9.0, -9.0, 0.0), WowVec3::new(9.0, 9.0, 9.0));
        let root = Root(WmoModel {
            movement: Some(Arc::new(wmo::Model {
                bounds,
                group_bounds: vec![bounds],
                group_flags: vec![0x8],
                ground_types: vec![0],
                blended: Vec::new(),
                portals: Default::default(),
                loaded: true,
                groups: vec![Some(Arc::new(wmo::Group::default()))],
            })),
            ..Default::default()
        });
        let mut matrix = Matrix::default();
        for i in 0..4 {
            matrix.rows[i][i] = 1.0;
        }
        let defs: Vec<FacetWmoObject> = (0..copies)
            .map(|part| FacetWmoObject {
                guid: 1,
                part,
                model: "building.wmo".into(),
                matrix,
                id: 0,
                hidden: false,
                solid,
                moved: false,
            })
            .collect();
        let mut map = FacetMap::new(false, |_, _| false);
        map.set_wmo_objects(&defs, &root);
        map
    }

    /// M2 game objects of `go_type` with these guids at WoW `at`, placed as a doodad of their own
    /// when `doodad`, each a model 4 yards wide and 1 high.
    fn place(map: &mut crate::terrain_stream::FacetMap, objects: &[(u64, u32, bool, [f32; 3])]) {
        use crate::terrain_stream::FacetObject;
        use benilla_movement::doodad;
        use benilla_movement::math::{Bounds, Vec3 as WowVec3};
        use std::sync::Arc;
        let model = Arc::new(doodad::Model {
            bounds: Bounds::new(WowVec3::new(-2.0, -2.0, 0.0), WowVec3::new(2.0, 2.0, 1.0)),
            ..Default::default()
        });
        let list: Vec<FacetObject> = objects
            .iter()
            .map(|&(guid, go_type, doodad, position)| FacetObject {
                guid,
                model: "lift.m2".into(),
                position,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                go_type,
                id: guid,
                solid: false,
                doodad,
                room: None,
            })
            .collect();
        map.set_objects(&list, &|_| Some(model.clone()));
    }

    /// The lifts that a box about WoW `at` lists.
    fn listed(map: &crate::terrain_stream::FacetMap, at: [f32; 3]) -> Vec<u64> {
        use benilla_movement::math::{Bounds, Vec3 as WowVec3};
        let [x, y, z] = at;
        map.decal_lifts(&Bounds::new(
            WowVec3::new(x - 1.0, y - 1.0, z),
            WowVec3::new(x + 1.0, y + 1.0, z + 2.0),
        ))
    }

    /// Only a lift's own M2 in a building is listed for the decals (`0x7a2aa0`): not a chest, nor a
    /// trapdoor's own M2, nor a lift outside every building; one in two groups is listed twice, and
    /// no more than ten are.
    #[test]
    fn the_map_lists_the_lifts_in_its_buildings_alone() {
        let at = [2.0, 1.0, 0.0];
        let mut map = building(1);
        place(
            &mut map,
            &[(7, 11, true, at), (8, 3, false, at), (9, 35, true, at)],
        );
        assert_eq!(listed(&map, at), [7]);
        let mut open = building_of(1, false);
        place(&mut open, &[(7, 11, true, at)]);
        assert!(
            listed(&open, at).is_empty(),
            "in a building that is not solid"
        );
        let away = [100.0, 1.0, 0.0];
        place(&mut map, &[(7, 11, true, away)]);
        assert!(listed(&map, away).is_empty(), "outside every building");
        assert!(listed(&map, at).is_empty(), "gone from it");

        let mut map = building(2);
        place(&mut map, &[(7, 11, true, at)]);
        assert_eq!(listed(&map, at), [7, 7], "in two groups");
        let many: Vec<(u64, u32, bool, [f32; 3])> = (1..=12).map(|g| (g, 11, true, at)).collect();
        let mut map = building(1);
        place(&mut map, &many);
        assert_eq!(
            listed(&map, at),
            (1..=10).collect::<Vec<u64>>(),
            "ten at most"
        );
    }

    /// A lift whose model is not read yet is not listed (doodad flag `0x80`, `0x7a2aa0`), neither
    /// while the map links it unread nor before the map has placed it.
    #[test]
    fn the_map_lists_no_lift_whose_model_is_not_read() {
        let at = [2.0, 1.0, 0.0];
        let mut map = building(1);
        place(&mut map, &[(7, 11, true, at)]);
        assert_eq!(listed(&map, at), [7], "read");
        map.unread_building_doodads();
        assert!(listed(&map, at).is_empty(), "linked, not read");

        use crate::terrain_stream::FacetObject;
        let mut map = building(1);
        let lift = FacetObject {
            guid: 7,
            model: "lift.m2".into(),
            position: at,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            go_type: 11,
            id: 7,
            solid: false,
            doodad: true,
            room: None,
        };
        map.set_objects(&[lift], &|_| None);
        assert!(listed(&map, at).is_empty(), "not placed yet");
    }

    /// A ring, a reticle or a vehicle's aim (bit 0 of the mode) lands on a lift in a building, on
    /// every face of its model, as often as the map lists it, and a decal without that bit does
    /// not; one outside every building takes none.
    #[test]
    fn a_decal_with_bit_0_lands_on_a_lift_in_a_building() {
        let at = [2.0, 1.0, 0.0];
        let feet = benilla_assets::coords::wow_to_bevy(at) + Vec3::Y;
        // Model-local, a 2 yd square 1 up whose face points down, which only the lift pass keeps.
        let faces = ModelFaces::new(vec![[
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(1.0, 1.0, -1.0),
            Vec3::new(1.0, 1.0, 1.0),
        ]])
        .unwrap();
        let projected = |map: crate::terrain_stream::FacetMap, lifts: bool| {
            let mut world = World::new();
            world.insert_resource(map);
            world.spawn((
                LiftDecalSurface {
                    guid: 7,
                    faces: faces.clone(),
                },
                Transform::from_translation(benilla_assets::coords::wow_to_bevy(at)),
            ));
            world
                .run_system_once(move |decals: WorldDecal| {
                    let frame = DecalFrame {
                        center: feet,
                        lifts,
                        ..frame()
                    };
                    let mut out = Vec::new();
                    let hit = decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z]);
                    assert_eq!(hit, !out.is_empty());
                    assert!(out.iter().all(|v| (v.pos[1] - feet.y).abs() < 1e-4));
                    // The stamp follows the lift with the bit alone.
                    let stamps = decals.receivers().stamp(&frame)
                        == decals.receivers().stamp(&DecalFrame {
                            lifts: false,
                            ..frame
                        });
                    (out.len(), stamps)
                })
                .unwrap()
        };
        let mut map = building(1);
        place(&mut map, &[(7, 11, true, at)]);
        let (once, same) = projected(map, true);
        assert_eq!(once, 3, "the lift's one face");
        assert!(!same, "the lift in the stamp");
        let mut map = building(1);
        place(&mut map, &[(7, 11, true, at)]);
        assert_eq!(projected(map, false).0, 0, "no bit 0");
        let mut map = building(2);
        place(&mut map, &[(7, 11, true, at)]);
        assert_eq!(projected(map, true).0, 6, "listed twice");
        let mut map = building(1);
        place(&mut map, &[(7, 11, true, [100.0, 1.0, 0.0])]);
        assert_eq!(projected(map, true).0, 0, "the map has it outside");
    }

    /// The stamp with every lift looked up, whether the decal lands on lifts and reaches one or not.
    fn stamp_by_every_lift(decals: &WorldDecal, frame: &DecalFrame) -> ReceiverStamp {
        let gather = frame.gather_aabb();
        let mut stamp = decals.receivers().stamp_in(&gather);
        for (entity, surface, pose) in decals.lifts.iter() {
            let bounds = surface.faces.posed_bounds(pose);
            let listed = decals
                .map
                .as_ref()
                .map(|map| map.decal_lifts(&wow_bounds(&bounds)));
            let pose = [
                pose.translation.extend(0.0),
                pose.rotation.into(),
                pose.scale.extend(0.0),
            ]
            .map(|v| v.to_array().map(f32::to_bits));
            let version =
                FixedHasher.hash_one((entity, surface.last_changed().get(), pose, listed));
            if frame.lifts && bounds.intersects(&gather) {
                stamp.objects = stamp.objects.wrapping_add(version);
            }
        }
        stamp
    }

    /// What `f` answers, and how often it walked the map for its lifts.
    fn walks<T>(f: impl FnOnce() -> T) -> (T, usize) {
        let before = FacetMap::decal_lift_walks();
        let out = f();
        (out, FacetMap::decal_lift_walks() - before)
    }

    /// The map is walked for the lifts only by a decal that lands on them, once for each lift whose
    /// model its box meets, and not to project in a world without one; the stamp is what looking up
    /// every lift for every decal gives.
    #[test]
    fn the_lifts_are_looked_up_only_for_a_decal_that_reaches_one() {
        use benilla_assets::coords::wow_to_bevy;
        // Two in the building, each listed twice, and one outside every building.
        let lifts = [
            (7, [2.0, 1.0, 0.0]),
            (8, [-5.0, 1.0, 0.0]),
            (9, [30.0, 1.0, 0.0]),
        ];
        let mut map = building(2);
        place(&mut map, &lifts.map(|(guid, at)| (guid, 11, true, at)));
        let mut world = World::new();
        world.insert_resource(map);
        let faces = ModelFaces::new(vec![[
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(1.0, 1.0, -1.0),
        ]])
        .unwrap();
        let entities = lifts.map(|(guid, at)| {
            let faces = faces.clone();
            let pose = Transform::from_translation(wow_to_bevy(at));
            world.spawn((LiftDecalSurface { guid, faces }, pose)).id()
        });
        let decal = |x: f32, lifts: bool| DecalFrame {
            center: wow_to_bevy([x, 1.0, 1.0]),
            lifts,
            ..frame()
        };
        let reached = world
            .run_system_once(move |decals: WorldDecal| {
                let (all, none) = walks(|| decals.receivers().stamp_all());
                assert_eq!(none, 0, "the stamp of every receiver but the lifts");
                assert_eq!(all, decals.receivers().stamp_all());
                let mut reached = 0;
                for x in -12..=40 {
                    for lifts in [false, true] {
                        let frame = decal(x as f32, lifts);
                        let (stamp, walked) = walks(|| decals.receivers().stamp(&frame));
                        assert_eq!(stamp, stamp_by_every_lift(&decals, &frame), "{x} {lifts}");
                        let meets = [2, -5, 30].iter().any(|at: &i32| (at - x).abs() <= 2);
                        assert_eq!(walked, usize::from(lifts && meets), "{x} {lifts}");
                        reached += walked;
                    }
                }
                let frame = decal(2.0, false);
                let mut out = Vec::new();
                let project = || decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z]);
                assert_eq!(walks(project).1, 0, "a decal that stays off lifts");
                reached
            })
            .unwrap();
        assert_eq!(reached, 15, "five boxes meet each lift");
        for lift in entities {
            world.despawn(lift);
        }
        world
            .run_system_once(move |decals: WorldDecal| {
                let frame = decal(2.0, true);
                let mut out = Vec::new();
                let project = || decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z]);
                assert_eq!(walks(project), (false, 0), "no lift is here");
            })
            .unwrap();
    }

    #[test]
    fn a_triangle_outside_the_box_clips_to_nothing() {
        let tri = [
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(3.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 1.0),
        ];
        let (_, n) = clip_to_frame(tri, &frame());
        assert!(n < 3, "the caller drops it before fanning");
    }

    /// A GameObject's world model receives a decal where it stands, turned and moved, and only the
    /// part in the box.
    #[test]
    fn a_world_model_receives_where_it_stands() {
        let mut world = world_of(&[]);
        // Model-local, 16 long on x and 4 wide on z, its top at y 2.
        let corner = |x: f32, z: f32| Vec3::new(x, 2.0, z);
        let [a, b, c, d] = [
            corner(-8.0, -2.0),
            corner(8.0, -2.0),
            corner(8.0, 2.0),
            corner(-8.0, 2.0),
        ];
        let put = |world: &mut World, pose: Transform, shown: bool| {
            map(world).put_object(NEAR, &[[a, c, b], [a, d, c]], pose, shown);
        };
        let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let pose = Transform::from_xyz(50.0, 10.0, -30.0).with_rotation(quarter);
        put(&mut world, pose, true);
        // The model's long axis turned onto z: 4 wide on x, 16 long on z, its top at y 12.
        let project = |center: Vec3, down_faces: bool| {
            move |decals: WorldDecal| {
                let frame = DecalFrame {
                    center,
                    min_x: -3.0,
                    max_x: 3.0,
                    min_z: -3.0,
                    max_z: 3.0,
                    down_faces,
                    ..frame()
                };
                let mut out = Vec::new();
                let hit = decals.project(&mut out, &frame, |_| 1.0, |x, z| [x, z]);
                assert_eq!(hit, !out.is_empty());
                out.iter().map(|v| Vec3::from(v.pos)).collect::<Vec<_>>()
            }
        };
        let on = world
            .run_system_once(project(Vec3::new(50.0, 12.0, -24.0), false))
            .unwrap();
        let (lo, hi) = on.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| {
            (lo.min(p), hi.max(p))
        });
        assert!(lo.distance(Vec3::new(48.0, 12.0, -27.0)) < 1e-3, "{lo}");
        assert!(hi.distance(Vec3::new(52.0, 12.0, -22.0)) < 1e-3, "{hi}");
        // Above it and beside it: nothing to land on.
        for off in [Vec3::new(50.0, 14.0, -24.0), Vec3::new(60.0, 12.0, -24.0)] {
            assert!(world
                .run_system_once(project(off, false))
                .unwrap()
                .is_empty());
        }
        // Turned over in place, its face points down: only a decal that keeps those lands on it.
        let over = Transform::from_xyz(50.0, 14.0, -30.0)
            .with_rotation(quarter * Quat::from_rotation_x(std::f32::consts::PI));
        put(&mut world, over, true);
        for keeps in [false, true] {
            let under = project(Vec3::new(50.0, 12.0, -24.0), keeps);
            assert_eq!(!world.run_system_once(under).unwrap().is_empty(), keeps);
        }
        // Hidden, it takes none, and shown again it does.
        for shown in [false, true] {
            put(&mut world, over, shown);
            let under = project(Vec3::new(50.0, 12.0, -24.0), true);
            assert_eq!(!world.run_system_once(under).unwrap().is_empty(), shown);
        }
    }

    /// A decal's stamp changes with each model in its box that arrives, turns, moves, hides, takes
    /// other faces or leaves, and with a surface of the map, and holds while a ship sails elsewhere.
    #[test]
    fn a_stamp_follows_only_the_models_in_its_box() {
        let put = |world: &mut World, guid: u64, half: f32, pose: Transform, shown: bool| {
            map(world).put_deck(guid, half, pose, shown);
        };
        let at = |x: f32, y: f32| Transform::from_xyz(x, y, 0.0);
        let mut world = world_of(&[]);
        let stamp = |world: &mut World| {
            world
                .run_system_once(|decals: WorldDecal| decals.receivers().stamp(&frame()))
                .unwrap()
        };
        put(&mut world, SHIP, 20.0, at(300.0, 0.0), true);
        let bare = stamp(&mut world);
        put(&mut world, SHIP, 20.0, at(200.0, 0.0), true);
        assert_eq!(stamp(&mut world), bare, "a ship under way elsewhere");
        put(&mut world, NEAR, 20.0, at(0.0, 0.0), true);
        let mut last = stamp(&mut world);
        assert_ne!(last, bare, "arrived");
        put(&mut world, NEAR, 20.0, at(0.0, 0.0), true);
        assert_eq!(stamp(&mut world), last, "its pose written again");
        put(&mut world, SHIP, 20.0, at(100.0, 0.0), true);
        assert_eq!(stamp(&mut world), last, "the ship still elsewhere");
        let mut changed = |world: &mut World, what: &str| {
            let now = stamp(world);
            assert_ne!(now, std::mem::replace(&mut last, now), "{what}");
        };
        put(&mut world, NEAR, 20.0, at(0.0, 0.5), true);
        changed(&mut world, "moved");
        let turned = at(0.0, 0.5).with_rotation(Quat::from_rotation_y(0.1));
        put(&mut world, NEAR, 20.0, turned, true);
        changed(&mut world, "turned");
        put(&mut world, NEAR, 30.0, turned, true);
        changed(&mut world, "other faces");
        put(&mut world, SHIP, 20.0, at(10.0, 0.0), true);
        changed(&mut world, "the ship came");
        map(&mut world).take_object(SHIP);
        changed(&mut world, "the ship left");
        let shown = stamp(&mut world);
        put(&mut world, NEAR, 30.0, turned, false);
        assert_eq!(stamp(&mut world), bare, "hidden is gone");
        put(&mut world, NEAR, 30.0, turned, true);
        assert_eq!(stamp(&mut world), shown, "shown again as it was");
        map(&mut world).add_floor(Vec3::ZERO, 5.0);
        changed(&mut world, "a tile streamed in");
    }
}
