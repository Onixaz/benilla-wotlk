//! One-sided rays for the body's probes: a face approached from its back is dropped before any
//! distance test, as the reference's walk resolver drops it (`n·dir > −1e-5`). parry's trimesh is
//! two-sided and a first-hit cast cannot yield the front face behind a backface, so each triangle is
//! gated in its own BVH walk.

use avian3d::character_controller::move_and_slide::MoveAndSlide;
use avian3d::parry::bounding_volume::Aabb as ParryAabb;
use avian3d::parry::query::{Ray, RayCast};
use avian3d::prelude::*;
use bevy::prelude::*;

/// The facing gate (−1e-5): a face blocks only when `n·dir` is at most this, `n` its authored
/// normal and `dir` the unit motion. The swept clip's test (`0x75c614`, in `0x75c5a0`).
const FACING_EPS: f32 = f32::from_bits(0xb727_c5ac);

/// One-sided [`SpatialQuery::cast_ray`] for movement probes that are rays, such as the creature
/// ground clamp: the reference's walk resolver gates its down-probe like every other caller.
pub(crate) fn cast_ray(
    ms: &MoveAndSlide<'_, '_>,
    origin: Vec3,
    dir: Dir3,
    max_distance: f32,
    filter: &SpatialQueryFilter,
) -> Option<RayHitData> {
    let end = origin + *dir * max_distance;
    let swept = ColliderAabb {
        min: origin.min(end),
        max: origin.max(end),
    };
    let mut best: Option<RayHitData> = None;
    let mut best_toi = max_distance;
    for entity in ms.spatial_query.aabb_intersections_with_aabb(swept) {
        let Ok((collider, pos, rot, layers)) = ms.colliders.get(entity) else {
            continue;
        };
        if !filter.test(entity, layers.copied().unwrap_or_default()) {
            continue;
        }
        let inv_rot = rot.0.inverse();
        let local_ray = Ray::new(inv_rot * (origin - pos.0), inv_rot * *dir);
        if let Some(trimesh) = collider.shape_scaled().as_trimesh() {
            for tri_id in trimesh
                .bvh()
                .intersect_aabb(&aabb_to_local(swept, pos.0, inv_rot))
            {
                let tri = trimesh.triangle(tri_id);
                let Some(n) = tri.normal() else {
                    continue;
                };
                if n.dot(local_ray.dir) > FACING_EPS {
                    continue;
                }
                let Some(hit) = tri.cast_local_ray_and_get_normal(&local_ray, best_toi, true)
                else {
                    continue;
                };
                if hit.time_of_impact < best_toi {
                    best_toi = hit.time_of_impact;
                    best = Some(RayHitData {
                        entity,
                        distance: hit.time_of_impact,
                        normal: rot.0 * hit.normal,
                    });
                }
            }
        } else {
            let Some(hit) = collider
                .shape_scaled()
                .cast_local_ray_and_get_normal(&local_ray, best_toi, true)
            else {
                continue;
            };
            if hit.time_of_impact < best_toi {
                best_toi = hit.time_of_impact;
                best = Some(RayHitData {
                    entity,
                    distance: hit.time_of_impact,
                    normal: rot.0 * hit.normal,
                });
            }
        }
    }
    best
}

/// The local-frame box bounding a world AABB's eight corners.
fn aabb_to_local(aabb: ColliderAabb, pos: Vec3, inv_rot: Quat) -> ParryAabb {
    let (mut mins, mut maxs) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 { aabb.min.x } else { aabb.max.x },
            if i & 2 == 0 { aabb.min.y } else { aabb.max.y },
            if i & 4 == 0 { aabb.min.z } else { aabb.max.z },
        );
        let local = inv_rot * (corner - pos);
        mins = mins.min(local);
        maxs = maxs.max(local);
    }
    ParryAabb::new(mins, maxs)
}
