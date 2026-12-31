//! The scene render's cull half and attached-child gate (`0x79a790`, `0x79a260`, `0x793450`,
//! `0x82e550`), producing the frame's [`AnimateList`], [`SceneAnimLinked`], [`SceneKept`],
//! [`SceneCast`] and [`AnimateSteps`] ahead of the animation advance and `benilla-app`'s key
//! callbacks.

use bevy::app::AnimationSystems;
use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_assets::ModelAnimations;
use benilla_world::doodad_anim::{
    DoodadAnimHost, DoodadGateSet, DoodadHostEvents, JudgedDoodads, MoverGate, ObjectProp,
};
use benilla_world::ext_shadow::EntityCasts;
use benilla_world::interact::WorldObject;
use benilla_world::model_fade::{ParentModel, MAX_MODEL_CHAIN};
use benilla_world::rig_anim::{
    AnimClock, AnimParked, AnimPlayer, AskedPlace, MovedModels, RigPose,
};
use benilla_world::scene_list::{
    AttachedSlot, AttachmentPose, AttachmentVisibility, DetachedModel, DoodadOrder,
    FrameSceneMember, MapLinkOrder, MapModel, ModelReach, ModelStep, Placed, SceneAnimLinked,
    SceneBounds, SceneCast, SceneKept, SetStep,
};
use benilla_world::schedule::{SceneModels, SceneQueries, WorldWork};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::{SortPortalView, UnitWmoRoom, WmoPortalInstance};
use benilla_world::world_unit::{MovedObject, ObjectHidden};

use crate::occlusion::OcclusionQueries;
use crate::scene_doodads::{DoodadPlace, SceneDoodads};
use crate::scene_list::{self, GroupCulls, SceneCull, SceneRooms, SortView};

/// The scene cull pass (`cull_scene_anim_list`), at the head of [`WorldWork::Scene`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SceneCullSet;

/// The attached-child gate (`gate_attached_children`), after `DoodadGateSet` and before
/// `AnimationSystems`.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttachedGateSet;

/// Marks a GameObject or transport whose model keys fire on the scene animate list (required by
/// `benilla-app`'s `GoAnim` and `Transport`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct SceneKeyedObject;

/// Marks a unit whose model keys fire on the scene animate list (required by `benilla-app`'s
/// `AnimDriver`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct SceneKeyedUnit;

/// Marks a shard emitter whose children take the emitter's animate-list step (required by
/// `benilla-app`'s `ShardEmitter`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct SceneShardEmitter;

/// Marks an individual shard under a [`SceneShardEmitter`] (required by `benilla-app`'s `Shard`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct SceneShard;

/// Marks a dynamic object's area model whose keys fire on the animate list (required by
/// `benilla-app`'s `AreaModel`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct SceneAreaModel;

/// Per-frame stalker-model attachment state populated by `benilla-app`: maps each stalker-model
/// entity to `true` when bare (no model hung on it, `0x792e79`) and `false` when something hangs.
/// Empty when no game is attached.
#[derive(Resource, Default)]
pub struct BareStalkers(pub bevy::ecs::entity::EntityHashMap<bool>);

impl BareStalkers {
    /// Whether `entity` shows the stalker model, and then whether no model hangs on it.
    pub fn bare(&self, entity: Entity) -> Option<bool> {
        self.0.get(&entity).copied()
    }
}

/// Which model one animate-list link is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Model {
    Doodad,
    Object,
    Unit,
    /// A shard emitter: its shards' links, at its own step.
    Shards,
    /// A dynamic object's own model.
    Area,
}

/// The scene's animate list (`[scene+0x28]`, walked from its head at `0x81c9f1`-`0x81c9fd`):
/// rebuilt by each frame's culls and read by `benilla-app`'s key walk.
#[derive(Resource, Default)]
pub struct AnimateList {
    /// This frame's linked models, each with its set step.
    pub linked: Vec<(SetStep, Entity, Model)>,
}

impl AnimateList {
    /// The entities in walk order from the head, for tests.
    pub fn walked(&self) -> Vec<Entity> {
        let mut linked = self.linked.clone();
        linked.sort_unstable_by_key(|&(step, entity, _)| scene_list::walk_key(step, entity));
        linked.into_iter().map(|(_, entity, _)| entity).collect()
    }
}

/// The ammo root's body-seat hide (the `$BWP` latch), composed with the parent link and the
/// attachment record byte by [`gate_attached_children`].
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct SeatHidden;

type CullDoodad = (
    Entity,
    &'static mut DoodadAnimHost,
    Option<&'static DoodadOrder>,
    Option<&'static WorldObject>,
    Option<&'static ObjectProp>,
);

type PlacedGo = (Option<&'static SceneBounds>, Option<&'static UnitWmoRoom>);
type CullGo = (
    Entity,
    &'static GlobalTransform,
    PlacedGo,
    (Has<ObjectHidden>, Has<MovedObject>),
);
type CullUnit = (Entity, &'static GlobalTransform, PlacedGo);

type MapModelKind = (
    Option<&'static MapModel>,
    Option<&'static Children>,
    Has<SceneShardEmitter>,
    Has<SceneAreaModel>,
);

type UnkeyedModel = (
    Entity,
    Option<&'static SceneBounds>,
    Option<&'static UnitWmoRoom>,
    Has<ObjectHidden>,
    &'static GlobalTransform,
    Option<&'static MapLinkOrder>,
    Has<WmoPortalInstance>,
    MapModelKind,
    Has<MovedObject>,
);

pub type UnkeyedFilter = (
    With<SceneAnimLinked>,
    Without<SceneShard>,
    Or<(
        Without<ModelAnimations>,
        Without<AnimPlayer>,
        (Without<SceneKeyedObject>, Without<SceneKeyedUnit>),
    )>,
);

type CullVerdict = (&'static mut SceneKept, Option<&'static mut SceneCast>);
type CullMarks<'w, 's> = (
    Query<'w, 's, &'static mut SceneAnimLinked>,
    Query<'w, 's, CullVerdict>,
    Query<'w, 's, (), With<MoverGate>>,
    Option<Res<'w, BareStalkers>>,
);

type CullState<'w> = (
    ResMut<'w, AnimateList>,
    ResMut<'w, GroupCulls>,
    ResMut<'w, SceneDoodads>,
    ResMut<'w, DoodadHostEvents>,
    Option<ResMut<'w, JudgedDoodads>>,
    Res<'w, EntityCasts>,
    Option<ResMut<'w, scene_list::AnimateSteps>>,
);

/// The culls' half of the scene render's animate list: sets, stops and links the models this
/// frame's culls reach (`0x823f10`), writing each doodad's linked verdict for the gate.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn cull_scene_anim_list(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<ViewDistance>,
    occlusion: Res<OcclusionQueries>,
    sort_portal: Res<SortPortalView>,
    rooms: SceneRooms,
    mut doodads: Query<CullDoodad>,
    gos: Query<
        CullGo,
        (
            With<ModelAnimations>,
            With<AnimPlayer>,
            With<SceneKeyedObject>,
        ),
    >,
    units: Query<
        CullUnit,
        (
            With<ModelAnimations>,
            With<AnimPlayer>,
            With<SceneKeyedUnit>,
            Without<FrameSceneMember>,
        ),
    >,
    unkeyed: Query<UnkeyedModel, UnkeyedFilter>,
    (mut links, mut kept_marks, movers, stalkers): CullMarks<'_, '_>,
    map_orders: Query<&'static MapLinkOrder>,
    placed: AskedPlace,
    mut commands: Commands,
    (
        mut list,
        mut groups,
        mut scene_doodads,
        mut host_events,
        mut judged_doodads,
        casts,
        mut steps,
    ): CullState<'_>,
) {
    if let Some(steps) = steps.as_deref_mut() {
        steps.clear();
    }
    let as_stalker = |entity: Entity, step: ModelStep| {
        let Some(bare) = stalkers.as_deref().and_then(|s| s.bare(entity)) else {
            return step;
        };
        if bare || matches!(step, ModelStep::Set(SetStep::LeftOut(..))) {
            ModelStep::Stop
        } else {
            step
        }
    };
    let Ok((camera, projection)) = camera.single() else {
        return;
    };
    let view = SortView::of_camera(camera);
    let cull = SceneCull::of_camera_with_sort(camera, projection, distance.farclip, &sort_portal);
    let areas = rooms.area_order(&view);
    let list = &mut *list;
    let (mut stopped, mut reached) = (0usize, 0usize);

    list.linked.clear();
    groups.begin(|placement| rooms.stands(placement));
    let mut keep = |entity: Entity, kept: bool, cast: bool| {
        if let Ok((mut k, c)) = kept_marks.get_mut(entity) {
            k.set_if_neq(SceneKept(kept));
            if let Some(mut c) = c {
                c.set_if_neq(SceneCast(cast));
            }
        }
    };
    let eye = camera.translation();
    let mut write_link = |entity: Entity, linked: bool| {
        if let Ok(mut l) = links.get_mut(entity) {
            if l.0 != linked {
                l.0 = linked;
            }
        } else {
            commands.entity(entity).try_insert(SceneAnimLinked(linked));
        }
    };

    scene_doodads.reach(
        &mut host_events,
        |entity| {
            let (_, host, _, object, ..) = doodads.get(entity).ok()?;
            Some(DoodadPlace {
                host,
                map_id: object.map(|o| o.id),
                rides: movers.contains(entity),
            })
        },
        &rooms,
        &view,
        &cull,
        &occlusion,
        &mut groups,
    );
    for i in 0..scene_doodads.reached().len() {
        let entity = scene_doodads.reached()[i];
        let Ok((_, mut host, order, object, prop)) = doodads.get_mut(entity) else {
            continue;
        };
        if let Some((prop, root)) = prop.and_then(|p| Some((p, placed.of(entity)?))) {
            prop.place(&mut host, &root);
        }
        let map_id = object.map(|o| o.id);
        let in_reach = scene_list::doodad_in_reach(&host, &cull);
        let step = if in_reach {
            reached += 1;
            scene_list::doodad_step(
                &host,
                order,
                map_id,
                &view,
                &cull,
                &areas,
                &rooms,
                &occlusion,
                &mut groups,
            )
        } else {
            ModelStep::Stop
        };
        let linked = if let Some(step) = step.set() {
            list.linked.push((step, entity, Model::Doodad));
            true
        } else {
            stopped += 1;
            false
        };
        let kept = step.kept() || (in_reach && !scene_list::doodad_has_lane(&host, map_id, &rooms));
        leave_doodad(&mut host, linked, kept, &mut keep);
        if linked || kept {
            scene_doodads.hold(entity);
        }
    }
    for &entity in scene_doodads.end(judged_doodads.as_deref_mut()) {
        stopped += 1;
        if let Ok((_, mut host, ..)) = doodads.get_mut(entity) {
            leave_doodad(&mut host, false, false, &mut keep);
        }
    }
    for (entity, world, (bounds, room), (hidden, moved)) in &gos {
        let at = Placed::of(bounds, world);
        let link = map_orders.get(entity).copied().unwrap_or_default();
        let step = scene_list::object_step(
            &view,
            &cull,
            &at,
            link,
            room,
            hidden,
            &rooms,
            &occlusion,
            &mut groups,
        );
        let step = as_stalker(entity, step);
        let linked_now = if let Some(step) = step.set() {
            list.linked.push((step, entity, Model::Object));
            true
        } else {
            stopped += 1;
            false
        };
        write_link(entity, linked_now);
        keep(
            entity,
            bounds.is_none() || step.kept(),
            !hidden && casts.takes_object(eye, at.centre, at.radius, moved),
        );
    }
    for (entity, world, (bounds, room)) in &units {
        let world = placed.of(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        let link = map_orders.get(entity).copied().unwrap_or_default();
        let step = scene_list::object_step(
            &view,
            &cull,
            &at,
            link,
            room,
            false,
            &rooms,
            &occlusion,
            &mut groups,
        );
        let step = as_stalker(entity, step);
        let linked_now = if let Some(step) = step.set() {
            list.linked.push((step, entity, Model::Unit));
            true
        } else {
            stopped += 1;
            false
        };
        write_link(entity, linked_now);
        keep(
            entity,
            bounds.is_none() || step.kept(),
            casts.takes(eye, at.centre, at.radius),
        );
    }
    for (entity, bounds, room, hidden, world, link, building, kind, moved) in &unkeyed {
        let (model, shards, emits, area) = kind;
        let world = placed.of(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        if building {
            write_link(entity, !hidden);
            keep(
                entity,
                !hidden,
                !hidden && casts.takes_object(eye, at.centre, at.radius, true),
            );
            continue;
        }
        let link = link.copied().unwrap_or_default();
        let reach = model.map_or(ModelReach::Near, |m| m.reach);
        let step = scene_list::reach_step(
            &view,
            &cull,
            &at,
            link,
            room,
            hidden,
            &rooms,
            &occlusion,
            &mut groups,
            reach,
        );
        let step = as_stalker(entity, step);
        write_link(entity, step.set().is_some() || reach == ModelReach::SelfSet);
        if let (Some(steps), Some(step)) = (steps.as_deref_mut(), step.set()) {
            steps.link(entity, step);
        }
        if area {
            if let Some(step) = step.set() {
                list.linked.push((step, entity, Model::Area));
            }
        }
        if emits {
            for &shard in shards.into_iter().flatten() {
                write_link(shard, step.set().is_some());
            }
            if let Some(step) = step.set() {
                list.linked.push((step, entity, Model::Shards));
            }
        }
        keep(
            entity,
            bounds.is_none() || step.kept(),
            !hidden && !emits && casts.takes_object(eye, at.centre, at.radius, moved),
        );
    }
    if let Some(steps) = steps.as_deref_mut() {
        for &(step, entity, _) in &list.linked {
            steps.link(entity, step);
        }
    }
    let (queries, volume_hits, buffer_hits) = occlusion.query_counts();
    trace!(
        "scene keys: {} models judged, of {} resident doodads {} visited and {} walked for their lane, {} linked, {} stopped, occlusion queries {} calls, {} volume, {} buffer, {} building groups judged",
        scene_doodads.reached().len()
            + gos.iter().len()
            + units.iter().len()
            + unkeyed.iter().len(),
        scene_doodads.resident(),
        scene_doodads.reached().len(),
        reached,
        list.linked.len(),
        stopped,
        queries,
        volume_hits,
        buffer_hits,
        groups.computed(),
    );
}

fn leave_doodad(
    host: &mut Mut<DoodadAnimHost>,
    linked: bool,
    kept: bool,
    keep: &mut impl FnMut(Entity, bool, bool),
) {
    if host.kept != kept {
        host.kept = kept;
        for &batch in host.batches() {
            keep(batch, kept, false);
        }
    }
    if host.linked != linked {
        host.linked = linked;
    }
}

/// Holds an attached child model's pose, keys and draw while its parent reads outside the scene
/// animate list or the parent's attachment record byte is zero (`0x82e550` -> `0x82e608`).
#[allow(clippy::type_complexity)]
pub fn gate_attached_children(
    mut commands: Commands,
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    mut children: Query<
        (
            Entity,
            Option<&mut Visibility>,
            (Has<AnimPlayer>, Has<RigPose>),
            Has<AnimParked>,
            Option<&SeatHidden>,
        ),
        (
            With<ParentModel>,
            Without<DetachedModel>,
            Or<(With<Visibility>, With<AnimPlayer>, With<RigPose>)>,
        ),
    >,
    links: Query<&SceneAnimLinked>,
    hosts: Query<&DoodadAnimHost>,
    parents: Query<&ParentModel>,
    slots: Query<&AttachedSlot>,
    detached: Query<&DetachedModel>,
    tracks: Query<(
        &AttachmentVisibility,
        Option<&AnimPlayer>,
        Option<&ModelAnimations>,
    )>,
) {
    let now = time.elapsed_secs_f64();
    let now_ms = anim_clock.as_deref().map(|c| c.now_ms);
    for (entity, vis, (player, pose), parked, seat) in &mut children {
        let mut at = entity;
        let mut linked = true;
        let mut shown = true;
        for _ in 0..MAX_MODEL_CHAIN {
            if let Ok(host) = hosts.get(at) {
                linked = host.linked;
                break;
            }
            if let Ok(link) = links.get(at) {
                linked = link.0;
                break;
            }
            if detached.get(at).is_ok() {
                linked = true;
                break;
            }
            let Ok(parent) = parents.get(at) else {
                break;
            };
            let edge = if shown {
                slots.get(at).ok().zip(tracks.get(parent.0).ok())
            } else {
                None
            };
            if let Some((slot, (track, p_player, p_anims))) = edge {
                shown = slot_shown(
                    track,
                    AttachmentPose {
                        player: p_player,
                        animations: p_anims,
                    },
                    slot.0,
                    now_ms,
                    now,
                );
            }
            at = parent.0;
        }
        let live = linked && shown;
        if let Some(mut vis) = vis {
            let want = if live && seat.is_none() {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if *vis != want {
                *vis = want;
            }
        }
        if player || pose {
            match (live, parked) {
                (true, true) => {
                    commands.entity(entity).remove::<AnimParked>();
                }
                (false, false) => {
                    commands.entity(entity).insert(AnimParked);
                }
                _ => {}
            }
        }
    }
}

/// Whether a parent's attachment record byte for `slot` reads nonzero at the record bone's
/// sequence and clip time (`0x82e5a1`-`0x82e5ab`, `0x82e550`, `0x82e608`).
fn slot_shown(
    tracks: &AttachmentVisibility,
    pose: AttachmentPose<'_>,
    slot: u16,
    now_ms: Option<i64>,
    shared_now: f64,
) -> bool {
    if tracks.0.is_empty() {
        return true;
    }
    let clock = pose.bone_play_at(tracks.0.bone(slot), now_ms, shared_now);
    tracks.0.shown(slot, clock.seq, clock.time, shared_now)
}

/// Registers the scene cull (`cull_scene_anim_list`) and attached-child gate
/// (`gate_attached_children`).
pub struct SceneCullPlugin;

impl Plugin for SceneCullPlugin {
    fn build(&self, app: &mut App) {
        plugin(app);
    }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<AnimateList>()
        .init_resource::<scene_list::AnimateSteps>()
        .init_resource::<MovedModels>()
        .init_resource::<GroupCulls>()
        .init_resource::<OcclusionQueries>()
        .init_resource::<SortPortalView>()
        .init_resource::<SceneDoodads>()
        .init_resource::<DoodadHostEvents>()
        .init_resource::<JudgedDoodads>()
        .init_resource::<EntityCasts>()
        .add_systems(
            PostUpdate,
            cull_scene_anim_list
                .in_set(SceneCullSet)
                .in_set(WorldWork::Scene)
                .after(SceneModels)
                .after(SceneQueries)
                .after(bevy::camera::CameraUpdateSystems)
                .before(AnimationSystems)
                .before(DoodadGateSet),
        )
        .add_systems(
            PostUpdate,
            gate_attached_children
                .in_set(AttachedGateSet)
                .in_set(WorldWork::Scene)
                .after(DoodadGateSet)
                .before(AnimationSystems),
        );
}

/// What the scene cull reads besides the camera and the models, for a harness that runs it.
#[cfg(feature = "test-support")]
pub fn init_cull(world: &mut World) {
    world.init_resource::<Assets<benilla_assets::WmoModel>>();
    world.init_resource::<ViewDistance>();
    world.init_resource::<AnimateList>();
    world.init_resource::<GroupCulls>();
    world.init_resource::<OcclusionQueries>();
    world.init_resource::<SortPortalView>();
    world.init_resource::<SceneDoodads>();
    world.init_resource::<DoodadHostEvents>();
    world.init_resource::<JudgedDoodads>();
    world.init_resource::<EntityCasts>();
}
