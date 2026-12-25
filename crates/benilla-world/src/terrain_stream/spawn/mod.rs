//! Spawns streamed placements as their model assets land, under a per-frame time and count budget.

mod assemble;
mod dormancy;
mod fx;
#[cfg(test)]
mod lamp_tests;
pub(crate) mod prop_light;

pub use assemble::{spawn_model_entities, SpawnMode, SpawnedModel};
pub(crate) use dormancy::Sleeper;
use dormancy::{entity_tail, SceneTag};
pub use fx::point_light;
use fx::{emitter_fade, spawn_lights_for};

use std::sync::Arc;
use std::time::Instant;

use benilla_assets::coords::{wmo_doodad_local, wow_to_bevy};
use benilla_assets::{AdtTile, DoodadBase, M2Model, WmoModel};
use benilla_formats::{world_to_tile, M2Bounds};
use bevy::camera::primitives::Aabb;
use bevy::prelude::*;

use crate::collision::{
    camera_layers, pick_layers, walk_layers, GroundDecalSurface, PickOccluder, WalkGround,
};
use crate::doodad_anim::wants_rig;
use crate::interact::WorldObject;
use crate::lighting::SharedLightBuffer;
use crate::lighting::{PropProbeSlot, PropProbes};
use crate::liquid::{spawn_wmo_liquids, LiquidAssets};
use crate::model_forms::{FormSlices, ModelForms, ModelKey, WANT_SKINNED, WANT_STATIC};
use crate::model_render::ModelKind;
use crate::model_render::ShadeSel;
use crate::scene_list::DoodadOrder;
use crate::wmo_portal::{WmoGroupVis, WmoPortalInstance, WmoRoom};
use benilla_assets::m2_url;
use benilla_assets::materials::WowModelMaterial;

use super::collider::{
    build_collider_task, doodad_bodies_disabled, doodad_hulls_bare, placement_collider_data,
    PendingCollider,
};
use super::merge::{MergeSite, StaticMerge};
use super::weld::{hull_weld_disabled, HullWelds};
use super::{
    doodad_ground_shade, ModelHandle, Placements, ShadeResolve, TerrainStreamer,
    COVER_SPAWN_BUDGET, SPAWN_BUDGET,
};
use prop_light::{fold_interior_probe, PropLight, WmoDoodadInst};

/// Placements (models or WMO props) spawned per frame once paced: ~150 × ~50 µs of downstream
/// cost each is about half a 60 Hz frame of render work.
const SPAWN_COUNT_CAP: usize = 150;

/// The nested resources of [`spawn_loaded_placements`], under Bevy's 16-parameter limit.
type SpawnTables<'w, 's> = (
    ResMut<'w, PropProbes>,
    ResMut<'w, crate::terrain_stream::StreamActivity>,
    Res<'w, crate::terrain_stream::ViewFocus>,
    ResMut<'w, ModelForms>,
    ResMut<'w, HullWelds>,
    ResMut<'w, StaticMerge>,
    // `None` only under `WOW_STATIC_GX=0`, when the retained pass is not armed.
    Option<ResMut<'w, crate::static_gx::StaticGx>>,
    // The eye the dormant placements wake and sleep by, and where they were last judged from.
    Query<'w, 's, &'static GlobalTransform, With<crate::view::WorldCamera>>,
    Local<'s, Option<Vec3>>,
    Local<'s, dormancy::DormantTable>,
);

/// Yards the eye moves before the dormant placements are judged again.
const DORMANT_STEP: f32 = 1.0;

/// Retires a placement, or a WMO prop, whose model load failed: it spawns nothing and stops
/// counting as pending, as a missing WDT falls back rather than stalling the world; warned once.
fn retire_failed_placements(placements: &mut Placements, asset_server: &AssetServer) {
    let Placements {
        by_id,
        pending_spawns,
        spawn_epoch,
        ..
    } = placements;
    let failed = |id: bevy::asset::UntypedAssetId| {
        asset_server.load_state(id).is_failed().then(|| {
            asset_server
                .get_path(id)
                .map_or_else(|| id.to_string(), |p| p.to_string())
        })
    };
    for p in by_id.values_mut() {
        if !p.spawned {
            let id = match &p.model {
                ModelHandle::M2(h) => h.id().untyped(),
                ModelHandle::Wmo(h) => h.id().untyped(),
            };
            if let Some(path) = failed(id) {
                warn!("placement model {path} failed to load: nothing spawned");
                p.spawned = true;
                *pending_spawns -= 1;
                *spawn_epoch += 1;
            }
        }
        for d in p.doodads.iter_mut().filter(|d| !d.spawned) {
            if let Some(path) = failed(d.handle.id().untyped()) {
                warn!("WMO prop model {path} failed to load: nothing spawned");
                d.spawned = true;
                *pending_spawns -= 1;
            }
        }
    }
}

pub(super) fn spawn_loaded_placements(
    mut commands: Commands,
    placements: ResMut<Placements>,
    m2s: Res<Assets<M2Model>>,
    wmos: Res<Assets<WmoModel>>,
    materials: ResMut<Assets<WowModelMaterial>>,
    asset_server: Res<AssetServer>,
    shared_light: Option<Res<SharedLightBuffer>>,
    mut meshes: ResMut<Assets<Mesh>>,
    // The shared per-kind liquid materials WMO group liquids spawn on; absent without game data.
    liquid_assets: Option<Res<LiquidAssets>>,
    // For the MCSH ground-shade lookup; `stream_terrain`, chained before this, owns it mutably.
    streamer: Res<TerrainStreamer>,
    adt_tiles: Res<Assets<AdtTile>>,
    time: Res<Time>,
    mut uv_reg: ResMut<crate::doodad_anim::UvAnimMaterials>,
    mut tint_reg: ResMut<crate::doodad_anim::TintAnimMaterials>,
    mut anim_table: ResMut<crate::mat_anim_table::MatAnimTable>,
    tables: SpawnTables,
) {
    let (
        mut probes,
        mut activity,
        focus,
        mut forms,
        mut welds,
        mut merge,
        mut staticgx,
        camera,
        mut judged_at,
        mut dormant,
    ) = tables;
    let Some(shared_light) = shared_light else {
        return;
    };
    let eye = camera.single().ok().map(GlobalTransform::translation);
    // The dormant placements are judged again once the eye has moved a step.
    let tend = eye.is_some_and(|e| judged_at.is_none_or(|j| j.distance(e) >= DORMANT_STEP));
    // Steady state: the pending count, kept by register, handoff and release, skips the walk.
    if placements.pending_spawns == 0 && !tend {
        return;
    }
    let placements = placements.into_inner();
    if placements.pending_spawns > 0 {
        retire_failed_placements(placements, &asset_server);
    }
    let t0 = Instant::now();
    // The count cap bounds the render-side wave a time budget misses; off until the focus is
    // paced, as the loading cover absorbs the burst and a cap would only lengthen the reveal.
    let count_cap = if focus.paced {
        SPAWN_COUNT_CAP
    } else {
        usize::MAX
    };
    let mut spawned_n = 0usize;
    // The anim clock origin: each instance's phase is its spawn time, as in the reference.
    let now = time.elapsed_secs();
    let light = &shared_light.0;
    let materials = materials.into_inner();
    let Placements {
        by_id,
        materials: mat_cache,
        pending_spawns,
        spawn_epoch,
        sleeper_epoch,
        ..
    } = placements;

    // At most `SPAWN_BUDGET` per frame while live (`COVER_SPAWN_BUDGET` behind the loading cover
    // so entry and teleports aren't throttled to 4 ms slices per VSync interval), resumed next
    // frame through the `spawned` flags; the check follows the work, so every frame spawns at
    // least one.
    let budget = if focus.paced {
        SPAWN_BUDGET
    } else {
        COVER_SPAWN_BUDGET
    };
    let deadline = Instant::now() + budget;
    // 0. Wake the dormant placements the eye nears and put to sleep those it left, on the same
    //    budget as the spawns below.
    if let (true, Some(eye)) = (tend, eye) {
        *judged_at = Some(eye);
        dormant.refresh(
            (
                *spawn_epoch,
                *sleeper_epoch,
                crate::model_fade::fade_generation(),
            ),
            by_id,
        );
        let dormancy::DormantTable { rows, due, .. } = &mut *dormant;
        dormancy::judge(rows, eye, due);
        for &row in due.iter() {
            let row = &mut rows[row as usize];
            let Some(p) = by_id.get_mut(&row.id) else {
                continue;
            };
            if !p.spawned {
                continue;
            }
            match row.prop {
                None => {
                    if let (ModelHandle::M2(h), Some(s)) = (&p.model, p.sleeper.as_mut()) {
                        let awake = s.awake;
                        if awake && !dormancy::near(eye, &s.fade, dormancy::SLEEP_MARGIN) {
                            dormancy::sleep(&mut commands, s, &mut p.entities);
                            row.awake = false;
                        } else if !awake && dormancy::near(eye, &s.fade, dormancy::WAKE_MARGIN) {
                            let Some(m) = m2s.get(h) else { continue };
                            let key = ModelKey::from(h);
                            let kinds = WANT_STATIC | if wants_rig(m) { WANT_SKINNED } else { 0 };
                            if !forms.require(
                                key,
                                kinds,
                                placement_priority(&streamer, p.transform.translation),
                            ) {
                                continue;
                            }
                            let SpawnedModel {
                                entities: mut ents,
                                sort_group,
                                host,
                                ..
                            } = spawn_model_entities(
                                &mut commands,
                                mat_cache,
                                materials,
                                light,
                                &m.submeshes,
                                FormSlices {
                                    stat: forms.static_meshes(key).unwrap_or(&[]),
                                    skin: forms.skinned_meshes(key),
                                    billboard: forms.palette_billboards(key),
                                },
                                p.transform,
                                &s.object,
                                s.shade,
                                None,
                                Some(&s.fade),
                                s.radius,
                                s.center,
                                s.anim_bound,
                                Some((m, now)),
                                &mut uv_reg,
                                &mut tint_reg,
                                &mut anim_table,
                                false,
                                None,
                                None,
                                None,
                                SpawnMode::Entities(&s.mask),
                            );
                            entity_tail(
                                &mut commands,
                                &mut ents,
                                host.as_ref(),
                                m,
                                p.transform,
                                sort_group,
                                &s.fade,
                                &SceneTag::Exterior,
                                &s.object,
                            );
                            p.entities.extend(ents.iter().copied());
                            s.awake = true;
                            row.awake = true;
                            s.live = ents;
                            s.link_lights(&mut commands, host.as_ref().map(|h| h.root()));
                            spawned_n += 1;
                        }
                    }
                }
                Some(prop) => {
                    let portal_instance = p.portal_instance;
                    let Some(d) = p.doodads.get_mut(prop as usize).filter(|d| d.spawned) else {
                        continue;
                    };
                    let Some(s) = d.sleeper.as_mut() else {
                        continue;
                    };
                    let awake = s.awake;
                    if awake && !dormancy::near(eye, &s.fade, dormancy::SLEEP_MARGIN) {
                        dormancy::sleep(&mut commands, s, &mut p.entities);
                        row.awake = false;
                    } else if !awake && dormancy::near(eye, &s.fade, dormancy::WAKE_MARGIN) {
                        let Some(m) = m2s.get(&d.handle) else {
                            continue;
                        };
                        let key = ModelKey::from(&d.handle);
                        let kinds = WANT_STATIC | if wants_rig(m) { WANT_SKINNED } else { 0 };
                        if !forms.require(
                            key,
                            kinds,
                            placement_priority(&streamer, d.transform.translation),
                        ) {
                            continue;
                        }
                        let SpawnedModel {
                            entities: mut ents,
                            sort_group,
                            host,
                            ..
                        } = spawn_model_entities(
                            &mut commands,
                            mat_cache,
                            materials,
                            light,
                            &m.submeshes,
                            FormSlices {
                                stat: forms.static_meshes(key).unwrap_or(&[]),
                                skin: forms.skinned_meshes(key),
                                billboard: forms.palette_billboards(key),
                            },
                            d.transform,
                            &s.object,
                            s.shade,
                            s.interior_slot,
                            Some(&s.fade),
                            s.radius,
                            s.center,
                            s.anim_bound,
                            Some((m, now)),
                            &mut uv_reg,
                            &mut tint_reg,
                            &mut anim_table,
                            false,
                            None,
                            None,
                            None,
                            SpawnMode::Entities(&s.mask),
                        );
                        if let Some(h) = host.as_ref() {
                            commands.entity(h.root()).insert(DoodadOrder {
                                modr: d.modr.clone(),
                            });
                        }
                        entity_tail(
                            &mut commands,
                            &mut ents,
                            host.as_ref(),
                            m,
                            d.transform,
                            sort_group,
                            &s.fade,
                            &prop_tag(portal_instance, &d.groups),
                            &s.object,
                        );
                        p.entities.extend(ents.iter().copied());
                        s.awake = true;
                        row.awake = true;
                        s.live = ents;
                        s.link_lights(&mut commands, host.as_ref().map(|h| h.root()));
                        spawned_n += 1;
                    }
                }
            }
            if Instant::now() >= deadline {
                // Judged again next frame, from where the rest still waits.
                *judged_at = None;
                break;
            }
        }
    }
    // Steady state, a dormant step alone: nothing below to spawn.
    let spawning = if *pending_spawns > 0 { usize::MAX } else { 0 };
    'placements: for (&unique_id, p) in by_id.iter_mut().take(spawning) {
        // 1. The model's own geometry, once; a WMO also resolves its doodad props for step 2.
        if !p.spawned {
            let entities = match &p.model {
                ModelHandle::M2(h) => {
                    let Some(m) = m2s.get(h) else {
                        continue; // model still loading (or missing): try next frame
                    };
                    let key = ModelKey::from(h);
                    let kinds = WANT_STATIC | if wants_rig(m) { WANT_SKINNED } else { 0 };
                    if !forms.require(
                        key,
                        kinds,
                        placement_priority(&streamer, p.transform.translation),
                    ) {
                        continue;
                    }
                    // The MCSH ground shade, by a global world→tile→chunk lookup at the doodad's
                    // origin as the reference does, whatever tile registered it. An ADT doodad is
                    // the fixed 1.0 family, one class with the exterior WMO prop: its
                    // placement's `[+0xa4]` is only ever 0.0, 0.5 or 1.0. The 2.5 boost and its
                    // 3.3333/s ramp belong to the entity light node, which a doodad lacks; the
                    // 2.5's one reader.
                    let shade =
                        match doodad_ground_shade(&streamer, &adt_tiles, p.transform.translation) {
                            ShadeResolve::Ready(true) => ShadeSel::Shaded,
                            ShadeResolve::Ready(false) => ShadeSel::Matte,
                            // The ground tile is still decoding: wait, rather than bake the lit
                            // fallback into a straddling tree whose tile lands a frame later.
                            ShadeResolve::Pending => continue,
                        };
                    let (radius, size, center) = m2_fade(&m.bounds, &p.transform);
                    let anim_bound = m2_anim_bound(&m.bounds);
                    // The placement's one draw-set gate; a map doodad has no instance or rooms.
                    let mut fade = emitter_fade(p.transform, (radius, size, center), None, None);
                    // MDDF flag `0x1` sets the def's flag `0x800` (`0x7beda0`/`0x7beda6`), which
                    // skips the scene add's feather at alpha 1.0 up to the level's far edge
                    // (`0x791d65`/`0x791d6a`, `0x791d5a`), where the cull (`0x7999bc`) cuts it.
                    fade.no_fade = p.mddf_flags & 0x1 != 0;
                    // The pick identity, carried by whichever lane takes a batch.
                    let object = Arc::new(WorldObject {
                        kind: ModelKind::Doodad,
                        label: handle_label(h),
                        id: unique_id,
                        detail: format!("emitters: {}", m.emitters.len()),
                    });
                    // A placement out of its range spawns only its diverts, and sleeps.
                    let sleepy = dormancy::sleepy(&fade);
                    let mode = if sleepy
                        && eye.is_some_and(|e| !dormancy::near(e, &fade, dormancy::WAKE_MARGIN))
                    {
                        SpawnMode::DivertOnly
                    } else {
                        SpawnMode::Full
                    };
                    let SpawnedModel {
                        entities: mut ents,
                        sort_group,
                        by_batch,
                        host,
                        entity_batches,
                    } = spawn_model_entities(
                        &mut commands,
                        mat_cache,
                        materials,
                        light,
                        &m.submeshes,
                        FormSlices {
                            stat: forms.static_meshes(key).unwrap_or(&[]),
                            skin: forms.skinned_meshes(key),
                            billboard: forms.palette_billboards(key),
                        },
                        p.transform,
                        &object,
                        shade,
                        None, // map doodad: exterior sky lighting (no interior probe)
                        Some(&fade),
                        radius,
                        center,
                        anim_bound,
                        Some((m, now)),
                        &mut uv_reg,
                        &mut tint_reg,
                        &mut anim_table,
                        false, // world-static: not the entity-hosted lane
                        None,  // world-static placement: cards bake their world pivot
                        Some((&mut *merge, MergeSite::Doodad { owner: p.owner })),
                        staticgx
                            .as_deref_mut()
                            .map(|gx| (gx, crate::static_gx::GxSite::Doodad { owner: p.owner })),
                        mode,
                    );
                    // ADT doodads are exterior scene: from inside a WMO they draw only through a
                    // portal window (the exterior doodad cull, `0x799980`). Tagged per
                    // submesh, as a placement has no root entity, each testing the placement's
                    // sphere (`DoodadFade::sphere`).
                    if !matches!(mode, SpawnMode::DivertOnly) {
                        entity_tail(
                            &mut commands,
                            &mut ents,
                            host.as_ref(),
                            m,
                            p.transform,
                            sort_group,
                            &fade,
                            &SceneTag::Exterior,
                            &object,
                        );
                    }
                    *sleeper_epoch += 1;
                    p.sleeper =
                        (sleepy && dormancy::has_entity_phase(&entity_batches, m)).then(|| {
                            Sleeper {
                                mask: entity_batches,
                                awake: !matches!(mode, SpawnMode::DivertOnly),
                                live: ents.clone(),
                                lights: Vec::new(),
                                fade: fade.clone(),
                                shade,
                                object: object.clone(),
                                radius,
                                center,
                                anim_bound,
                                interior_slot: None,
                            }
                        });
                    // The entity phase above; the hull and lights below stay while it sleeps.
                    let first_kept = ents.len();
                    // The collision hull, welded into the owner tile's batch: the body's and the
                    // camera's, never the mouse pick's, which tests the drawn batches.
                    if let Some((verts, tris)) = (!doodad_bodies_disabled())
                        .then(|| placement_collider_data(m.collision.as_ref(), &p.transform))
                        .flatten()
                    {
                        if hull_weld_disabled() {
                            ents.push(
                                commands
                                    .spawn(PendingCollider::new(
                                        build_collider_task(verts, tris),
                                        None,
                                        !doodad_hulls_bare(),
                                    ))
                                    .id(),
                            );
                        } else {
                            welds.add_tile(p.owner, verts, tris);
                        }
                    }
                    let root = host.as_ref().map(|h| h.root());
                    let first_light = ents.len();
                    spawn_lights_for(
                        &mut commands,
                        &m.lights,
                        p.transform,
                        &fade,
                        root,
                        &mut ents,
                    );
                    if let Some(s) = p.sleeper.as_mut() {
                        s.lights = ents[first_light..].to_vec();
                    }
                    tag_world_object(&mut commands, &ents[first_kept..], &object);
                    if let Some((target, r)) = fade_near_target() {
                        let pos = p.transform.translation;
                        let d = bevy::math::Vec2::new(pos.x, pos.z).distance(target);
                        if d <= r {
                            log_fade_near(
                                "doodad",
                                &handle_label(h),
                                unique_id,
                                pos,
                                d,
                                (radius, p.transform.scale.x),
                                &by_batch,
                            );
                        }
                    }
                    ents
                }
                ModelHandle::Wmo(h) => {
                    let Some(m) = wmos.get(h) else {
                        continue;
                    };
                    // Static forms only: WMO group geometry never skins.
                    let key = ModelKey::from(h);
                    let prio = placement_priority(&streamer, p.transform.translation);
                    if !forms.require(key, WANT_STATIC, prio) {
                        continue;
                    }
                    // Portals, or a group only the flood leaves dark from outside.
                    let has_portals = crate::wmo_portal::floods(m);
                    // No authored bounds, so a WMO never size-fades; the far clip bounds it.
                    let fade = emitter_fade(
                        p.transform,
                        (f32::INFINITY, f32::INFINITY, Vec3::ZERO),
                        None,
                        None,
                    );
                    let object = Arc::new(WorldObject {
                        kind: ModelKind::Wmo,
                        label: handle_label(h),
                        id: unique_id,
                        detail: String::new(),
                    });
                    // The portal-cull instance, spawned before the batches: the retained pass keys
                    // its region on it, and the region lives as long as it does.
                    let instance = (has_portals || m.wmo_id != 0).then(|| {
                        commands
                            .spawn(WmoPortalInstance {
                                handle: h.clone(),
                                world_from_local: p.transform.compute_affine(),
                                name_set: p.name_set,
                                visible: vec![true; m.group_nav.len()],
                                // Fogged only once a flood puts the group on the chain.
                                interior_fog: vec![false; m.group_nav.len()],
                                liquid_visited: vec![false; m.group_nav.len()],
                                views: Vec::new(),
                                // MOGP `groupLiquid`: a room wholly submerged, with no liquid grid.
                                flooded: m
                                    .group_nav
                                    .iter()
                                    .map(|g| {
                                        (g.group_liquid != benilla_formats::NO_GROUP_LIQUID)
                                            .then(|| {
                                                benilla_formats::LiquidKind::from_nibble(
                                                    (g.group_liquid & 0xf) as u8,
                                                )
                                            })
                                            .flatten()
                                    })
                                    .collect(),
                            })
                            .insert((
                                crate::wmo_portal::WmoPlacementId(unique_id),
                                crate::wmo_portal::WmoPlacementOrder(p.placement_order),
                            ))
                            .id()
                    });
                    let SpawnedModel {
                        entities: mut ents,
                        by_batch,
                        ..
                    } = spawn_model_entities(
                        &mut commands,
                        mat_cache,
                        materials,
                        light,
                        &m.submeshes,
                        FormSlices {
                            stat: forms.static_meshes(key).unwrap_or(&[]),
                            skin: None,
                            billboard: None,
                        },
                        p.transform,
                        &object,
                        ShadeSel::Matte, // unread: WMO lights on the FFP N·L path
                        None, // WMO groups carry their own per-submesh interior flag + batch class
                        Some(&fade),
                        f32::INFINITY,
                        Vec3::ZERO,
                        None, // no authored M2 box: group geometry never animates
                        None, // not an M2: its doodad props animate below
                        &mut uv_reg,
                        &mut tint_reg,
                        &mut anim_table,
                        false, // world-static: not the entity-hosted lane
                        None,  // world-static placement: cards bake their world pivot
                        Some((
                            &mut *merge,
                            MergeSite::Wmo {
                                uid: unique_id,
                                groups: &m.submesh_group,
                                portal_gated: has_portals,
                            },
                        )),
                        // A retained region keyed by the instance; without one there is no PVS key.
                        instance.and_then(|i| {
                            staticgx.as_deref_mut().map(|gx| {
                                (
                                    gx,
                                    crate::static_gx::GxSite::Wmo {
                                        instance: i,
                                        groups: &m.submesh_group,
                                    },
                                )
                            })
                        }),
                        SpawnMode::Full,
                    );
                    if let Some((target, r)) = fade_near_target() {
                        let pos = p.transform.translation;
                        let d = bevy::math::Vec2::new(pos.x, pos.z).distance(target);
                        if d <= r {
                            log_fade_near(
                                "wmo",
                                &handle_label(h),
                                unique_id,
                                pos,
                                d,
                                (f32::INFINITY, p.transform.scale.x),
                                &by_batch,
                            );
                        }
                    }
                    // A world WMO is exterior scene too: from inside one building, another draws
                    // only through a portal window. The tag is unconditional; the camera's own
                    // building is exempted per frame from `CameraInteriorClaim`.
                    for e in &ents {
                        commands
                            .entity(*e)
                            .insert(crate::exterior_cull::ExteriorScene);
                    }
                    // Tie each group's submeshes (`by_batch` is index-parallel with them) to the
                    // instance. A building the flood cannot narrow keeps every group visible but still
                    // gets an instance when it has a WMOAreaTable identity, for the interior
                    // down-ray.
                    if let Some(instance) = instance {
                        if has_portals {
                            // One shared key per group, not per submesh (a city has ~100k).
                            let group_key: Vec<Arc<[u16]>> = (0..m.group_nav.len() as u16)
                                .map(|g| Arc::from([g].as_slice()))
                                .collect();
                            for (&entity, &group) in by_batch.iter().zip(&m.submesh_group) {
                                let Some(entity) = entity else { continue };
                                let Some(groups) = group_key.get(group as usize).cloned() else {
                                    continue;
                                };
                                commands
                                    .entity(entity)
                                    .insert(WmoGroupVis { instance, groups });
                            }
                        }
                        // Held for the props, which spawn later, and for any instance: it also
                        // scopes the building's embedded pools, portals or not.
                        p.portal_instance = Some(instance);
                        ents.push(instance); // despawns with the placement
                    }
                    // The embedded MLIQ liquid, spawned a group at a time so each surface takes its
                    // room's cull key: a culled room's lava goes with it.
                    for (gi, lq) in m.group_liquids.iter().enumerate() {
                        let Some(lq) = lq else { continue };
                        let first = ents.len();
                        spawn_wmo_liquids(
                            &mut commands,
                            std::iter::once(lq),
                            liquid_assets.as_deref(),
                            &mut meshes,
                            p.transform,
                            // Interior (`MOGI & 0x48 == 0`): the pool takes the room's fog unless
                            // its type is an exterior pool (`LiquidPath::wmo`).
                            m.group_bounds.get(gi).is_some_and(|g| g.interior),
                            crate::liquid::WmoPool::new(
                                p.portal_instance.map(|instance| WmoRoom {
                                    instance,
                                    group: gi as u16,
                                }),
                                &p.transform,
                                m.group_bounds.get(gi),
                            ),
                            // The root's MOMT diffColor table: an interior pool's body colour.
                            &m.material_diff_color,
                            &mut ents,
                        );
                        // Another building's pool is exterior scene like its walls, tagged
                        // unconditionally: an instance-less placement is never the camera's room,
                        // so the tag alone is right for it.
                        for &e in &ents[first..] {
                            commands
                                .entity(e)
                                .insert(crate::exterior_cull::ExteriorScene);
                        }
                        if let Some(instance) = p.portal_instance {
                            let groups: Arc<[u16]> = Arc::from([gi as u16].as_slice());
                            for &e in &ents[first..] {
                                // With an instance the pool rides its room and the exemption;
                                // `WmoGroupVis` moves it to the model-visibility authority.
                                commands.entity(e).insert(WmoGroupVis {
                                    instance,
                                    groups: groups.clone(),
                                });
                            }
                        }
                    }
                    // A collider per audience, each on its layer: the reference gathers different
                    // faces for the body (drops DETAIL), the camera (drops NOCAMCOLLIDE, keeps
                    // DETAIL), the mouse pick (drops MOPY `0x88` and blended faces, keeps DETAIL)
                    // and the ground decals (drop MOPY `0x88` alone: the pick's faces and the
                    // blended rest).
                    if let Some((verts, tris)) =
                        placement_collider_data(m.collision.as_ref(), &p.transform)
                    {
                        ents.push(
                            commands
                                .spawn((
                                    PendingCollider::new(
                                        build_collider_task(verts, tris),
                                        Some(walk_layers()),
                                        true,
                                    ),
                                    // The body's ground, which the conform tilt reads.
                                    WalkGround,
                                ))
                                .id(),
                        );
                    }
                    if let Some((verts, tris)) =
                        placement_collider_data(m.collision_camera.as_ref(), &p.transform)
                    {
                        ents.push(
                            commands
                                .spawn(PendingCollider::new(
                                    build_collider_task(verts, tris),
                                    Some(camera_layers()),
                                    true,
                                ))
                                .id(),
                        );
                    }
                    // The mouse pick's occluder, on a layer of its own: the world trace passes the
                    // collision-only and blended faces the body stops on (`PickOccluder`). Its
                    // faces take the ground decals too, so the reticle drapes where the pick lands.
                    if let Some((verts, tris)) =
                        placement_collider_data(m.collision_pick.as_ref(), &p.transform)
                    {
                        ents.push(
                            commands
                                .spawn((
                                    PendingCollider::new(
                                        build_collider_task(verts, tris),
                                        Some(pick_layers()),
                                        true,
                                    ),
                                    PickOccluder,
                                    GroundDecalSurface,
                                ))
                                .id(),
                        );
                    }
                    // The blended faces the pick passes: a decal receiver alone, on the pick layer,
                    // which only the pick's trace asks for and its `PickOccluder` test then skips.
                    if let Some((verts, tris)) =
                        placement_collider_data(m.collision_decal_blended.as_ref(), &p.transform)
                    {
                        ents.push(
                            commands
                                .spawn((
                                    PendingCollider::new(
                                        build_collider_task(verts, tris),
                                        Some(pick_layers()),
                                        true,
                                    ),
                                    GroundDecalSurface,
                                ))
                                .id(),
                        );
                    }
                    // The root's MOLT lights are not spawned: 12340 reads the chunk (`0x7d7647`) and
                    // creates no light from it. A building is lit by its lamps' models.
                    tag_world_object(&mut commands, &ents, &object);
                    p.doodads = resolve_wmo_doodads(m, p.doodad_set, p.transform, &asset_server);
                    ents
                }
            };
            p.spawned = true;
            *spawn_epoch += 1;
            p.entities = entities;
            // The model landed; a WMO's just-resolved props join the pending count.
            *pending_spawns += p.doodads.iter().filter(|d| !d.spawned).count();
            *pending_spawns -= 1;
            activity.placements_spawned += 1;
            spawned_n += 1;
            // Budget spent: the rest, this placement's props included, waits for the next frame.
            if Instant::now() >= deadline || spawned_n >= count_cap {
                break 'placements;
            }
        }

        // 2. Each WMO doodad prop as its M2 lands; its entities join `p.entities`.
        let portal_instance = p.portal_instance;
        for (prop_index, d) in p.doodads.iter_mut().enumerate() {
            if d.spawned {
                continue;
            }
            let Some(m) = m2s.get(&d.handle) else {
                continue; // this prop's M2 still loading
            };
            let key = ModelKey::from(&d.handle);
            let kinds = WANT_STATIC | if wants_rig(m) { WANT_SKINNED } else { 0 };
            if !forms.require(
                key,
                kinds,
                placement_priority(&streamer, d.transform.translation),
            ) {
                continue;
            }
            // An exterior prop samples the MCSH at its footprint, as the reference's per-frame
            // refresh does: matte on lit ground, shaded under MCSH shadow, never the 2.5 boost (its
            // one reader, is unreachable from the WMO render band).
            let shade = if matches!(d.light, PropLight::Interior { .. }) {
                ShadeSel::Matte // interior lane; the selector is unread
            } else {
                match doodad_ground_shade(&streamer, &adt_tiles, d.transform.translation) {
                    ShadeResolve::Ready(true) => ShadeSel::Shaded,
                    ShadeResolve::Ready(false) => ShadeSel::Matte,
                    // The ground tile is still decoding: defer this prop a frame.
                    ShadeResolve::Pending => continue,
                }
            };
            let (radius, size, center) = m2_fade(&m.bounds, &d.transform);
            let anim_bound = m2_anim_bound(&m.bounds);
            // The prop's one gate, with its building's window exemption and rooms: a particles-only
            // prop's host has no other way to know it is furniture, not exterior scene.
            let fade = emitter_fade(
                d.transform,
                (radius, size, center),
                portal_instance,
                Some(&d.groups),
            );
            // An interior prop's light, folded once into its probe: the reference refolds at
            // each light commit, but every input here is static.
            let interior_slot = match &d.light {
                PropLight::Exterior => None,
                PropLight::Interior { ambient, diffuse } => {
                    let coeffs = fold_interior_probe(*ambient, *diffuse);
                    let slot = probes.alloc(coeffs);
                    if slot.is_none() {
                        // Once per burst, not per prop: a city WMO can flood thousands in a frame.
                        let (live, peak) = probes.occupancy();
                        warn_once!(
                            "interior-prop probe table full (live {live}, peak {peak}); \
                             overflowing props fall back to exterior light"
                        );
                    }
                    slot
                }
            };
            let object = Arc::new(WorldObject {
                kind: ModelKind::Doodad,
                label: handle_label(&d.handle),
                id: unique_id,
                detail: format!(
                    "emitters: {} · WMO prop · {}",
                    m.emitters.len(),
                    d.light.inspector_label()
                ),
            });
            let sleepy = dormancy::sleepy(&fade);
            let mode = if sleepy
                && eye.is_some_and(|e| !dormancy::near(e, &fade, dormancy::WAKE_MARGIN))
            {
                SpawnMode::DivertOnly
            } else {
                SpawnMode::Full
            };
            let SpawnedModel {
                entities: mut ents,
                sort_group,
                host,
                entity_batches,
                ..
            } = spawn_model_entities(
                &mut commands,
                mat_cache,
                materials,
                light,
                &m.submeshes,
                FormSlices {
                    stat: forms.static_meshes(key).unwrap_or(&[]),
                    skin: forms.skinned_meshes(key),
                    billboard: forms.palette_billboards(key),
                },
                d.transform,
                &object,
                shade,
                interior_slot, // interior props light off their folded probe, not the sky
                Some(&fade),
                radius,
                center,
                anim_bound,
                Some((m, now)),
                &mut uv_reg,
                &mut tint_reg,
                &mut anim_table,
                false, // world-static: not the entity-hosted lane
                None,  // world-static placement: cards bake their world pivot
                Some((
                    &mut *merge,
                    MergeSite::Prop {
                        uid: unique_id,
                        groups: &d.groups,
                        slot: interior_slot,
                    },
                )),
                // The retained-pass region is the building's instance, its PVS key and lifetime;
                // without one the prop takes the merge or entity path, tallied.
                match (portal_instance, staticgx.as_deref_mut()) {
                    (Some(instance), Some(gx)) => Some((
                        gx,
                        crate::static_gx::GxSite::Prop {
                            instance,
                            groups: &d.groups,
                            slot: interior_slot,
                            key: u32::try_from(prop_index).unwrap_or(u32::MAX),
                        },
                    )),
                    (None, Some(gx)) => {
                        gx.tally_prop_declined(true);
                        None
                    }
                    _ => None,
                },
                mode,
            );
            // A despawn hook returns the slot to the table. A prop whose every batch merged, or
            // one that can sleep, has no part to own its slot, so the placement holds it.
            if let Some(slot) = interior_slot {
                match ents.first() {
                    Some(&first) if !sleepy => {
                        commands.entity(first).insert(PropProbeSlot(slot));
                    }
                    _ => p.probe_slots.push(slot),
                }
            }
            // Cull the prop with the rooms that name it: the reference admits a WMO's doodads to
            // the frame per group its portal walk reaches (over the group's MODR list), so a prop
            // is drawn from any of them. Exterior scene with its building, exempt in the camera's
            // own; a prop no group names has no instance key, so it stays untagged.
            let tag = prop_tag(portal_instance, &d.groups);
            if !matches!(mode, SpawnMode::DivertOnly) {
                entity_tail(
                    &mut commands,
                    &mut ents,
                    host.as_ref(),
                    m,
                    d.transform,
                    sort_group,
                    &fade,
                    &tag,
                    &object,
                );
            }
            if let Some(h) = host.as_ref() {
                commands.entity(h.root()).insert(DoodadOrder {
                    modr: d.modr.clone(),
                });
            }
            *sleeper_epoch += 1;
            d.sleeper =
                (sleepy && dormancy::has_entity_phase(&entity_batches, m)).then(|| Sleeper {
                    mask: entity_batches,
                    awake: !matches!(mode, SpawnMode::DivertOnly),
                    live: ents.clone(),
                    lights: Vec::new(),
                    fade: fade.clone(),
                    shade,
                    object: object.clone(),
                    radius,
                    center,
                    anim_bound,
                    interior_slot,
                });
            // The entity phase above; the hull and lights below stay while it sleeps.
            let first_kept = ents.len();
            // Solid to body and camera iff it has a collision hull, like a map doodad; welded per
            // placement, as every prop despawns with its building. The mouse pick tests its drawn
            // batches instead.
            if let Some((verts, tris)) = (!doodad_bodies_disabled())
                .then(|| placement_collider_data(m.collision.as_ref(), &d.transform))
                .flatten()
            {
                if hull_weld_disabled() {
                    ents.push(
                        commands
                            .spawn(PendingCollider::new(
                                build_collider_task(verts, tris),
                                None,
                                !doodad_hulls_bare(),
                            ))
                            .id(),
                    );
                } else {
                    welds.add_prop(unique_id, verts, tris);
                }
            }
            let first_light = ents.len();
            spawn_lights_for(
                &mut commands,
                &m.lights,
                d.transform,
                &fade,
                // The prop's glow is in the scene while its model is on the animate list.
                host.as_ref().map(|h| h.root()),
                &mut ents,
            );
            if let Some(s) = d.sleeper.as_mut() {
                s.lights = ents[first_light..].to_vec();
            }
            tag_world_object(&mut commands, &ents[first_kept..], &object);
            p.entities.extend(ents);
            d.spawned = true;
            *pending_spawns -= 1;
            activity.placements_spawned += 1;
            spawned_n += 1;
            if Instant::now() >= deadline || spawned_n >= count_cap {
                break 'placements;
            }
        }
    }
    activity.spawn_ms += t0.elapsed().as_secs_f32() * 1000.0;
}

/// A WMO prop's cull tags: its building's rooms when any names it, else none.
fn prop_tag(portal_instance: Option<Entity>, groups: &Arc<[u16]>) -> SceneTag {
    match portal_instance {
        Some(instance) if !groups.is_empty() => SceneTag::Room(instance, Arc::clone(groups)),
        _ => SceneTag::None,
    }
}

/// A WMO placement's doodad props: set 0, always shown, plus its MODF-selected set.
fn resolve_wmo_doodads(
    wmo: &WmoModel,
    doodad_set: u16,
    wmo_world: Transform,
    asset_server: &AssetServer,
) -> Vec<WmoDoodadInst> {
    let mut ranges: Vec<(u32, u32)> = wmo
        .doodad_sets
        .first()
        .map(|s| (s.start, s.count))
        .into_iter()
        .collect();
    if doodad_set != 0 {
        if let Some(s) = wmo.doodad_sets.get(doodad_set as usize) {
            ranges.push((s.start, s.count));
        }
    }
    let mut out = Vec::new();
    for (start, count) in ranges {
        for (di, d) in wmo
            .doodads
            .iter()
            .enumerate()
            .skip(start as usize)
            .take(count as usize)
        {
            if d.model.is_empty() {
                continue; // MODN name offset didn't resolve
            }
            let local = wmo_doodad_local(d.position, d.orientation, d.scale);
            // The asset-level base.
            let light = match wmo.doodad_base.get(di) {
                Some(DoodadBase::Interior(b)) => PropLight::Interior {
                    ambient: b.ambient,
                    diffuse: b.diffuse,
                },
                _ => PropLight::Exterior,
            };
            let groups = wmo.doodad_groups.get(di).cloned().unwrap_or_default();
            let modr: Arc<[u16]> = wmo
                .doodad_modr
                .get(di)
                .cloned()
                .unwrap_or_else(|| Arc::from(Vec::<u16>::new()));
            out.push(WmoDoodadInst {
                handle: asset_server.load(m2_url(&d.model)),
                transform: wmo_world.mul_transform(local),
                // Every group whose MODR names the prop, inverted at asset load.
                groups,
                modr,
                light,
                spawned: false,
                sleeper: None,
            });
        }
    }
    out
}

/// `WOW_FADE_NEAR="x,y,r"`: a server-coordinate point (as `.go xyz` takes) and a radius in yards;
/// every placement spawning within it logs its model, fade radius, scale and diverted batches.
fn fade_near_target() -> Option<(bevy::math::Vec2, f32)> {
    static T: std::sync::OnceLock<Option<(bevy::math::Vec2, f32)>> = std::sync::OnceLock::new();
    *T.get_or_init(|| {
        let s = std::env::var("WOW_FADE_NEAR").ok()?;
        let mut it = s.split(',').map(|v| v.trim().parse::<f32>().ok());
        let (x, y, r) = (it.next()??, it.next()??, it.next()??);
        let b = wow_to_bevy([x, y, 0.0]);
        Some((bevy::math::Vec2::new(b.x, b.z), r))
    })
}

/// One `[fade-near]` line; `diverted` counts the batches that left the entity path.
fn log_fade_near(
    kind: &str,
    label: &str,
    unique_id: u32,
    pos: Vec3,
    d: f32,
    (radius, scale): (f32, f32),
    by_batch: &[Option<Entity>],
) {
    let diverted = by_batch.iter().filter(|e| e.is_none()).count();
    eprintln!(
        "[fade-near] {kind} {label} uid={unique_id} d={d:.1} radius={radius:.2} scale={scale:.2} \
         batches={} diverted={diverted} pos=({:.1},{:.1},{:.1})",
        by_batch.len(),
        pos.x,
        pos.y,
        pos.z,
    );
}

/// A placement's render-forms priority, lower sooner: its Chebyshev tile distance to the focus,
/// above the entity lane's band so a unit coming into view never queues behind scenery.
/// `translation` is Bevy space; `world_to_tile` takes WoW ground coordinates.
fn placement_priority(streamer: &TerrainStreamer, translation: Vec3) -> i32 {
    let (tx, ty) = world_to_tile(-translation.z, -translation.x);
    let d = (tx as i32 - streamer.focus.0)
        .abs()
        .max((ty as i32 - streamer.focus.1).abs());
    16 + d * 16
}

fn handle_label<A: Asset>(handle: &Handle<A>) -> String {
    handle
        .path()
        .map(|p| p.path().to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Tags a placement's spawned entities, fx included, with its [`WorldObject`] for the inspector; a
/// diverted batch carries the same Arc in its lane instead.
fn tag_world_object(commands: &mut Commands, ents: &[Entity], object: &Arc<WorldObject>) {
    for &e in ents {
        commands.entity(e).insert((**object).clone());
    }
}

/// An animated M2 placement's cull bound: the authored header box, its extent over every animation
/// (Bevy model-local), as the joints carry the vertices off the bind-pose bound.
///
/// Deviation: the box, where the reference tests its circumsphere (on the `[rec+0x5c]` centre and
/// `[rec+0x68]` radius × scale), because Bevy culls by box and the box is tighter.
pub fn m2_anim_bound(bounds: &Option<M2Bounds>) -> Option<Aabb> {
    let b = bounds.as_ref()?;
    // The basis swap permutes and negates axes, so min/max have to be re-derived, not mapped.
    let (a, c) = (wow_to_bevy(b.bbox_min), wow_to_bevy(b.bbox_max));
    let (lo, hi) = (a.min(c), a.max(c));
    // A degenerate (all-zero) authored box counts as none.
    (hi.cmpgt(lo).any()).then(|| Aabb::from_min_max(lo, hi))
}

/// An M2's fade inputs `(radius, size, centre)`: the authored sphere radius × scale, the placed
/// box's largest side ([`crate::model_fade::placed_box_size`], which picks the fade level), and the
/// authored box centre (model-local). No bounds is an infinite placement that never fades.
pub fn m2_fade(bounds: &Option<M2Bounds>, transform: &Transform) -> (f32, f32, Vec3) {
    match bounds {
        Some(b) => {
            let c = [
                (b.bbox_min[0] + b.bbox_max[0]) * 0.5,
                (b.bbox_min[1] + b.bbox_max[1]) * 0.5,
                (b.bbox_min[2] + b.bbox_max[2]) * 0.5,
            ];
            let (lo, hi) = (wow_to_bevy(b.bbox_min), wow_to_bevy(b.bbox_max));
            let size = crate::model_fade::placed_box_size(lo.min(hi), lo.max(hi), transform);
            (b.sphere_radius * transform.scale.x, size, wow_to_bevy(c))
        }
        None => (f32::INFINITY, f32::INFINITY, Vec3::ZERO),
    }
}

#[cfg(test)]
mod retire_tests {
    use super::super::Placement;
    use super::*;
    use benilla_assets::WmoModel;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<M2Model>().init_asset::<WmoModel>();
        app.init_resource::<Placements>();
        app.add_systems(
            Update,
            |mut pl: ResMut<Placements>, server: Res<AssetServer>| {
                retire_failed_placements(&mut pl, &server)
            },
        );
        app
    }

    fn placement(model: ModelHandle, doodads: Vec<WmoDoodadInst>) -> Placement {
        Placement {
            model,
            transform: Transform::IDENTITY,
            entities: Vec::new(),
            spawned: false,
            doodad_set: 0,
            name_set: 0,
            mddf_flags: 0,
            placement_order: 0,
            doodads,
            portal_instance: None,
            refs: 1,
            owner: (0, 0),
            sleeper: None,
            probe_slots: Vec::new(),
        }
    }

    fn prop(handle: Handle<M2Model>) -> WmoDoodadInst {
        WmoDoodadInst {
            handle,
            transform: Transform::IDENTITY,
            groups: Arc::from([]),
            modr: Arc::from([]),
            light: PropLight::Exterior,
            spawned: false,
            sleeper: None,
        }
    }

    /// Runs frames until every handle's load has failed (no loader is registered for the path).
    fn settle(app: &mut App, ids: &[bevy::asset::UntypedAssetId]) {
        for _ in 0..500 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if ids.iter().all(|&i| server.load_state(i).is_failed()) {
                app.update();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the loads never failed");
    }

    #[test]
    fn a_failed_model_load_retires_the_placement() {
        let mut app = app();
        let server = app.world().resource::<AssetServer>().clone();
        let m2: Handle<M2Model> = server.load("mpq://missing/tree.m2");
        let wmo: Handle<WmoModel> = server.load("mpq://missing/hall.wmo");
        let loading: Handle<M2Model> = Handle::default();
        let ids = [m2.id().untyped(), wmo.id().untyped()];
        {
            let mut pl = app.world_mut().resource_mut::<Placements>();
            pl.by_id.insert(1, placement(ModelHandle::M2(m2), vec![]));
            pl.by_id.insert(2, placement(ModelHandle::Wmo(wmo), vec![]));
            // A handle that was never loaded is not a failure: it keeps waiting.
            pl.by_id
                .insert(3, placement(ModelHandle::M2(loading), vec![]));
            pl.pending_spawns = 3;
        }
        settle(&mut app, &ids);
        let pl = app.world().resource::<Placements>();
        assert!(pl.by_id[&1].spawned && pl.by_id[&2].spawned);
        assert!(!pl.by_id[&3].spawned);
        assert_eq!(pl.pending_spawns, 1);
    }

    #[test]
    fn a_failed_prop_load_retires_the_prop() {
        let mut app = app();
        let server = app.world().resource::<AssetServer>().clone();
        let bad: Handle<M2Model> = server.load("mpq://missing/lamp.m2");
        let ids = [bad.id().untyped()];
        {
            let mut pl = app.world_mut().resource_mut::<Placements>();
            let mut p = placement(ModelHandle::M2(Handle::default()), vec![prop(bad)]);
            p.spawned = true; // the WMO root landed; its one prop is pending
            pl.by_id.insert(1, p);
            pl.pending_spawns = 1;
        }
        settle(&mut app, &ids);
        let pl = app.world().resource::<Placements>();
        assert!(pl.by_id[&1].doodads[0].spawned);
        assert_eq!(pl.pending_spawns, 0);
    }
}

#[cfg(test)]
mod light_tests {
    use super::super::Placement;
    use super::*;
    use crate::lighting::WorldPointLight;
    use bevy::render::renderer::RenderDevice;

    const CAVE: &str = r"World\wmo\Dungeon\MD_Mountaincave\MD_Mountaincave_Medium_D.wmo";

    /// A mountain cave with four `MOLT` lamps and four torches among its props: the torches' lights
    /// reach the scene, the chunk's do not.
    #[test]
    fn a_building_is_lit_by_its_lamp_models_and_not_by_its_molt_chunk() {
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::Chain::open(&data).expect("open the patch chain");
        let molt = benilla_formats::parse_wmo_lights(&chain.read(CAVE).expect("read the cave"));
        assert_eq!(molt.iter().filter(|l| l.is_omni()).count(), 4);

        let mut app = App::new();
        benilla_assets::register_mpq_source(&mut app, &data).expect("open the mpq source");
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<Shader>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .init_asset::<WowModelMaterial>()
            .init_resource::<Placements>()
            .init_resource::<TerrainStreamer>()
            .init_resource::<crate::doodad_anim::UvAnimMaterials>()
            .init_resource::<crate::doodad_anim::TintAnimMaterials>()
            .init_resource::<crate::mat_anim_table::MatAnimTable>()
            .init_resource::<PropProbes>()
            .init_resource::<crate::terrain_stream::StreamActivity>()
            .init_resource::<crate::terrain_stream::ViewFocus>()
            .init_resource::<ModelForms>()
            .init_resource::<HullWelds>()
            .init_resource::<StaticMerge>();
        benilla_assets::register_asset_loaders(&mut app);
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        app.insert_resource(crate::lighting::new_shared_light_buffer(
            &RenderDevice::from(device),
        ));
        app.add_systems(
            Update,
            (
                crate::model_forms::furnish_model_forms,
                spawn_loaded_placements,
            )
                .chain(),
        );

        let model = app
            .world()
            .resource::<AssetServer>()
            .load(benilla_assets::wmo_url(CAVE));
        let mut pl = app.world_mut().resource_mut::<Placements>();
        pl.by_id.insert(
            1,
            Placement {
                model: ModelHandle::Wmo(model),
                transform: Transform::IDENTITY,
                entities: Vec::new(),
                spawned: false,
                doodad_set: 0,
                name_set: 0,
                mddf_flags: 0,
                placement_order: 0,
                doodads: Vec::new(),
                portal_instance: None,
                refs: 1,
                owner: (0, 0),
                sleeper: None,
                probe_slots: Vec::new(),
            },
        );
        pl.pending_spawns = 1;
        for _ in 0..5000 {
            app.update();
            if app.world().resource::<Placements>().pending_spawns == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let pl = app.world().resource::<Placements>();
        assert_eq!(pl.pending_spawns, 0, "the cave or a prop never landed");
        assert!(!pl.by_id[&1].doodads.is_empty());

        let mut lights = app.world_mut().query::<(&WorldPointLight, &Transform)>();
        let at: Vec<Vec3> = lights
            .iter(app.world())
            .map(|(_, t)| t.translation)
            .collect();
        assert_eq!(at.len(), 4, "one light a torch: {at:?}");
        for l in &molt {
            let lamp = wow_to_bevy(l.position);
            assert!(
                at.iter().all(|p| p.distance(lamp) > 0.01),
                "a MOLT lamp reached the scene at {lamp}"
            );
        }
    }
}
