//! Ground-level spell-effect quads ([`benilla_formats::GroundQuad`]: Battle Shout's crescents, the
//! paladin auras' rings, Consecration's burn disc) drawn as decals through the shared projector.
//!
//! 12340 lays a batch with flag `0x4` over the world's triangles in its box (`0x821f03`, `0x7e3aa0`):
//! Death and Decay's rune circle. Deviation: it draws a flat quad without the flag (Death and
//! Decay's shards) as ordinary depth-tested geometry, which an up-slope cuts off in a straight edge;
//! here that quad drapes too, because an effect meant for ground level should sit on it.
//!
//! The box's triangles include a GameObject's world model's (`0x7a6997`), so an effect lies on a
//! ship's deck and follows it.

use benilla_assets::coords::wow_to_bevy;
use benilla_formats::GroundQuad;
use bevy::camera::primitives::{Frustum, Sphere};
use bevy::math::Affine3A;
use bevy::prelude::*;

use crate::decal::{DecalFrame, GroundPatch, ReceiverStamp, Receivers, WorldDecal};
use crate::doodad_anim::{FxTint, SeqHosts};
use crate::particles::buffer::{
    EffectBlend, EffectDrawSpec, EffectFog, EffectQuads, EffectVertex, GroundMapDraw, MapVertex,
    MAP_TEXELS,
};
use crate::view::WorldCamera;

/// One ground-quad decal: the joint it rides, the authored quad, its draw identity and its cache.
#[derive(Component)]
pub(crate) struct GroundFxDecal {
    /// The joint whose pose animates the quad; its despawn despawns the decal.
    joint: Entity,
    /// The bone's inverse bindpose: a corner lands at `joint_global × ibp × corner`, as a skinned
    /// vertex does, so the authored slide, spin and scale survive.
    ibp: Mat4,
    /// Bevy model-space corners (y = 0), ordered at spawn so the frame's `+z'` is the UV `t` axis.
    corners: [Vec3; 4],
    uvs: [[f32; 2]; 4],
    texture: Handle<Image>,
    blend: EffectBlend,
    /// The part's fog policy (from the shared material's baked marker bits).
    fog: EffectFog,
    /// The static M2Color tint ([`GroundQuad::tint`]) the mesh path bakes into vertex colours;
    /// white whenever the decal has a [`FxTint`], so the two never double-apply.
    tint: [f32; 3],
    /// The cached projection (world-space effect triangles, white × the vertical-fade alpha).
    cache: Vec<EffectVertex>,
    /// The ground around it, kept while the pose changes.
    patch: GroundPatch,
    /// The posed corners (NaN-seeded, so the first pass projects) and the stamp of the receivers the
    /// cache was built from; a streamed tile or a deck that moves in its box changes the stamp and
    /// re-projects a static pose.
    cached_corners: [Vec3; 4],
    cached_receivers: ReceiverStamp,
    center: Vec3,
}

/// Spawns one ground-quad decal; the caller inserts the part's `MatAnim`, its push-time alpha, and
/// its [`FxTint`], its push-time colour.
pub fn spawn_ground_fx_decal(
    commands: &mut Commands,
    texture: Handle<Image>,
    // The authored blend and packed fog bits, not the lane enums: the mapping is this lane's.
    blend: benilla_formats::ModelBlend,
    additive: bool,
    fog_policy_bits: u32,
    quad: &GroundQuad,
    joint: Entity,
    ibp: Mat4,
) -> Entity {
    let blend = EffectBlend::from_model(blend, additive);
    let fog = EffectFog::from_model_policy(fog_policy_bits);
    let mut corners = quad.corners.map(wow_to_bevy);
    let mut uvs = quad.uvs;
    // Fix handedness at rest: the WoW→Bevy rotation can put the second rect axis on `−z'`, and a
    // joint pose (rotation × positive scale) keeps handedness, so one swap holds for good.
    let ex = corners[1] - corners[0] + corners[3] - corners[2];
    let ez = corners[2] - corners[0] + corners[3] - corners[1];
    if ez.z * ex.x - ez.x * ex.z < 0.0 {
        corners.swap(0, 2);
        corners.swap(1, 3);
        uvs.swap(0, 2);
        uvs.swap(1, 3);
    }
    commands
        .spawn(GroundFxDecal {
            joint,
            ibp,
            corners,
            uvs,
            texture,
            blend,
            fog,
            tint: quad.tint,
            cache: Vec::new(),
            patch: GroundPatch::default(),
            cached_corners: [Vec3::splat(f32::NAN); 4],
            cached_receivers: ReceiverStamp::default(),
            center: Vec3::ZERO,
        })
        .id()
}

/// A sphere around everything the posed quad can project onto: its rect by [`fit_frame`]'s slab.
fn reach(corners: &[Vec3; 4]) -> Sphere {
    let center = (corners[0] + corners[1] + corners[2] + corners[3]) * 0.25;
    let half = corners
        .iter()
        .map(|c| c.distance(center))
        .fold(0.0, f32::max);
    // The slab is ±2 × the larger half-extent, itself at most the half-diagonal.
    Sphere {
        center: center.into(),
        radius: half * 5.0_f32.sqrt(),
    }
}

/// Fits a frame to the posed quad: centered on the corner mean, `x'` along the horizontal `c0→c1`
/// edge, a slab of ±2 × the larger half-extent; `None` for a scale-0 or edge-on pose.
fn fit_frame(corners: &[Vec3; 4]) -> Option<DecalFrame> {
    let center = (corners[0] + corners[1] + corners[2] + corners[3]) * 0.25;
    let ex = (corners[1] - corners[0] + corners[3] - corners[2]) * 0.5;
    let ez = (corners[2] - corners[0] + corners[3] - corners[1]) * 0.5;
    let exh = Vec2::new(ex.x, ex.z);
    let (half_x, half_z) = (exh.length() * 0.5, Vec2::new(ez.x, ez.z).length() * 0.5);
    if half_x < 1e-3 || half_z < 1e-3 {
        return None;
    }
    let d = exh / (half_x * 2.0);
    let vert = 2.0 * half_x.max(half_z);
    Some(DecalFrame {
        center,
        // `in_frame` takes `x' = dx·cos − dz·sin`, so these put the posed `c0→c1` edge on `+x'`.
        sin: -d.y,
        cos: d.x,
        min_x: -half_x,
        max_x: half_x,
        min_z: -half_z,
        max_z: half_z,
        min_y: -vert,
        max_y: vert,
        // Mode 0 or 2 (`0x77f52c`).
        down_faces: false,
        // Mode 0 or 2: no lift takes them.
        lifts: false,
    })
}

fn bilerp_uv(uvs: &[[f32; 2]; 4], s: f32, t: f32) -> [f32; 2] {
    let lerp2 =
        |a: [f32; 2], b: [f32; 2], k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
    lerp2(lerp2(uvs[0], uvs[1], s), lerp2(uvs[2], uvs[3], s), t)
}

/// Re-projects a decal when its posed corners or the receiving surfaces change and pushes the
/// cached triangles with this frame's tint; a decal whose joint is gone despawns.
pub(crate) fn update_ground_fx_decals(
    mut commands: Commands,
    time: Res<Time>,
    cam: Query<(Entity, &Frustum), With<WorldCamera>>,
    ground: WorldDecal,
    // The anchors, never an emitter, a draw or a strip the effect sims beside it write.
    joints: Query<&GlobalTransform, (Without<GroundFxDecal>, crate::particles::NoEffect)>,
    mut quads: ResMut<EffectQuads>,
    images: Res<Assets<Image>>,
    (mut posed, mut clusters): (Local<Vec<Posed>>, Local<Vec<Cluster>>),
    mut decals: Query<(
        Entity,
        &mut GroundFxDecal,
        Option<&crate::doodad_anim::MatAnim>,
        Option<&FxTint>,
    )>,
    hosts: SeqHosts,
) {
    let Ok((cam, frustum)) = cam.single() else {
        return;
    };
    let now = time.elapsed_secs();
    let mut receivers = None;
    posed.clear();
    for (entity, decal, mat_anim, fx_tint) in &decals {
        let Ok(joint) = joints.get(decal.joint) else {
            commands.entity(entity).despawn();
            continue;
        };
        receivers.get_or_insert_with(|| ground.receivers());
        let alpha = mat_anim.map_or(1.0, |m| m.current);
        if !benilla_formats::batch_draws(alpha) {
            continue;
        }
        let pose = joint.affine() * Affine3A::from_mat4(decal.ibp);
        let corners = decal.corners.map(|c| pose.transform_point3(c));
        let [r, g, b] = fx_tint.map_or(decal.tint, |t| t.sample(now, &hosts));
        posed.push(Posed {
            entity,
            corners,
            color: [r, g, b, alpha],
            sheet: Sheet::new(decal, &corners, &images),
            mapped: false,
        });
    }
    let Some(receivers) = receivers.filter(|_| !posed.is_empty()) else {
        clusters.clear();
        return;
    };
    map_clusters(
        &mut quads,
        &mut clusters,
        &mut posed,
        &ground,
        &receivers,
        frustum,
        cam,
    );
    for Posed {
        entity,
        corners,
        color: [r, g, b, alpha],
        ..
    } in posed.drain(..).filter(|p| !p.mapped)
    {
        let Ok((_, mut decal, ..)) = decals.get_mut(entity) else {
            continue;
        };
        // Out of view it keeps its stale cache, and the compare below re-projects it on return.
        if !frustum.intersects_sphere(&reach(&corners), false) {
            continue;
        }
        // The posed corners capture the whole pose, so a static aura costs only this compare.
        let frame = fit_frame(&corners);
        let stamp = frame
            .as_ref()
            .map_or_else(ReceiverStamp::default, |f| receivers.stamp(f));
        if corners != decal.cached_corners || stamp != decal.cached_receivers {
            let decal = &mut *decal;
            decal.cached_corners = corners;
            decal.cached_receivers = stamp;
            decal.cache.clear();
            if let Some(frame) = frame {
                let vert = frame.max_y;
                decal.center = frame.center;
                decal.patch.project(
                    &mut decal.cache,
                    &ground,
                    &receivers,
                    &frame,
                    // Full alpha for `|y|` up to a quarter of the slab's half-height, fading to 0
                    // at its edge, so a ledge smear dims with height instead of clipping.
                    |p| ((vert - p.y.abs()) / (0.75 * vert)).clamp(0.0, 1.0),
                    |x, z| {
                        let s = (x - frame.min_x) / (frame.max_x - frame.min_x);
                        let t = (z - frame.min_z) / (frame.max_z - frame.min_z);
                        bilerp_uv(&decal.uvs, s, t)
                    },
                );
            }
        }
        if decal.cache.is_empty() {
            continue;
        }
        let start = quads.begin();
        quads.verts.extend(decal.cache.iter().map(|v| EffectVertex {
            pos: v.pos,
            uv: v.uv,
            color: [r, g, b, v.color[3] * alpha],
        }));
        quads.commit_tris(
            start,
            EffectDrawSpec {
                cam,
                texture: decal.texture.id(),
                blend: decal.blend,
                fog: decal.fog,
                // Unlit: spell ground-fx art burns at its own colour; the corpus has no lit one.
                lighting: super::particles::buffer::EffectLighting::None,
                anchor: decal.center,
                bias: crate::sky_order::Rung::GROUND_FX,
                sort: None,
                // The projector's coplanarity margin, not the `GROUND_FX` sort rung.
                raster_bias: crate::sky_order::Rung::DECAL_RASTER,
                raster_slope: 0.0,
                cam_relative: false,
                no_depth_test: false,
                main_entity: entity,
                light: None,
                clip: None,
            },
        );
    }
}

/// One decal posed this frame.
pub(crate) struct Posed {
    entity: Entity,
    corners: [Vec3; 4],
    /// Raw gamma tint and alpha.
    color: [f32; 4],
    /// Set for a quad a ground map can hold: additive, on an affine uv rect.
    sheet: Option<Sheet>,
    /// A cluster's map draws it.
    mapped: bool,
}

struct Sheet {
    frame: DecalFrame,
    uvs: [[f32; 2]; 4],
    texture: AssetId<Image>,
    fog: EffectFog,
    /// The texture's texels to the yard at this pose.
    detail: f32,
}

impl Sheet {
    /// `None` for a sheet a map cannot stand in for: a pose without area, an unloaded texture, or
    /// art finer than [`DETAIL_MAX`].
    fn new(decal: &GroundFxDecal, corners: &[Vec3; 4], images: &Assets<Image>) -> Option<Self> {
        if decal.blend != EffectBlend::Add || !affine(&decal.uvs) {
            return None;
        }
        let texels = images.get(&decal.texture)?.size().as_vec2();
        let along = |a: usize, b: usize| {
            let uv = Vec2::from(decal.uvs[b]) - Vec2::from(decal.uvs[a]);
            (uv * texels).length() / corners[a].distance(corners[b])
        };
        let detail = along(0, 1).max(along(0, 2));
        (detail <= DETAIL_MAX).then_some(Self {
            frame: fit_frame(corners)?,
            uvs: decal.uvs,
            texture: decal.texture.id(),
            fog: decal.fog,
            detail,
        })
    }

    /// Whether it lies near enough to `height` for the map's mean height to fade it as its own: the
    /// fade spans three quarters of the slab, and an eighth of it either way does not show.
    fn level_with(&self, height: f32) -> bool {
        (self.frame.center.y - height).abs() <= self.frame.max_y * 0.125
    }

    /// The low and high corners in x and z of the ground it can reach.
    fn rect(&self) -> (Vec2, Vec2) {
        let b = self.frame.gather_aabb();
        (Vec2::new(b.mins.x, b.mins.z), Vec2::new(b.maxs.x, b.maxs.z))
    }
}

/// The finest art a map takes, in texels to the yard: soft glows, not a rune's lines. A map has no
/// mips, and past this a far one would shimmer.
const DETAIL_MAX: f32 = 8.0;
/// Fewer overlapping sheets than this draw one by one.
const CLUSTER_MIN: usize = 6;
/// The widest region one map covers, in yards: past it a cluster splits.
const REGION_MAX: f32 = 48.0;

/// The widest region that gives art of `detail` two map texels to each of its own.
fn region_max(detail: f32) -> f32 {
    REGION_MAX.min(MAP_TEXELS as f32 / (2.0 * detail))
}

/// The most maps a frame fills.
const MAPS_MAX: usize = 8;
/// The occupancy grid's cells a side.
const GRID: usize = 32;

/// Overlapping additive sheets of one texture and fog, summed in one ground map
/// (`particles/ground_map.rs`) over a region that holds still while they stay inside it, so the
/// map's texels do not swim.
pub(crate) struct Cluster {
    texture: AssetId<Image>,
    fog: EffectFog,
    /// The region's low corner in x and z, and its side.
    min: Vec2,
    side: f32,
    /// Its first sheet's height, which the map's own are measured from.
    height: f32,
    patch: GroundPatch,
    /// The region's triangles, and each one's span of grid cells (`[x0, x1, z0, z1]`).
    tris: Vec<([EffectVertex; 3], [u8; 4])>,
    /// Refit since `tris` was built.
    moved: bool,
    members: Vec<usize>,
}

impl Cluster {
    fn holds(&self, lo: Vec2, hi: Vec2) -> bool {
        lo.cmpge(self.min).all() && hi.cmple(self.min + self.side).all()
    }

    /// Move the region over `lo..hi`, with room to grow up to `widest`.
    fn refit(&mut self, lo: Vec2, hi: Vec2, widest: f32) {
        self.side = ((hi - lo).max_element() * 1.5).max(8.0).min(widest);
        self.min = (lo + hi) * 0.5 - self.side * 0.5;
        self.moved = true;
    }

    /// The span of grid cells `lo..hi` touches; `None` outside the region.
    fn cells(&self, lo: Vec2, hi: Vec2) -> Option<[u8; 4]> {
        let scale = GRID as f32 / self.side;
        let (a, b) = ((lo - self.min) * scale, (hi - self.min) * scale);
        let last = GRID as f32 - 1.0;
        (b.min_element() >= 0.0 && a.max_element() <= GRID as f32).then(|| {
            let (a, b) = (
                a.clamp(Vec2::ZERO, Vec2::splat(last)),
                b.min(Vec2::splat(last)),
            );
            [a.x as u8, b.x as u8, a.y as u8, b.y as u8]
        })
    }

    fn rebuild(&mut self) {
        let mut tris = std::mem::take(&mut self.tris);
        tris.clear();
        tris.extend(self.patch.tris().iter().filter_map(|tri| {
            let flat = tri.map(|p| Vec2::new(p.x, p.z));
            let cells = self.cells(
                flat[0].min(flat[1]).min(flat[2]),
                flat[0].max(flat[1]).max(flat[2]),
            )?;
            Some((
                tri.map(|p| EffectVertex {
                    pos: p.to_array(),
                    uv: ((Vec2::new(p.x, p.z) - self.min) / self.side).to_array(),
                    color: [self.height, 0.0, 0.0, 0.0],
                }),
                cells,
            ))
        }));
        self.tris = tris;
        self.moved = false;
    }
}

/// The columns `x0..=x1` of a grid row.
fn span(x0: u8, x1: u8) -> u32 {
    (u32::MAX >> (31 - (x1 - x0))) << x0
}

/// Whether the corner uvs are one affine map of the rect, which two triangles interpolate alike.
fn affine(uvs: &[[f32; 2]; 4]) -> bool {
    (0..2).all(|i| (uvs[0][i] + uvs[3][i] - uvs[1][i] - uvs[2][i]).abs() < 1e-4)
}

/// Assign the frame's sheets to clusters, and draw each cluster past [`CLUSTER_MIN`] through a map.
fn map_clusters(
    quads: &mut EffectQuads,
    clusters: &mut Vec<Cluster>,
    posed: &mut [Posed],
    ground: &WorldDecal,
    receivers: &Receivers,
    frustum: &Frustum,
    cam: Entity,
) {
    for cluster in clusters.iter_mut() {
        cluster.members.clear();
    }
    for (i, sheet) in posed.iter().enumerate() {
        let Some(sheet) = &sheet.sheet else { continue };
        let (lo, hi) = sheet.rect();
        let widest = region_max(sheet.detail);
        let same = |c: &Cluster| {
            c.texture == sheet.texture && c.fog == sheet.fog && sheet.level_with(c.height)
        };
        if let Some(c) = clusters
            .iter_mut()
            .find(|c| same(c) && c.side <= widest && c.holds(lo, hi))
        {
            c.members.push(i);
            continue;
        }
        // Grow a cluster the sheet overlaps, over what it holds now and the sheet.
        let grown = clusters.iter_mut().filter(|c| same(c)).find_map(|c| {
            let apart = lo.cmpgt(c.min + c.side).any() || hi.cmplt(c.min).any();
            if apart {
                return None;
            }
            let held = c.members.iter().filter_map(|&m| posed[m].sheet.as_ref());
            let (lo, hi, widest) = held.fold((lo, hi, widest), |(lo, hi, widest), s| {
                let (l, h) = s.rect();
                (lo.min(l), hi.max(h), widest.min(region_max(s.detail)))
            });
            ((hi - lo).max_element() <= widest).then_some((c, lo, hi, widest))
        });
        match grown {
            Some((c, lo, hi, widest)) => {
                c.refit(lo, hi, widest);
                c.members.push(i);
            }
            None if (hi - lo).max_element() <= widest => {
                let mut c = Cluster {
                    texture: sheet.texture,
                    fog: sheet.fog,
                    min: Vec2::ZERO,
                    side: 0.0,
                    height: sheet.frame.center.y,
                    patch: GroundPatch::default(),
                    tris: Vec::new(),
                    moved: true,
                    members: vec![i],
                };
                c.refit(lo, hi, widest);
                clusters.push(c);
            }
            None => {}
        }
    }
    clusters.retain(|c| !c.members.is_empty());
    let mut maps = 0;
    for cluster in clusters.iter_mut() {
        if cluster.members.len() < CLUSTER_MIN || maps == MAPS_MAX {
            continue;
        }
        maps += 1;
        let mut heights = (f32::MAX, f32::MIN);
        for &m in &cluster.members {
            posed[m].mapped = true;
            if let Some(Sheet { frame, .. }) = &posed[m].sheet {
                heights.0 = heights.0.min(frame.center.y + frame.min_y);
                heights.1 = heights.1.max(frame.center.y + frame.max_y);
            }
        }
        let (min, max) = (cluster.min, cluster.min + cluster.side);
        let need = avian3d::parry::bounding_volume::Aabb::new(
            Vec3::new(min.x, heights.0, min.y),
            Vec3::new(max.x, heights.1, max.y),
        );
        let center = (need.mins + need.maxs) * 0.5;
        let sphere = Sphere {
            center: center.into(),
            radius: need.half_extents().length(),
        };
        if !frustum.intersects_sphere(&sphere, false) {
            continue;
        }
        if cluster.patch.cover(ground, receivers, need) || cluster.moved {
            cluster.rebuild();
        }
        let first = quads.map_verts.len() as u32;
        let mut grid = [0u32; GRID];
        for &m in &cluster.members {
            let Some(sheet) = &posed[m].sheet else {
                continue;
            };
            let (lo, hi) = sheet.rect();
            if let Some([x0, x1, z0, z1]) = cluster.cells(lo, hi) {
                for row in &mut grid[z0 as usize..=z1 as usize] {
                    *row |= span(x0, x1);
                }
            }
            let corners = sheet.frame.corners();
            let color = posed[m].color;
            quads
                .map_verts
                .extend([0, 1, 3, 0, 3, 2].map(|i: usize| MapVertex {
                    pos: ((corners[i] - cluster.min) / cluster.side).to_array(),
                    uv: sheet.uvs[i],
                    color,
                    slab: [sheet.frame.center.y - cluster.height, sheet.frame.max_y],
                }));
        }
        let end = quads.map_verts.len() as u32;
        quads.maps.push(GroundMapDraw {
            texture: cluster.texture,
            range: first..end,
        });
        let start = quads.begin();
        for (tri, [x0, x1, z0, z1]) in &cluster.tris {
            let columns = span(*x0, *x1);
            if grid[*z0 as usize..=*z1 as usize]
                .iter()
                .any(|row| row & columns != 0)
            {
                quads.verts.extend_from_slice(tri);
            }
        }
        quads.commit_ground_map(
            start,
            EffectDrawSpec {
                cam,
                texture: cluster.texture,
                blend: EffectBlend::Add,
                fog: cluster.fog,
                lighting: super::particles::buffer::EffectLighting::None,
                anchor: center,
                bias: crate::sky_order::Rung::GROUND_FX,
                sort: None,
                raster_bias: crate::sky_order::Rung::DECAL_RASTER,
                raster_slope: 0.0,
                cam_relative: false,
                no_depth_test: false,
                main_entity: posed[cluster.members[0]].entity,
                light: None,
                clip: None,
            },
        );
    }
}

/// Runs the placement pass in `BillboardPlace`, after the animate so bones carry this
/// frame's pose, and after `begin_effect_frame` clears the stream it pushes into.
pub fn plugin(app: &mut App) {
    app.add_systems(
        bevy::app::PostUpdate,
        update_ground_fx_decals
            .in_set(crate::schedule::SceneStep::Effects)
            .after(crate::particles::buffer::begin_effect_frame),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::GroundDecalSurface;
    use avian3d::prelude::Collider;

    /// The ground effects have mode 0 or 2 (`0x77f525`-`0x77f52c`), never bit 0: they stay off the
    /// lifts.
    #[test]
    fn the_ground_effects_stay_off_lifts() {
        let corners = [
            Vec3::new(-1.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, -1.0),
            Vec3::new(-1.0, 0.0, 1.0),
            Vec3::new(1.0, 0.0, 1.0),
        ];
        let frame = fit_frame(&corners).expect("a frame");
        assert!(!frame.lifts);
        assert!(!frame.down_faces);
    }

    #[test]
    fn fitted_frame_matches_posed_rect() {
        // A 2×1 rect (half-extents 1.0 / 0.5) yawed 30° about Y, raised to y = 3.
        let yaw = 30_f32.to_radians();
        let rot = Quat::from_rotation_y(yaw);
        let base = [
            Vec3::new(-1.0, 0.0, -0.5),
            Vec3::new(1.0, 0.0, -0.5),
            Vec3::new(-1.0, 0.0, 0.5),
            Vec3::new(1.0, 0.0, 0.5),
        ];
        let corners = base.map(|c| rot * c + Vec3::new(2.0, 3.0, -4.0));
        let frame = fit_frame(&corners).expect("non-degenerate");
        assert!((frame.center - Vec3::new(2.0, 3.0, -4.0)).length() < 1e-5);
        assert!((frame.max_x - 1.0).abs() < 1e-5 && (frame.max_z - 0.5).abs() < 1e-5);
        // Corner c0 must land at the frame's (min_x, min_z); c3 at (max_x, max_z).
        let at = |p: Vec3| {
            let (dx, dz) = (p.x - frame.center.x, p.z - frame.center.z);
            (
                dx * frame.cos - dz * frame.sin,
                dz * frame.cos + dx * frame.sin,
            )
        };
        let (x0, z0) = at(corners[0]);
        let (x3, z3) = at(corners[3]);
        assert!((x0 - frame.min_x).abs() < 1e-5 && (z0 - frame.min_z).abs() < 1e-5);
        assert!((x3 - frame.max_x).abs() < 1e-5 && (z3 - frame.max_z).abs() < 1e-5);
        // The vertical slab is ±2 × the larger half-extent.
        assert!((frame.max_y - 2.0).abs() < 1e-5 && (frame.min_y + 2.0).abs() < 1e-5);
    }

    /// The view test's sphere holds every corner of the box the quad projects through.
    #[test]
    fn reach_holds_the_projection_box() {
        let corners = [(-3.0, -1.0), (3.0, -1.0), (-3.0, 1.0), (3.0, 1.0)]
            .map(|(x, z)| Vec3::new(x + 5.0, 2.0, z - 7.0));
        let (frame, sphere) = (fit_frame(&corners).expect("a rect"), reach(&corners));
        for (x, z) in [(frame.min_x, frame.min_z), (frame.max_x, frame.max_z)] {
            for y in [frame.min_y, frame.max_y] {
                let p = Vec3::new(x, y, z);
                assert!(
                    p.length() <= sphere.radius + 1e-4,
                    "{p} past {}",
                    sphere.radius
                );
            }
        }
        assert_eq!(Vec3::from(sphere.center), frame.center);
    }

    /// The frame's world corners are the posed quad's own, in its own order.
    #[test]
    fn frame_corners_are_the_posed_ones() {
        let rot = Quat::from_rotation_y(0.7);
        let corners = [(-2.0, -1.0), (2.0, -1.0), (-2.0, 1.0), (2.0, 1.0)]
            .map(|(x, z)| rot * Vec3::new(x, 0.0, z) + Vec3::new(5.0, 1.0, -3.0));
        let frame = fit_frame(&corners).expect("a rect");
        for (c, p) in frame.corners().iter().zip(corners) {
            assert!(c.distance(Vec2::new(p.x, p.z)) < 1e-4, "{c} for {p}");
        }
    }

    #[test]
    fn span_sets_its_columns() {
        assert_eq!(span(0, 31), u32::MAX);
        assert_eq!(span(0, 0), 1);
        assert_eq!(span(31, 31), 1 << 31);
        assert_eq!(span(2, 4), 0b11100);
    }

    /// A 12 yd sheet about a point, which a map can hold when it is additive.
    fn sheet_at(x: f32, y: f32, z: f32, additive: bool) -> Posed {
        let corners = [(-6.0, -6.0), (6.0, -6.0), (-6.0, 6.0), (6.0, 6.0)]
            .map(|(dx, dz)| Vec3::new(x + dx, y, z + dz));
        Posed {
            entity: Entity::PLACEHOLDER,
            corners,
            color: [1.0, 0.5, 0.25, 0.8],
            sheet: additive.then(|| Sheet {
                frame: fit_frame(&corners).expect("a rect"),
                uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
                texture: AssetId::default(),
                fog: EffectFog::Black,
                detail: 2.7,
            }),
            mapped: false,
        }
    }

    /// A GameObject's deck, 40 yd square and facing up.
    fn deck(x: f32, y: f32) -> impl Bundle {
        let faces = Collider::trimesh(
            vec![
                Vec3::new(-20.0, 0.0, -20.0),
                Vec3::new(20.0, 0.0, -20.0),
                Vec3::new(20.0, 0.0, 20.0),
                Vec3::new(-20.0, 0.0, 20.0),
            ],
            vec![[0, 2, 1], [0, 3, 2]],
        );
        (
            crate::decal::PosedDecalSurface(faces),
            Transform::from_xyz(x, y, 0.0),
            Visibility::Inherited,
        )
    }

    /// A ground effect lies on a GameObject's world model (`0x7a6997`), not on a hidden one
    /// (`0x7a6a11`): in a still pose it follows a deck that arrives, moves, hides, shows and leaves,
    /// and a ship that sails elsewhere leaves its projection as it is.
    #[test]
    fn a_ground_effect_follows_a_deck_under_a_still_pose() {
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<EffectQuads>();
        world.init_resource::<Assets<Image>>();
        world.spawn((WorldCamera, Frustum::default()));
        let joint = world.spawn(GlobalTransform::IDENTITY).id();
        let quad = GroundQuad {
            bone: 0,
            corners: [
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [-1.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
            uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            tint: [1.0; 3],
        };
        let effect = spawn_ground_fx_decal(
            &mut world.commands(),
            Handle::default(),
            benilla_formats::ModelBlend::Blend,
            false,
            0,
            &quad,
            joint,
            Mat4::IDENTITY,
        );
        world.flush();
        let begin = world.register_system(crate::particles::buffer::begin_effect_frame);
        let update = world.register_system(update_ground_fx_decals);
        let draw = |world: &mut World| {
            world.run_system(begin).unwrap();
            world.run_system(update).unwrap();
        };
        let heights = |world: &mut World| {
            draw(world);
            let drawn = &world.resource::<EffectQuads>().verts;
            let mut at: Vec<f32> = drawn.iter().map(|v| v.pos[1]).collect();
            at.dedup();
            at
        };
        assert!(heights(&mut world).is_empty(), "no ground");
        let ship = world.spawn(deck(0.0, 0.5)).id();
        assert_eq!(heights(&mut world), [0.5], "arrived");
        world.get_mut::<Transform>(ship).unwrap().translation.y = 0.25;
        assert_eq!(heights(&mut world), [0.25], "moved");
        *world.get_mut::<Visibility>(ship).unwrap() = Visibility::Hidden;
        assert!(heights(&mut world).is_empty(), "hidden");
        *world.get_mut::<Visibility>(ship).unwrap() = Visibility::Inherited;
        assert_eq!(heights(&mut world), [0.25], "shown again");

        // A mark in the cached triangles, which a new projection takes away.
        world.get_mut::<GroundFxDecal>(effect).unwrap().cache[0].uv = [9.0; 2];
        let marked = |world: &mut World| {
            draw(world);
            world.get::<GroundFxDecal>(effect).unwrap().cache[0].uv == [9.0; 2]
        };
        let other = world.spawn(deck(300.0, 0.0)).id();
        for x in [280.0, 100.0] {
            world.get_mut::<Transform>(other).unwrap().translation.x = x;
            assert!(marked(&mut world), "a ship {x} yards off");
        }
        world.get_mut::<Transform>(other).unwrap().translation.x = 15.0;
        assert!(!marked(&mut world), "the ship under the effect");
        world.despawn(other);
        world.despawn(ship);
        assert!(heights(&mut world).is_empty(), "left");
    }

    /// Sheets that share a map lie on a deck under them and follow it, and a ship that sails
    /// elsewhere leaves the map's ground as it is.
    #[test]
    fn a_shared_map_follows_a_deck_under_its_sheets() {
        use bevy::ecs::system::SystemState;
        let mut world = World::new();
        let near = world.spawn(deck(0.0, 0.5)).id();
        let ship = world.spawn(deck(300.0, 0.0)).id();
        let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
        let mut clusters = Vec::new();
        let mut draw = |world: &World, clusters: &mut Vec<Cluster>| {
            let ground = state.get(world);
            let mut posed: Vec<Posed> = (0..8)
                .map(|i| sheet_at(i as f32 * 0.5, 0.5, 0.0, true))
                .collect();
            let mut quads = EffectQuads::default();
            quads.begin();
            map_clusters(
                &mut quads,
                clusters,
                &mut posed,
                &ground,
                &ground.receivers(),
                &Frustum::default(),
                Entity::PLACEHOLDER,
            );
            assert!(posed.iter().all(|p| p.mapped));
            let mut at: Vec<f32> = quads.verts.iter().map(|v| v.pos[1]).collect();
            at.dedup();
            at
        };
        assert_eq!(draw(&world, &mut clusters), [0.5]);
        world.get_mut::<Transform>(near).unwrap().translation.y = 0.25;
        assert_eq!(draw(&world, &mut clusters), [0.25], "moved");
        // A mark in the kept ground, which a new gather takes away.
        clusters[0].tris[0].0[0].color[1] = 9.0;
        world.get_mut::<Transform>(ship).unwrap().translation.x = 200.0;
        assert_eq!(draw(&world, &mut clusters), [0.25]);
        assert_eq!(clusters[0].tris[0].0[0].color[1], 9.0, "the ship elsewhere");
        world.entity_mut(near).insert(Visibility::Hidden);
        assert!(draw(&world, &mut clusters).is_empty(), "hidden");
    }

    /// Sheets that overlap share one map and one draw over the ground they reach; a lone one, one a
    /// map cannot hold and ones on another floor keep their own draws.
    #[test]
    fn overlapping_sheets_share_a_map() {
        use bevy::ecs::system::SystemState;
        let (mut verts, mut faces) = (Vec::new(), Vec::new());
        for z in -60..60 {
            for x in -60..60 {
                let i = verts.len() as u32;
                let at = |x: i32, z: i32| Vec3::new(x as f32 * 4.0, 0.0, z as f32 * 4.0);
                verts.extend([at(x, z), at(x, z + 1), at(x + 1, z)]);
                faces.push([i, i + 1, i + 2]);
            }
        }
        let mut world = World::new();
        world.spawn((Collider::trimesh(verts, faces), GroundDecalSurface));
        let mut state: SystemState<WorldDecal> = SystemState::new(&mut world);
        let ground = state.get(&world);
        let mut posed: Vec<Posed> = (0..8)
            .map(|i| sheet_at(i as f32 * 0.5, 0.5, 0.0, true))
            .collect();
        posed.push(sheet_at(150.0, 0.5, 150.0, true));
        posed.push(sheet_at(0.0, 0.5, 0.0, false));
        posed.extend((0..3).map(|_| sheet_at(0.0, 15.0, 0.0, true)));
        let mut quads = EffectQuads::default();
        let mut clusters = Vec::new();
        // No planes: nothing is out of view.
        let frustum = Frustum::default();
        quads.begin();
        map_clusters(
            &mut quads,
            &mut clusters,
            &mut posed,
            &ground,
            &ground.receivers(),
            &frustum,
            Entity::PLACEHOLDER,
        );
        let mapped: Vec<bool> = posed.iter().map(|p| p.mapped).collect();
        assert_eq!(mapped, [vec![true; 8], vec![false; 5]].concat());
        assert_eq!((quads.maps.len(), quads.draws.len()), (1, 1));
        assert_eq!(quads.map_verts.len(), 8 * 6);
        let c = clusters.iter().find(|c| c.members.len() == 8).expect("one");
        for v in &quads.map_verts {
            assert!(v.pos.iter().all(|p| (0.0..=1.0).contains(p)), "{:?}", v.pos);
        }
        // The draw reaches past every sheet's edge and leaves the region's far ground out.
        let reached = quads.verts.iter().map(|v| v.pos[0]);
        let (lo, hi) = reached.fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x), h.max(x)));
        assert!(lo <= -6.0 && hi >= 9.5, "{lo}..{hi}");
        assert!(quads.verts.len() <= c.tris.len() * 3);
        for v in &quads.verts {
            let back = c.min + Vec2::from(v.uv) * c.side;
            assert!(back.distance(Vec2::new(v.pos[0], v.pos[2])) < 1e-3);
        }
    }

    #[test]
    fn degenerate_pose_fits_nothing() {
        let p = Vec3::new(1.0, 2.0, 3.0);
        assert!(fit_frame(&[p, p, p, p]).is_none());
    }

    #[test]
    fn bilerp_hits_corners() {
        let uvs = [[0.0, 0.0], [0.25, 0.0], [0.0, 1.0], [0.25, 1.0]];
        assert_eq!(bilerp_uv(&uvs, 0.0, 0.0), [0.0, 0.0]);
        assert_eq!(bilerp_uv(&uvs, 1.0, 0.0), [0.25, 0.0]);
        assert_eq!(bilerp_uv(&uvs, 0.0, 1.0), [0.0, 1.0]);
        assert_eq!(bilerp_uv(&uvs, 1.0, 1.0), [0.25, 1.0]);
        assert_eq!(bilerp_uv(&uvs, 0.5, 0.5), [0.125, 0.5]);
    }
}
