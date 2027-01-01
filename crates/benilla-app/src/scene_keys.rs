//! The frame's unit, GameObject and placed-doodad animation keys, fired in one walk of the scene's
//! animate list ([`benilla_world::scene_list`]): the scene's time advance (`0x81c9c0` at
//! `0x79ac08`) walks it from the head (`0x81c9f1`-`0x81c9fd`) after the world update whose room
//! walk set this frame's views, and the animate (`0x821a20` at `0x79ac13`) drains it at the
//! frame's end (`0x821c09`-`0x821c28`), so each frame's culls rebuild it. A cull sets a model
//! animating by head-linking it only while unlinked (`0x823f10`, `0x823f35`-`0x823f4b`), so the
//! walk runs the reverse of this frame's set order; a cull stops a model by unlinking it
//! (`0x823f5c`-`0x823f7c`), and a despawned model unlinks. A model no cull reaches is not set,
//! so it is unlinked and fires nothing this frame. A doodad in a chunk
//! or exterior group whose box fails the frustum (`0x799df5`, `0x79a205`) gets no cull call, and
//! one the culls keep is set only while its distance fade is above zero (`0x791daf`, `0x791e1f`,
//! `0x791e28`): the def flag `0x800` (`0x791d65`/`0x791d6a`, from MDDF flag `0x1` at
//! `0x7beda0`/`0x7beda6`) skips the feather at alpha 1.0 (`0x791d5a`), and the objectFade bit clear
//! (`0x791d50`/`0x791d5f`, #585) skips the fade. One whose fade level is below the class of the
//! chunk, bucket or room that comes to it (`0x7999bc`, `0x798821`, `0x799bb2`) is not reached
//! through it. The room walk's 10 yd test runs for every interior
//! doodad before its view test, so one past 10 yd that a view keeps is stopped and set again
//! (`0x799c2f` with 0, `0x799ca8` -> `0x791e33`) while its fade is above zero and relinks at the
//! head each frame. The three write one [`AnimSoundEvent`] stream, whose order is the order the router
//! plays the one-shots, starts the models' loops and draws a kit's file from the one random stream.
//!
//! Within a lane the walk runs 12340's set order backwards: a bucket's objects in map entity list
//! order (`0x7b5590`, reversed by the bucket's head link at `0x792f46`); an exterior group's
//! doodads by cull bucket, the map object defs' prepare order (`0x7b6110` at `0x7b6412`), group
//! (`0x7bde50`) and MODR order (`0x7bf740`); each portal walk's visited groups tail-link into the
//! room walk's list in visit order (`0x799310`, tail-linked at `0x799366`), the second containing
//! placement (`0xcd87a0`, a moved one) walked at `0x79a99e` ahead of the viewer's (`0xcd87a4`) at
//! `0x79aa2c`, both before the sort-table cull (`0x79aa56`), which walks on from each exterior
//! group it keeps (`0x79a160` -> `0x7b3a10`): those rooms take that group's bucket and place. Each
//! group's MODR list and its entity link list (`0x7c1ff0` head-links GameObjects and tail-links
//! units, refilled on a move past `0x780240` at `0x7c2f80`) order the room lanes. The sorted-models
//! pass walks in its culled list order (`0x793450`), interior-linked objects in map entity list
//! order (`0x792ee1`) and rejected ones per bucket in reverse map entity list order (`0x793205`).
//! The chunk lane sets a map doodad from the first chunk in the walk that lists it in its MCRF
//! (`0x799d40` -> `0x799980`), whose 4×4 block rect overlaps the frustum corners' chunk rect
//! (`0x7d6ccc` -> `0x7d6690`), ordered by the areas' distance order (`0x7b5950`), the chunk's place
//! in its area's walk (`0x7d6bf0`), which `0x792d80` tail-links into the bucket list (`0x6ded60`),
//! then its MCRF index (`0x7c6150` tail-links).
//!
//! A transport's model is a world object too, its keys the doodad callback's (`0x7bd5a0`): a
//! tram's `$DSL`/`$DSO` and the ship keys (`$EWT`, `$EAC`, `$EMV`, `$EDC`) its object effects
//! take ([`crate::sound::object_effect`]).
//!
//! A doodad's key is a `$DSL`/`$DSO`/`$SND` on its own idle sequence: a lamp's hum, a campfire's
//! crackle. The reference arms every placed doodad but scans an event track only for a model in
//! the animate list: a cull that visits the doodad sets it when its sphere is in view or within
//! 10 yd (`0x799a79`, `0x7988fc`, `0x799c18`) and stops it beyond (`0x823f10` with 0), while the
//! scene add skips a kept one past its distance fade (`0x791daf`, `0x791e1f`, `0x791e28`). That
//! list membership is the doodad gate's animate edge too: a linked host's park marker is absent, so
//! one rejected inside 10 yd keeps animating and firing its keys. A
//! doodad outside the list fires nothing and starts no loop. A bind-posed model with a sound
//! marker is armed too (`doodad_anim::spawn_anim_host`). A loop ends only by `$DSE` or the doodad's
//! teardown, so a campfire behind the camera keeps sounding.
//!
//! A doodad's scan window is one frame wide off the absolute scene clock, which the reference
//! advances whether or not the model is linked, with no persisted cursor: markers and pass ends
//! crossed while unlinked are lost, its sequence runs on, and on its first walk back any model scans
//! this frame's step alone ([`benilla_world::rig_anim::AnimPlayer::walk_callbacks`]).

use bevy::app::AnimationSystems;
use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_world::doodad_anim::{
    DoodadAnimHost, DoodadGateSet, HostSequence, MoverGate, ObjectProp,
};
use benilla_world::ext_shadow::EntityCasts;
use benilla_world::interact::WorldObject;
use benilla_world::model_fade::{DespawnFade, ParentModel};
#[cfg(test)]
use benilla_world::rig_anim::ArmParams;
use benilla_world::rig_anim::{AnimClock, AnimParked, AnimPlayer, RigPose, WalkedCompletion};
use benilla_world::scene_doodads::{DoodadPlace, SceneDoodads};
use benilla_world::scene_list::{
    self, AttachedSlot, AttachmentPose, AttachmentVisibility, DetachedModel, DoodadOrder,
    MapLinkOrder, MapModel, ModelReach, ModelStep, Placed, SceneAnimLinked, SceneBounds, SceneCast,
    SceneCull, SceneKept, SceneRooms, SetStep, SortView,
};
use benilla_world::schedule::{SceneModels, WorldWork};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::{UnitWmoRoom, WmoPortalInstance};
use benilla_world::world_unit::{MovedObject, ObjectHidden};

use crate::creature_anim::events::{fire_clip_event, KeyOut, ScannedUnit};
use crate::creature_anim::{AnimDriver, AnimSoundEvent, EventFrame};
use crate::entities::dest_fx::{AreaModel, Shard, ShardEmitter};
use crate::entities::destructible::BuildingDoodad;
use crate::entities::mount::MountBody;
use crate::entities::spell_fx::FxAttached;
use crate::entities::{AppliedArtKit, HeldAttached, StalkerModel};
use crate::go_anim::{GoAnim, GoStateDispatch, ScannedGo};
use crate::quest_markers::QuestMarkerRoot;
use crate::transport::Transport;
use crate::vehicle::SeatRide;
use benilla_assets::ModelAnimations;
use benilla_session::net::GuidIndex;

/// Per doodad host: its player and the frame its fired keys resolve in.
type ScannedDoodad = (
    Entity,
    &'static ModelAnimations,
    &'static mut AnimPlayer,
    &'static GlobalTransform,
    Option<&'static RigPose>,
);

/// Per doodad host the culls judge: its sphere and the map placement id its chunks' MCRF lists
/// name.
type CullDoodad = (
    Entity,
    &'static mut DoodadAnimHost,
    Option<&'static DoodadOrder>,
    Option<&'static WorldObject>,
    Option<&'static ObjectProp>,
);

/// Per GameObject: its model box and sphere and its room, which place it in the scene's culls.
type PlacedGo = (Option<&'static SceneBounds>, Option<&'static UnitWmoRoom>);

/// What the cull reads of a GameObject: its marks say whether it is hidden, and moved from its spot.
type CullGo = (
    Entity,
    &'static GlobalTransform,
    PlacedGo,
    (Has<ObjectHidden>, Has<MovedObject>),
);
/// What the cull reads of a unit.
type CullUnit = (Entity, &'static GlobalTransform, PlacedGo);
/// The objects whose model keys fire: the animated types, and the transports (`0x7bd5a0`).
pub(crate) type KeyedGo = Or<(With<GoAnim>, With<Transport>)>;
/// The keyed objects whose keys still find an object; a transport's go to the map's callback.
type HeardGo = (KeyedGo, Or<(Without<DespawnFade>, With<Transport>)>);
/// The units whose keys still find an object, of the world's scene alone: a model frame's units
/// are on its own scene's list, never the world's.
type HeardUnit = (
    Without<DespawnFade>,
    Without<benilla_world::scene_list::FrameSceneMember>,
);
/// A visual the keyed walks do not cover (a static GameObject, a transport's WMO hull): its box,
/// room and frame for the membership test its emitters and ribbons read.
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
/// What hangs on a body showing the stalker model.
type StalkerModels = (
    Option<&'static HeldAttached>,
    Option<&'static FxAttached>,
    Option<&'static AppliedArtKit>,
);
/// The bodies showing the stalker model, and the models attached to them: what each wears, a
/// passenger on one of its seats and a quest mark over it, which all count (`0x792e79` reads the
/// attached list that `0x831630` links each into).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Stalkers<'w, 's> {
    models: Query<'w, 's, StalkerModels, With<StalkerModel>>,
    riders: Query<'w, 's, &'static SeatRide>,
    marks: Query<'w, 's, &'static QuestMarkerRoot>,
    index: Option<Res<'w, GuidIndex>>,
}

impl Stalkers<'_, '_> {
    /// Whether `entity` shows the stalker model, and then whether no model hangs on it.
    fn bare(&self, entity: Entity) -> Option<bool> {
        let (held, fx, kit) = self.models.get(entity).ok()?;
        let hung = held.is_some_and(HeldAttached::any_attached)
            || fx.is_some_and(FxAttached::any_attached)
            || kit.is_some_and(AppliedArtKit::any_attached)
            || self.riders.iter().any(|r| r.hung_on() == Some(entity))
            || self.index.as_ref().is_some_and(|index| {
                let marked = |guid: u64| index.0.get(&guid) == Some(&entity);
                self.marks.iter().any(|m| m.hung_on().is_some_and(marked))
            });
        Some(!hung)
    }
}

/// A map model's cull facts, and the two kinds whose keys play: a shard emitter's shards and a
/// dynamic object's own model. A missile sets no event callback, and an effect placed by position
/// has no target for its own to play at (`0x6f7b2c`), so neither has a key to fire.
type MapModelKind = (
    Option<&'static MapModel>,
    Option<&'static Children>,
    Has<ShardEmitter>,
    Has<AreaModel>,
);
/// A shard or a dynamic object's own model, whose keys play.
type KeyedMapModel = Or<(With<Shard>, With<AreaModel>)>;

/// The map models' emitters and parents for [`fire_scene_anim_keys`].
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct KeyedMapModels<'w, 's> {
    emitters: Query<'w, 's, &'static Children, With<ShardEmitter>>,
    parents: Query<'w, 's, &'static ChildOf>,
}
/// The unkeyed visuals are those the two keyed walks skip: no animations or player, or a
/// GameObject neither keyed nor driven and a unit without a driver. A shard takes its emitter's
/// step.
pub(crate) type UnkeyedFilter = (
    With<SceneAnimLinked>,
    Without<Shard>,
    Or<(
        Without<ModelAnimations>,
        Without<AnimPlayer>,
        (Without<GoAnim>, Without<Transport>, Without<AnimDriver>),
    )>,
);

/// Which model one animate-list link is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Model {
    Doodad,
    Object,
    Unit,
    /// A shard emitter: its shards' links, at its own step.
    Shards,
    /// A dynamic object's own model.
    Area,
}

/// The scene's animate list (`[scene+0x28]`, walked from its head at `0x81c9f1`-`0x81c9fd`):
/// rebuilt by each frame's culls, which head-link every model they set (`0x823f10` at
/// `0x823f3b`-`0x823f4b`) and unlink a stopped one (`0x823f5c`-`0x823f7c`), and drained by the
/// animate at the frame's end (`0x821c09`-`0x821c28`), each drained model's lighting set up there
/// (`0x831af0` at `0x821c20`; not ported: the material lights the parts).
/// The vector holds this frame's linked
/// models as the culls set them; the walk orders the ones whose keys fire ([`walk_key`]). The next
/// frame's culls clear and rebuild it.
#[derive(Resource, Default)]
pub(crate) struct AnimateList {
    /// This frame's linked models, each with its set step.
    linked: Vec<(SetStep, Entity, Model)>,
    /// The shards' keys so far, of which every fourth may play (`0x7f9d8d`).
    shard_keys: u32,
    /// The keys the walk fired this frame, and each firing model's run of them.
    fired: Vec<AnimSoundEvent>,
    runs: Vec<(SetStep, Entity, Model, std::ops::Range<usize>)>,
    /// The entities walked on the last frame (including individual shards), for tests.
    #[cfg(test)]
    walked_last: bevy::ecs::entity::EntityHashSet,
}

impl AnimateList {
    /// The entities in walk order from the head, for tests.
    #[cfg(test)]
    fn walked(&self) -> Vec<Entity> {
        let mut linked = self.linked.clone();
        linked.sort_unstable_by_key(|&(step, entity, _)| walk_key(step, entity));
        linked.into_iter().map(|(_, entity, _)| entity).collect()
    }

    /// Whether `entity` was walked on the last frame, for tests.
    #[cfg(test)]
    pub(crate) fn remembers(&self, entity: Entity) -> bool {
        self.walked_last.contains(&entity)
    }

    /// Resets the shard event counter after setup frames, for tests.
    #[cfg(test)]
    pub(crate) fn reset_shard_keys(&mut self) {
        self.shard_keys = 0;
    }
}

/// A linked model's place in the walk from the head: the reverse of set order (`0x823f10` links at
/// the head), ties carried by [`SetStep`] and entity.
fn walk_key(step: SetStep, entity: Entity) -> std::cmp::Reverse<(SetStep, Entity)> {
    scene_list::walk_key(step, entity)
}

/// The verdicts a cull leaves on a model: kept for the draw, and reaching a shadow map.
type CullVerdict = (&'static mut SceneKept, Option<&'static mut SceneCast>);

/// The marks the culls write on a model, and the models a mark of their own judges.
type CullMarks<'w, 's> = (
    Query<'w, 's, &'static mut SceneAnimLinked>,
    Query<'w, 's, CullVerdict>,
    Query<'w, 's, (), With<MoverGate>>,
    Stalkers<'w, 's>,
);

/// What the culls keep from frame to frame, and the list's steps for the readers outside the key
/// walk (the lamp grid's filing order).
type CullState<'w> = (
    ResMut<'w, AnimateList>,
    ResMut<'w, scene_list::GroupCulls>,
    ResMut<'w, SceneDoodads>,
    Res<'w, EntityCasts>,
    Option<ResMut<'w, scene_list::AnimateSteps>>,
);

/// The culls' half of the scene render's animate list: sets, stops and links the models this
/// frame's culls reach (`0x823f10`), writing each doodad's linked verdict for the gate. In 12340
/// the sort-table cull (`0x79a790` at `0x79aa56`) and the room walk (`0x79a260` at `0x79ab2a`)
/// run before the sorted models (`0x793450` at `0x79ab2f`); this half runs after benilla's
/// `SceneModels` and stamps every set with its [`SetStep`], ahead of the animation advance, and the
/// key walk runs over the list it leaves. What it keeps for the draw it leaves as [`SceneKept`].
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn cull_scene_anim_list(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<ViewDistance>,
    occlusion: Res<benilla_world::occlusion::OcclusionQueries>,
    sort_portal: Res<benilla_world::wmo_portal::SortPortalView>,
    rooms: SceneRooms,
    mut doodads: Query<CullDoodad>,
    gos: Query<CullGo, (With<ModelAnimations>, With<AnimPlayer>, KeyedGo)>,
    // A model frame's units are on its own scene's list, never the world's.
    units: Query<
        CullUnit,
        (
            With<ModelAnimations>,
            With<AnimPlayer>,
            With<AnimDriver>,
            Without<benilla_world::scene_list::FrameSceneMember>,
        ),
    >,
    unkeyed: Query<UnkeyedModel, UnkeyedFilter>,
    (mut links, mut kept_marks, movers, stalkers): CullMarks<'_, '_>,
    map_orders: Query<&'static MapLinkOrder>,
    placed: benilla_world::rig_anim::AskedPlace,
    mut commands: Commands,
    (mut list, mut groups, mut scene_doodads, casts, mut steps): CullState<'_>,
) {
    // The animate drained the list at the last frame's end (`0x821c09`-`0x821c28`).
    if let Some(steps) = steps.as_deref_mut() {
        steps.clear();
    }
    // The stalker model with no model hung on it goes to the left-out list ahead of every test
    // (`0x792e6e`, `0x792e79`, `0x792edb`), and that list's pass stops one whatever hangs on it
    // (`0x7934d8` -> `0x79354d`). Indoors 12340 draws a bare one once (`docs/DEVIATIONS.md`).
    let as_stalker = |entity: Entity, step: ModelStep| {
        let Some(bare) = stalkers.bare(entity) else {
            return step;
        };
        if bare || matches!(step, ModelStep::Set(SetStep::LeftOut(..))) {
            ModelStep::Stop
        } else {
            step
        }
    };
    // No world camera, no world scene render and no animate list: a rig harness's units fire in
    // the key walk while their park lets them animate.
    let Ok((camera, projection)) = camera.single() else {
        return;
    };
    let view = SortView::of_camera(camera);
    // The culls' sphere tests, through the clip matrix the frame's room walk flooded with; the
    // sort table's cull uses the portal-view rect or is cleared when indoors with no view.
    let cull = SceneCull::of_camera_with_sort(camera, projection, distance.farclip, &sort_portal);
    // The resident areas' distance order (`0x7b5950`), once for the frame's chunk-lane ties.
    let areas = rooms.area_order(&view);
    let list = &mut *list;
    let (mut stopped, mut reached) = (0usize, 0usize);

    // `0x821a20` drains the list after the frame's advance (`0x821c09`-`0x821c28`), so this
    // frame's culls start from an empty list and link every model they set anew. A model keeps its
    // track memory until the cull below judges whether it stays linked.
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

    // The culls' 10 yd rule (`0x799a79`, `0x7988fc`, `0x799c18`) is the doodad gate's verdict: a
    // linked host animates and fires, an unlinked one stops, and one no cull reaches is unlinked.
    // Only the doodads of the chunks and groups the culls kept are visited (`0x799e3f`, `0x79a242`,
    // `0x799b70`).
    scene_doodads.reach(
        |entity| {
            let (_, host, _, object, ..) = doodads.get(entity).ok()?;
            Some(DoodadPlace {
                host,
                // A map doodad's host carries its MDDF unique id as its WorldObject id, the id its
                // chunks' MCRF lists name.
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
        // `0x799c2f` stops and `0x791e33` sets again in one frame: the list carries only the set
        // at its step, and the gate sees no stop edge (`0x823f10` links and unlinks).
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
    // What the last cull left linked or kept and this one does not reach: the animate drained its
    // link at the last frame's end (`0x821c09`-`0x821c28`).
    for &entity in scene_doodads.end() {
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
    // A unit is a map entity on the GameObjects' cull path: the culls' sphere tests (`0x793060`,
    // `0x793270`) or the sorted-models pass within 33.3 yd (`0x793450`), on this frame's room walk.
    for (entity, world, (bounds, room)) in &units {
        // A mount hangs under its rider, whose place alone the pre-animate sets (`0x71fed0`).
        let world = placed.of(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        let link = map_orders.get(entity).copied().unwrap_or_default();
        // A unit never carries the hidden flag: the two 12340 writers hide GameObjects or the spell cursor object.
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
    // The remaining attached visuals and the map models: their effects follow the same membership.
    for (entity, bounds, room, hidden, world, link, building, kind, moved) in &unkeyed {
        let (model, shards, emits, area) = kind;
        // One hung on a bone stands where its parents do this frame.
        let world = placed.of(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        // A WMO object is a placement, no map entity (`0x711a10`): the culls judge its groups.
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
        // A missile is set in its own step already, whatever the culls say (`0x701ed7`).
        write_link(entity, step.set().is_some() || reach == ModelReach::SelfSet);
        // Its lights are filed at its place in the list, keyed or not.
        if let (Some(steps), Some(step)) = (steps.as_deref_mut(), step.set()) {
            steps.link(entity, step);
        }
        if area {
            if let Some(step) = step.set() {
                list.linked.push((step, entity, Model::Area));
            }
        }
        if emits {
            // Its callback sets each shard in turn (`0x7fb375`), at the emitter's step.
            for &shard in shards.into_iter().flatten() {
                write_link(shard, step.set().is_some());
            }
            if let Some(step) = step.set() {
                list.linked.push((step, entity, Model::Shards));
            }
        }
        // The shadow gather skips an entity with no model, the emitter's (`0x7bba55`).
        keep(
            entity,
            bounds.is_none() || step.kept(),
            !hidden && !emits && casts.takes_object(eye, at.centre, at.radius, moved),
        );
    }
    // The keyed models' steps for the readers outside the key walk.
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

/// Leaves the frame's verdict on a placed doodad's host and its batches.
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

/// The props of a destructible building's state sets, with the sequence each asks for.
type BuildingProps<'w, 's> =
    Query<'w, 's, (&'static mut BuildingDoodad, &'static mut HostSequence)>;

/// A doodad's completion callback: a building set's finish handler, then the model's own roll,
/// which a handler's arm leaves nothing to do (`0x831fc0`).
#[allow(clippy::too_many_arguments)] // the walk's completion context
fn end_doodad_pass(
    sets: &mut BuildingProps,
    entity: Entity,
    ended: WalkedCompletion,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    clock: &AnimClock,
) {
    if let Ok((mut set, mut request)) = sets.get_mut(entity) {
        set.finish(&ended, &mut request, player, anims, catalog, rng, clock);
    }
    player.default_variation_rearm(ended, anims, rng, clock);
}

/// Fires the keys each linked unit, GameObject and placed doodad crossed this frame, in the
/// animate list's order, over the list the frame's culls left: each model's keys are gathered as
/// it is scanned, and only the models that fired any are put in walk order.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn fire_scene_anim_keys(
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    camera: Query<(Entity, &GlobalTransform, &Projection), With<WorldCamera>>,
    // A key's callback drops the key of an object that is gone, its model still fading (`0x734a58`, `0x70cad7`).
    mut queries: ParamSet<(
        Query<ScannedDoodad>,
        Query<(ScannedGo, PlacedGo, Has<ObjectHidden>), HeardGo>,
        Query<(ScannedUnit, Option<&MountBody>), HeardUnit>,
        Query<ScannedGo, KeyedMapModel>,
        Query<(Entity, &DoodadAnimHost, &ModelAnimations, &mut AnimPlayer), With<MoverGate>>,
    )>,
    gone: Query<(), With<DespawnFade>>,
    map_models: KeyedMapModels,
    placed: benilla_world::rig_anim::KeyPlace,
    mut list: ResMut<AnimateList>,
    mut out: MessageWriter<AnimSoundEvent>,
    mut go_dispatch: Option<MessageWriter<GoStateDispatch>>,
    mut rng: Option<ResMut<benilla_assets::AnimRng>>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
    mut ended: Option<ResMut<EndedUnits>>,
    mut building_sets: BuildingProps,
) {
    let mut unheard = EndedUnits::default();
    let ended = ended.as_deref_mut().unwrap_or(&mut unheard);
    ended.0.clear();
    let catalog = anim_data.as_deref().map(|d| &d.0);
    let clock = anim_clock.map_or_else(|| AnimClock::from_time(&time), |c| *c);
    let (now_ms, dt_ms) = (clock.now_ms, clock.dt_ms);
    let mut fallback_rng = benilla_assets::AnimRng::default();
    let rng: &mut benilla_assets::AnimRng = rng.as_deref_mut().unwrap_or(&mut fallback_rng);
    let list = &mut *list;
    // No world camera, no world scene render and no animate list: a rig harness's units fire
    // while their park lets them animate.
    if camera.single().is_err() {
        for ((entity, anims, mut player, drv, parked, world, pose, _), mount) in &mut queries.p2() {
            if parked || mount.is_some_and(|m| gone.contains(m.host)) {
                continue;
            }
            let world = placed.of(entity).unwrap_or(*world);
            let root = pose.and_then(|p| placed.frame(p));
            let frame = EventFrame {
                world: &world,
                rig: pose.zip(root.as_ref()),
            };
            walk_unit_events(
                entity,
                anims,
                &mut player,
                &drv,
                now_ms,
                dt_ms,
                &frame,
                &mut out,
                ended,
            );
        }
        return;
    }
    let AnimateList {
        linked,
        shard_keys,
        fired,
        runs,
        #[cfg(test)]
        walked_last,
    } = list;
    fired.clear();
    runs.clear();
    #[cfg(test)]
    walked_last.clear();
    for &(step, entity, model) in linked.iter() {
        let from = fired.len();
        match model {
            Model::Doodad => {
                #[cfg(test)]
                walked_last.insert(entity);
                if let Ok((entity, anims, mut player, world, pose)) = queries.p0().get_mut(entity) {
                    let world = placed.of(entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.frame(p));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    player.walk_callbacks(
                        anims,
                        now_ms,
                        dt_ms,
                        true,
                        |key| {
                            if let Some(clip) = anims.clip(key.clip_idx) {
                                if let Some(ev) = clip.events.get(key.event_idx) {
                                    fire_clip_event(clip, entity, ev, &frame, fired);
                                }
                            }
                        },
                        |p, comp, cb_clock| {
                            let set = &mut building_sets;
                            end_doodad_pass(set, entity, comp, p, anims, catalog, rng, cb_clock);
                        },
                    );
                }
            }
            Model::Object => {
                #[cfg(test)]
                walked_last.insert(entity);
                if let Ok(((entity, anims, mut player, go, _, world, pose), _, _)) =
                    queries.p1().get_mut(entity)
                {
                    let world = placed.of(entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.frame(p));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    let mut go = go;
                    player.walk_callbacks(
                        anims,
                        now_ms,
                        dt_ms,
                        true,
                        |key| {
                            if let Some(clip) = anims.clip(key.clip_idx) {
                                if let Some(ev) = clip.events.get(key.event_idx) {
                                    fire_clip_event(clip, entity, ev, &frame, fired);
                                }
                            }
                        },
                        |p, comp, cb_clock| {
                            if let (Some(go), Some(dispatch)) =
                                (go.as_deref_mut(), go_dispatch.as_mut())
                            {
                                crate::go_anim::on_go_completion(
                                    entity, comp, go, p, anims, rng, catalog, cb_clock, dispatch,
                                );
                            } else {
                                p.default_variation_rearm(comp, anims, rng, cb_clock);
                            }
                        },
                    );
                }
            }
            Model::Shards => {
                // The emitter head-links its shards oldest first, so the newest is walked first.
                let shards: Vec<Entity> = map_models
                    .emitters
                    .get(entity)
                    .into_iter()
                    .flatten()
                    .rev()
                    .copied()
                    .collect();
                for shard in shards {
                    if let Ok((s_entity, anims, mut player, _, _, world, pose)) =
                        queries.p3().get_mut(shard)
                    {
                        #[cfg(test)]
                        walked_last.insert(s_entity);
                        let world = placed.of(s_entity).unwrap_or(*world);
                        let root = pose.and_then(|p| placed.frame(p));
                        let frame = EventFrame {
                            world: &world,
                            rig: pose.zip(root.as_ref()),
                        };
                        walk_model_events(
                            s_entity,
                            anims,
                            &mut player,
                            now_ms,
                            dt_ms,
                            &frame,
                            fired,
                        );
                    }
                }
            }
            Model::Area => {
                if let (Ok((m_entity, anims, mut player, _, _, world, pose)), Ok(object)) =
                    (queries.p3().get_mut(entity), map_models.parents.get(entity))
                {
                    #[cfg(test)]
                    walked_last.insert(m_entity);
                    if gone.contains(object.parent()) {
                        continue;
                    }
                    let world = placed.of(m_entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.frame(p));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    let keys = &mut AreaKeys {
                        object: object.parent(),
                        out: fired,
                    };
                    walk_model_events(m_entity, anims, &mut player, now_ms, dt_ms, &frame, keys);
                }
            }
            Model::Unit => {
                #[cfg(test)]
                walked_last.insert(entity);
                if let Ok(((entity, anims, mut player, drv, _, world, pose, _), mount)) =
                    queries.p2().get_mut(entity)
                {
                    // A mount's keys are its rider's.
                    if mount.is_some_and(|m| gone.contains(m.host)) {
                        continue;
                    }
                    let world = placed.of(entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.frame(p));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    walk_unit_events(
                        entity,
                        anims,
                        &mut player,
                        &drv,
                        now_ms,
                        dt_ms,
                        &frame,
                        fired,
                        ended,
                    );
                }
            }
        }
        if fired.len() > from {
            runs.push((step, entity, model, from..fired.len()));
        }
    }
    // No map cull lists a prop riding a mover, so no list step orders it: one its mover draws rolls
    // its variation at its pass ends (`0x831fc0`) after the list.
    for (entity, host, anims, mut player) in &mut queries.p4() {
        if host.active {
            player.walk_callbacks(
                anims,
                now_ms,
                dt_ms,
                false,
                |_| {},
                |p, end, walk| {
                    end_doodad_pass(
                        &mut building_sets,
                        entity,
                        end,
                        p,
                        anims,
                        catalog,
                        rng,
                        walk,
                    );
                },
            );
        }
    }
    runs.sort_unstable_by_key(|(step, entity, ..)| walk_key(*step, *entity));
    for (_, _, model, run) in runs.iter() {
        for key in &fired[run.clone()] {
            // The shards' count runs on inside the walk, over every emitter's (`0x7f9d83`).
            if *model != Model::Shards || shard_key_plays(shard_keys, key) {
                out.write(*key);
            }
        }
    }
}

/// A unit whose sequence came to an end in the frame's key walk.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EndedUnit {
    pub(crate) unit: Entity,
    /// The scene time of its first such end.
    pub(crate) from_ms: i64,
    /// The scene time a pass of bone 0's loop ended at, which holds the walk there until its driver
    /// answers.
    pub(crate) held_ms: Option<i64>,
}

/// The units whose sequence ended in this frame's key walk, for the re-pick their completion
/// callback makes (`0x73b510`): [`crate::creature_anim::drive_ended_units`], next in the frame.
#[derive(Resource, Default)]
pub(crate) struct EndedUnits(pub(crate) Vec<EndedUnit>);

/// Walks a unit's callbacks over `(now_ms - dt_ms, now_ms]` and lists it in `ended` if one was a
/// completion. The driver answers that after the walk, not inside it, so a loop whose pass ended
/// stops here ahead of the next pass's keys, which the driver's pass fires.
#[allow(clippy::too_many_arguments)]
fn walk_unit_events(
    entity: Entity,
    anims: &ModelAnimations,
    player: &mut AnimPlayer,
    drv: &AnimDriver,
    now_ms: i64,
    dt_ms: i64,
    frame: &EventFrame<'_>,
    out: &mut impl KeyOut,
    ended: &mut EndedUnits,
) {
    let prev_ms = now_ms - dt_ms;
    let mut end: Option<EndedUnit> = None;
    player.walk_callbacks(
        anims,
        now_ms,
        dt_ms,
        true,
        |key| {
            if let Some(clip) = anims.clip(key.clip_idx) {
                if let Some(ev) = clip.events.get(key.event_idx) {
                    fire_clip_event(clip, entity, ev, frame, out);
                }
            }
        },
        |p, comp, _| {
            let pass_end = now_ms - comp.overshoot_ms;
            let end = end.get_or_insert(EndedUnit {
                unit: entity,
                from_ms: pass_end,
                held_ms: None,
            });
            let answered = drv.loop_end.filter(|&(c, _)| c == comp.clip_idx);
            let Some((_, pass)) =
                answered.filter(|_| comp.bone_state == 0 && comp.start_ms <= prev_ms)
            else {
                return;
            };
            if let Some(root) = p.bone_mut(0) {
                if root.current.looping && root.current.completions(pass_end) >= pass {
                    root.current.ended = true;
                    end.held_ms = Some(pass_end);
                }
            }
        },
    );
    ended.0.extend(end);
}

/// Walks `player`'s callbacks over `(now_ms - dt_ms, now_ms]`, emitting event keys into `out`.
fn walk_model_events(
    entity: Entity,
    anims: &ModelAnimations,
    player: &mut AnimPlayer,
    now_ms: i64,
    dt_ms: i64,
    frame: &EventFrame<'_>,
    out: &mut impl KeyOut,
) {
    player.walk_callbacks(
        anims,
        now_ms,
        dt_ms,
        true,
        |key| {
            if let Some(clip) = anims.clip(key.clip_idx) {
                if let Some(ev) = clip.events.get(key.event_idx) {
                    fire_clip_event(clip, entity, ev, frame, out);
                }
            }
        },
        |_, _, _| {},
    );
}

/// The shards' event callback (`0x7f9d80`): one count over every shard's keys, and a key plays only
/// as each fourth of them (`0x7f9d92`), if it is a sound (`0x7f9d9b`).
fn shard_key_plays(seen: &mut u32, key: &AnimSoundEvent) -> bool {
    *seen = seen.wrapping_add(1);
    *seen & 3 == 0 && key.ident == *b"$SND"
}

/// A dynamic object's event callback (`0x704f20` -> `0x704c30`): its model's sounds
/// (`0x704c60`) and the camera shakes a key names (`0x704c68`), as the object's own.
struct AreaKeys<'a> {
    object: Entity,
    out: &'a mut Vec<AnimSoundEvent>,
}

impl KeyOut for AreaKeys<'_> {
    fn fire(&mut self, key: AnimSoundEvent) {
        if matches!(&key.ident, b"$SND" | b"$SHK") {
            self.out.push(AnimSoundEvent {
                entity: self.object,
                ..key
            });
        }
    }
}

/// The ammo root's body-seat hide (the `$BWP` latch), composed with the parent link and the
/// attachment record byte by [`gate_attached_children`].
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct SeatHidden;

/// Holds an attached child model's pose, keys and draw while its parent reads outside the scene
/// animate list or the parent's attachment record byte is zero: the top walk skips a child whose
/// `+0x48` parent is set (`0x821b75`/`0x821b79`), only the parent's attachment pass advances it
/// (`0x82e550` -> `0x82e5f4` -> `0x82e608` -> `0x82e680`), and its sequence time is the scene clock
/// minus the start (`0x82f467`, `0x82f47c`-`0x82f4ab`), so the clip clock keeps running while
/// `AnimParked` holds the pose and keys. On re-link the pose samples the current phase; a hidden
/// record byte also keeps the child out of the draw pass (`0x828f50` -> `0x828f5e` -> `0x828a00`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn gate_attached_children(
    mut commands: Commands,
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    mut children: Query<
        (
            Entity,
            Option<&mut Visibility>,
            // A model with no sequence still has a pose to hold: an item welded to a billboard bone.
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
        // Membership is the first verdict up the parent chain; every edge's slot byte must read
        // nonzero (0x82e608) for the parent's attachment pass to reach the child.
        let mut at = entity;
        let mut linked = true;
        let mut shown = true;
        for _ in 0..benilla_world::model_fade::MAX_MODEL_CHAIN {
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

/// Whether a parent's attachment record byte for `slot` reads nonzero at the record bone's sequence
/// and clip time (`0x82e5a1`-`0x82e5ab` indexes the bone state by the record's bone; `0x82e550`
/// samples the track at `0x82e5b8`; the child walk reads the byte at `0x82e608`).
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

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<AnimateList>();
    app.init_resource::<EndedUnits>();
    app.init_resource::<scene_list::AnimateSteps>();
    app.init_resource::<benilla_world::rig_anim::MovedModels>();
    app.init_resource::<scene_list::GroupCulls>();
    app.init_resource::<benilla_world::occlusion::OcclusionQueries>();
    app.init_resource::<benilla_world::wmo_portal::SortPortalView>();
    app.init_resource::<SceneDoodads>();
    app.init_resource::<EntityCasts>();
    // The scene render's culls (`0x79a790` at `0x79aa56`, the room walk `0x79a260` at `0x79ab2a`)
    // set or stop the animate list ahead of the time advance (`0x81c9c0` at `0x79ac08`).
    app.add_systems(
        PostUpdate,
        cull_scene_anim_list
            .in_set(WorldWork::Scene)
            .after(SceneModels)
            // The world render sets the viewport (`0x681f60` at `0x4f905a`) before the scene (`0x4f909f`).
            .after(bevy::camera::CameraUpdateSystems)
            .before(crate::creature_anim::UnitPreAnimate)
            .before(AnimationSystems)
            .before(crate::go_anim::AnimKeyFire)
            .before(DoodadGateSet),
    );
    // The attached children's pose, keys and draw follow that list and the parent's attachment
    // record byte ahead of the time advance, so a child of a stopped model holds on the same frame.
    app.add_systems(
        PostUpdate,
        gate_attached_children
            .in_set(WorldWork::Scene)
            .after(crate::creature_anim::UnitPreAnimate)
            .after(DoodadGateSet)
            .before(AnimationSystems),
    );
    // The scene's time advance (`0x81c9c0` at `0x79ac08`, inside `0x79a870`) fires the keys.
    app.add_systems(
        PostUpdate,
        fire_scene_anim_keys
            .after(DoodadGateSet)
            .in_set(crate::go_anim::AnimKeyFire),
    );
}

/// What the scene cull reads besides the camera and the models, for a harness that runs it.
#[cfg(test)]
pub(crate) fn init_cull(world: &mut World) {
    world.init_resource::<Assets<benilla_assets::WmoModel>>();
    world.init_resource::<ViewDistance>();
    world.init_resource::<AnimateList>();
    world.init_resource::<scene_list::GroupCulls>();
    world.init_resource::<benilla_world::occlusion::OcclusionQueries>();
    world.init_resource::<benilla_world::wmo_portal::SortPortalView>();
    world.init_resource::<SceneDoodads>();
    world.init_resource::<EntityCasts>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::rig_anim::AnimParked;
    use benilla_world::scene_list::{
        ExteriorRoot, GroupLinkOrder, LeftOut, LeftOutTie, MapLinkOrder, RoomLane, RoomPlace,
        RoomTie, SortLane, SortTie,
    };

    fn e(n: u32) -> Entity {
        Entity::from_raw_u32(n).expect("valid entity id")
    }

    /// The walk order of `list`, as the entities it fires.
    fn walked(mut list: Vec<(SetStep, Entity, Model)>) -> Vec<Entity> {
        list.sort_unstable_by_key(|&(step, entity, _)| walk_key(step, entity));
        list.into_iter().map(|(_, entity, _)| entity).collect()
    }

    /// Two buckets: the sort table sets the nearer first, so the farther fires first.
    #[test]
    fn the_farther_bucket_fires_first() {
        let link = MapLinkOrder::default();
        let near = (
            SetStep::SortTable(
                0,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(link)),
            ),
            e(1),
            Model::Object,
        );
        let far = (
            SetStep::SortTable(
                3,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0,
                },
            ),
            e(2),
            Model::Doodad,
        );
        assert_eq!(walked(vec![near, far]), [e(2), e(1)]);
    }

    /// One bucket: its map doodads are set before its objects and its group doodads after, so a
    /// group doodad fires before the object and a map doodad after it.
    #[test]
    fn within_a_bucket_group_doodads_then_objects_then_map_doodads_fire() {
        let link = MapLinkOrder::default();
        let map = (
            SetStep::SortTable(
                2,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0,
                },
            ),
            e(1),
            Model::Doodad,
        );
        let object = (
            SetStep::SortTable(
                2,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(link)),
            ),
            e(2),
            Model::Object,
        );
        let group = (
            SetStep::SortTable(
                2,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 2,
                    place: 0,
                    group: 0,
                    modr: 0,
                },
            ),
            e(3),
            Model::Doodad,
        );
        assert_eq!(walked(vec![map, object, group]), [e(3), e(2), e(1)]);
    }

    /// An interior group: the room walk runs after the whole sort table and sets the group's
    /// doodads before its objects, so its object fires first and the table's models after.
    #[test]
    fn an_interior_group_fires_ahead_of_the_sort_table() {
        let order = GroupLinkOrder(0);
        let outside = (
            SetStep::SortTable(
                63,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 63,
                    place: 0,
                    group: 0,
                    modr: 0,
                },
            ),
            e(1),
            Model::Doodad,
        );
        let prop = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                4,
                4,
                RoomLane::Doodad,
                RoomTie::Doodad(0),
            ),
            e(2),
            Model::Doodad,
        );
        let chest = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                4,
                4,
                RoomLane::Object,
                RoomTie::Object(order),
            ),
            e(3),
            Model::Object,
        );
        assert_eq!(walked(vec![outside, prop, chest]), [e(3), e(2), e(1)]);
    }

    /// A unit is a map object on the GameObjects' cull path, so its keys interleave with the
    /// doodads' and GameObjects' in the list's order: a unit left out within 33.3 yd, the room
    /// walk's unit, the farthest bucket's doodad, then a nearer bucket's unit and a nearer one's
    /// GameObject.
    #[test]
    fn a_units_keys_fire_in_the_lists_order_among_objects_and_doodads() {
        let link = MapLinkOrder::default();
        let far = (
            SetStep::SortTable(
                3,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0,
                },
            ),
            e(1),
            Model::Doodad,
        );
        let roomed = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                2,
                2,
                RoomLane::Object,
                RoomTie::Object(GroupLinkOrder(0)),
            ),
            e(2),
            Model::Unit,
        );
        let chest = (
            SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(link)),
            ),
            e(3),
            Model::Object,
        );
        let ogre = (
            SetStep::SortTable(
                2,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(link)),
            ),
            e(4),
            Model::Unit,
        );
        let behind = (
            SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(std::cmp::Reverse(link)),
            ),
            e(5),
            Model::Unit,
        );
        assert_eq!(
            walked(vec![far, roomed, chest, ogre, behind]),
            [e(5), e(2), e(1), e(4), e(3)]
        );
    }

    /// The sorted-models pass (`0x793450` at `0x79ab2f`) sets the left-out objects within 33.3 yd
    /// after every cull, so a chest behind the camera fires before the room walk and the buckets.
    #[test]
    fn a_left_out_object_fires_ahead_of_every_cull() {
        let link = MapLinkOrder::default();
        let near = (
            SetStep::SortTable(
                0,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(link)),
            ),
            e(1),
            Model::Object,
        );
        let chest = (
            SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(std::cmp::Reverse(link)),
            ),
            e(2),
            Model::Object,
        );
        let prop = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                4,
                4,
                RoomLane::Doodad,
                RoomTie::Doodad(0),
            ),
            e(3),
            Model::Doodad,
        );
        let linked = (
            SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(link)),
            e(4),
            Model::Object,
        );
        assert_eq!(
            walked(vec![near, chest, prop, linked]),
            [e(2), e(4), e(3), e(1)]
        );
    }

    /// Two objects in one bucket fire in map entity list order (`0x7b5590` head-links into the bucket at `0x792f46`, set from `0x793060`, walked at `0xaeedd0`).
    #[test]
    fn two_objects_in_one_bucket_fire_in_map_entity_list_order() {
        // a is spawned first, so its entity index compares larger and an entity tie would fire a first; the map entity list's head is b.
        let (a, b, fired) = bucket_objects_fired(-1, -2);
        assert_eq!(fired, [b, a], "the entity list's head fires first");
    }

    /// Two doodads of one exterior group fire later MODR first (`0x7bf740` tail-links into the bucket at `0x79995f`, walked from its head at `0x7987a0`).
    #[test]
    fn two_group_doodads_fire_in_reverse_modr_order() {
        // a is spawned first, so its entity index compares larger and an entity tie would fire a first; a sits earlier in the group's MODR list.
        let (a, b, fired) = group_doodads_fired(3, 7);
        assert_eq!(fired, [b, a], "the later MODR entry fires first");
    }

    /// Two rooms fire in reverse portal-walk visit order (`0x799310` tail-links, `0x799366`).
    #[test]
    fn rooms_fire_in_reverse_visit_order() {
        // The first visit is group 1, the later one group 0: the reverse of group index order.
        let first_visit = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                0,
                1,
                RoomLane::Doodad,
                RoomTie::Doodad(0),
            ),
            e(1),
            Model::Doodad,
        );
        let later_visit = (
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                4,
                0,
                RoomLane::Doodad,
                RoomTie::Doodad(0),
            ),
            e(2),
            Model::Doodad,
        );
        assert_eq!(
            walked(vec![first_visit, later_visit]),
            [e(2), e(1)],
            "the later visit fires first"
        );
    }

    /// The minimal app's camera projection, a square 90° view.
    fn test_projection() -> Projection {
        Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        })
    }

    /// A minimal app running the scene key walk and the doodad gate over a camera facing WoW +X.
    fn key_app() -> App {
        key_app_gated(benilla_world::doodad_anim::add_doodad_gate)
    }

    /// [`key_app`] with the doodad gate `gate` adds.
    fn key_app_gated(gate: fn(&mut App)) -> App {
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<benilla_assets::WmoModel>();
        app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
        app.init_resource::<ViewDistance>();
        app.init_resource::<AnimateList>();
        app.init_resource::<scene_list::GroupCulls>();
        app.init_resource::<benilla_world::scene_doodads::SceneDoodads>();
        app.init_resource::<benilla_world::ext_shadow::EntityCasts>();
        app.init_resource::<benilla_world::occlusion::OcclusionQueries>();
        app.init_resource::<benilla_world::occlusion::WorldCulling>();
        app.init_resource::<benilla_world::schedule::WorldLive>();
        app.insert_resource(benilla_world::world_map::CurrentMap(0));
        app.init_resource::<benilla_world::wmo_portal::SortPortalView>();
        app.init_resource::<benilla_world::wmo_portal::ExteriorWindows>();
        app.init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<benilla_world::rig_anim::MovedModels>();
        app.init_resource::<AnimClock>();
        app.init_resource::<benilla_assets::AnimRng>();
        app.add_message::<AnimSoundEvent>();
        app.add_message::<GoStateDispatch>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(200),
        ));
        app.world_mut()
            .resource_mut::<benilla_world::schedule::WorldLive>()
            .0 = true;
        // The frame's occlusion queries are built ahead of the scene cull, as in the client.
        app.add_systems(
            PostUpdate,
            crate::occlusion::build_occlusion_queries.before(cull_scene_anim_list),
        );
        app.add_systems(
            PostUpdate,
            cull_scene_anim_list.before(benilla_world::doodad_anim::DoodadGateSet),
        );
        gate(&mut app);
        app.add_systems(
            PostUpdate,
            benilla_world::rig_anim::advance_anim_clock
                .after(benilla_world::doodad_anim::DoodadGateSet)
                .before(fire_scene_anim_keys),
        );
        app.add_systems(
            PostUpdate,
            fire_scene_anim_keys.after(benilla_world::doodad_anim::DoodadGateSet),
        );
        let looking = Transform::from_translation(Vec3::ZERO).looking_to(
            benilla_assets::coords::wow_to_bevy([1.0, 0.0, 0.0]),
            Vec3::Y,
        );
        let projection = test_projection();
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view() * GlobalTransform::from(looking).affine().inverse()),
        );
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::from(looking),
            frustum,
            projection,
        ));
        app
    }

    /// One looping 1 s clip with a `$TST` key at `event_time`.
    /// [`clip_anims`] with its clip running from the scene clock's start.
    fn running_clip(event_time: f32) -> (benilla_assets::ModelAnimations, AnimPlayer) {
        let anims = clip_anims(0, event_time);
        let mut player = AnimPlayer::default();
        let clock = AnimClock::at(0);
        player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
        (anims, player)
    }

    fn clip_anims(_clip_idx: usize, event_time: f32) -> benilla_assets::ModelAnimations {
        benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
                anim_id: 7,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.0,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: vec![benilla_assets::ClipEvent {
                    time: event_time,
                    ident: *b"$TST",
                    data: 0,
                    bone: 0,
                    offset: Vec3::ZERO,
                    point: Vec3::ZERO,
                }]
                .into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: false,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// Two GameObjects in one bucket spawned `a` then `b`, carrying `link_a` and `link_b`; the `$TST` keys the scene walk fires, in order.
    fn bucket_objects_fired(link_a: i64, link_b: i64) -> (Entity, Entity, Vec<Entity>) {
        let mut app = key_app();
        let a = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], link_a);
        let b = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], link_b);
        let fired = fire_frame(&mut app, &[a, b]);
        (a, b, fired)
    }

    /// Two GameObjects in one bucket fire in the map entity list's order from their [`MapLinkOrder`] components, so dropping the lookup falls back to entity order.
    #[test]
    fn the_scene_walk_fires_two_bucket_objects_in_map_link_order() {
        let (a, b, fired) = bucket_objects_fired(-1, -2);
        assert_eq!(fired, [b, a], "the map entity list's head fires first");
    }

    /// A hidden object (static flag `0x4`, `0x77f2f0`) is skipped by the map's prepare walk (`0x7b5590` at `0x7b55b9`) and the room cull (`0x793270` at `0x7932ce`): its keys do not fire.
    #[test]
    fn a_hidden_objects_keys_do_not_fire() {
        let mut app = key_app();
        let visible = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        let hidden = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        app.world_mut().entity_mut(hidden).insert(ObjectHidden);
        let fired = fire_frame(&mut app, &[visible, hidden]);
        assert_eq!(fired, [visible], "the hidden object fires nothing");
    }

    /// A sequence played reversed (`0x826b00` mode 1) fires each key once, as its clock passes it.
    #[test]
    fn an_object_played_reversed_fires_its_key_once() {
        let mut app = key_app();
        let anims = clip_anims(0, 0.5);
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams {
                dir_flags: 1,
                ..ArmParams::default()
            },
            &AnimClock::at(0),
        );
        let ahead = benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]);
        let _object = app
            .world_mut()
            .spawn((
                crate::go_anim::GoAnim::seen_in(crate::go_anim::GO_STATE_READY),
                anims,
                player,
                GlobalTransform::from_translation(ahead),
                MapLinkOrder(-1),
            ))
            .id();
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let mut fired = Vec::new();
        for _ in 0..6 {
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            fired.push(cursor.read(messages).count());
        }
        // First update has dt=0, then 200 ms steps: t=200, 400, 600 (crosses 501 ms!), 800, 1000.
        assert_eq!(fired, [0, 0, 0, 1, 0, 0]);
    }

    /// An object's ended sequence drops its frame's earlier keys (`0x82e7d6`), keeps one on the
    /// exact pass end (`0x82e7d4`), and re-arms the next sequence inside the callback walk so its
    /// 0 ms head key fires in the same frame (`0x83241f`).
    #[test]
    fn an_objects_ended_sequence_drops_its_last_keys_and_the_next_fires_its_head() {
        for (tail, kept) in [(0.97_f32, 0usize), (1.0, 1)] {
            let mut app = key_app();
            app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(120),
            ));
            let mut anims = clip_anims(0, 0.0);
            anims.clips[0].anim_id = 148; // Close (clamped motion -> completion re-arms Closed 146)
            anims.clips[0].looping = false;
            let tail_ev = benilla_assets::ClipEvent {
                time: tail,
                ident: *b"$TST",
                data: 1,
                bone: 0,
                offset: Vec3::ZERO,
                point: Vec3::ZERO,
            };
            anims.clips[0].events = vec![anims.clips[0].events[0], tail_ev].into();
            let mut closed = anims.clips[0].clone();
            closed.anim_id = 147; // Closed (0x93, READY rest pose with 0 ms head key)
            closed.looping = true;
            closed.events = vec![benilla_assets::ClipEvent {
                time: 0.0,
                ident: *b"$TST",
                data: 2,
                bone: 0,
                offset: Vec3::ZERO,
                point: Vec3::ZERO,
            }]
            .into();
            anims.clips.push(closed);
            anims.animation_lookup = vec![0xffff; 149];
            anims.animation_lookup[148] = 0;
            anims.animation_lookup[147] = 1;
            let mut player = AnimPlayer::default();
            player.arm_bone(
                0,
                0,
                &anims.clips[0],
                ArmParams::default(),
                &AnimClock::at(0),
            );
            let _object = app
                .world_mut()
                .spawn((
                    crate::go_anim::GoAnim::test_closing(0),
                    anims,
                    player,
                    GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy([
                        40.0, 0.0, 0.0,
                    ])),
                    MapLinkOrder(-1),
                ))
                .id();
            let mut cursor = app
                .world()
                .resource::<Messages<AnimSoundEvent>>()
                .get_cursor_current();
            app.update(); // first update: dt = 0
            let mut fired = Vec::new();
            for _ in 0..10 {
                app.update();
                let messages = app.world().resource::<Messages<AnimSoundEvent>>();
                fired.push(cursor.read(messages).count());
            }
            // Frame 0 (t=120): initial 0 ms head key at t=1 fires.
            assert_eq!(fired[0], 1, "the arm's own frame: {fired:?}");
            // Frame 8 (t=1080): window (960, 1080] crosses pass_end=1001:
            //   - tail=0.97 (time 971 != 1001) is dropped; Closed 0 ms head fires at 1080 -> 1 key
            //   - tail=1.0  (time 1001 == 1001) is kept;   Closed 0 ms head fires at 1080 -> 2 keys
            assert_eq!(
                fired[8],
                kept + 1,
                "same-frame re-walk after completion for tail={tail}: {fired:?}"
            );
            assert_eq!(fired.iter().sum::<usize>(), 2 + kept, "{fired:?}");
        }
    }

    /// A doodad's pass end drops its frame's earlier keys (`0x82e7d6`), keeps one on the pass end
    /// (`0x832384`), and a variation picked by `default_variation_rearm` arms at `pass_end` so its
    /// head is not re-fired in that pass (`0x832119`, `0x8310de`).
    #[test]
    fn a_doodads_pass_end_drops_its_last_keys_and_a_picked_head() {
        let anims_of = |tail: f32, multi_var: bool, id: u16| {
            let mut anims = clip_anims(0, tail);
            let mut next = clip_anims(1, 0.0).clips.remove(0);
            next.anim_id = id;
            if !multi_var {
                anims.clips[0].events = [&anims.clips[0].events[..], &next.events[..]]
                    .concat()
                    .into();
            } else {
                // Force variation 1 to win the weighted roll cleanly.
                anims.clips[0].frequency = 0;
                next.frequency = 32767;
                anims.clips.push(next);
            }
            anims
        };
        let entity = Entity::from_raw_u32(1).unwrap();
        let world = GlobalTransform::IDENTITY;
        let frame = EventFrame {
            world: &world,
            rig: None,
        };
        for (tail, multi_var, expected) in [
            (0.95_f32, true, 0usize), // tail dropped by pass_end=1000; variation 1 starts at 1000 (head not > 1000)
            (0.999, true, 1),         // tail on pass_end=1000 kept; variation 1 head not fired
            (0.95, false, 1), // single variation wraps in place: tail dropped, next pass head at 1001 fires!
        ] {
            let anims = anims_of(tail, multi_var, 7);
            let mut player = AnimPlayer::default();
            player.arm_bone(
                0,
                0,
                &anims.clips[0],
                ArmParams {
                    auto_vary: true,
                    ..ArmParams::default()
                },
                &AnimClock::at(0),
            );
            let mut rng = benilla_assets::AnimRng::default();
            let mut out = Vec::new();
            let mut step = |now_ms, dt_ms, out: &mut Vec<AnimSoundEvent>| {
                player.walk_callbacks(
                    &anims,
                    now_ms,
                    dt_ms,
                    true,
                    |key| {
                        let c = &anims.clips[usize::from(key.clip_idx)];
                        fire_clip_event(c, entity, &c.events[key.event_idx], &frame, out);
                    },
                    |p, comp, cb_clock| {
                        p.default_variation_rearm(comp, &anims, &mut rng, cb_clock);
                    },
                );
            };
            step(300, 300, &mut out);
            step(900, 600, &mut out);
            out.clear();
            step(1020, 120, &mut out);
            step(1036, 16, &mut out);
            assert_eq!(out.len(), expected, "tail={tail} multi_var={multi_var}");
        }
    }

    /// Two exterior-group doodads of one group fire in reverse MODR order from their [`DoodadOrder`] components, so dropping the lookup falls back to entity order.
    #[test]
    fn the_scene_walk_fires_two_group_doodads_in_reverse_modr_order() {
        let (a, b, fired) = group_doodads_fired(3, 7);
        assert_eq!(fired, [b, a], "the later MODR entry fires first");
    }

    /// Two doodads of one exterior group 65 yd ahead, whose MODR positions in the group are `modr_of_a` and `modr_of_b`, as the placement spawn stamps them from the model's per-group MODR index; the `$TST` keys the scene walk fires, in order.
    fn group_doodads_fired(modr_of_a: u16, modr_of_b: u16) -> (Entity, Entity, Vec<Entity>) {
        ordered_doodads_fired(
            DoodadOrder::listed(&[modr_of_a]),
            DoodadOrder::listed(&[modr_of_b]),
        )
    }

    /// [`group_doodads_fired`] for two places in the group's doodad list.
    fn ordered_doodads_fired(
        order_of_a: DoodadOrder,
        order_of_b: DoodadOrder,
    ) -> (Entity, Entity, Vec<Entity>) {
        use benilla_assets::{WmoGroupNav, WmoModel};
        use benilla_world::doodad_anim::DoodadAnimHost;
        let mut app = key_app();
        // One exterior (`0x8`) group the sort table takes from outdoors, in bucket 2.
        let model = WmoModel {
            group_nav: vec![WmoGroupNav {
                flags: 0x8,
                bbox_min: [60.0, -10.0, 0.0],
                bbox_max: [80.0, 10.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(model);
        let building = app
            .world_mut()
            .spawn(benilla_world::wmo_portal::WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let mut doodad = |at: [f32; 3], order: DoodadOrder| {
            let center = benilla_assets::coords::wow_to_bevy(at);
            app.world_mut()
                .spawn((
                    DoodadAnimHost::staged(0.5, center, building, &[0], true).with_box_size(2.0),
                    running_clip(0.5),
                    GlobalTransform::from_translation(center),
                    order,
                ))
                .id()
        };
        let a = doodad([62.0, -3.0, 1.0], order_of_a);
        let b = doodad([62.0, 3.0, 1.0], order_of_b);
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        for _ in 0..5 {
            app.update();
        }
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        (a, b, fired)
    }

    /// An exterior group's doodads are tail-linked into its bucket in the group's MODR list order (`0x79995f`) and set from the bucket's head (`0x7987a0`), so the key walk fires the later MODR entry first, whichever entity is which.
    #[test]
    fn an_exterior_groups_later_modr_doodad_fires_its_keys_first() {
        let (a, b, fired) = group_doodads_fired(3, 7);
        assert_eq!(fired, [b, a], "b sits later in the group's MODR list");
        let (a, b, fired) = group_doodads_fired(7, 3);
        assert_eq!(fired, [a, b], "a sits later in the group's MODR list");
    }

    /// A WMO object's override set links its props at the head of the group's list as `0x7bf740`
    /// walks MODR (`0x7bf7fd` -> `0x7bf803`), the others at its tail (`0x7bf80a`): the overriding
    /// props are set first, the later named ahead, so the key walk fires them last.
    #[test]
    fn an_override_sets_props_are_set_ahead_of_the_groups_others() {
        let own = |i: u16| DoodadOrder::listed(&[i]);
        let over = |i: u16| DoodadOrder::overriding(&[i]);
        let (a, b, fired) = ordered_doodads_fired(over(7), own(3));
        assert_eq!(fired, [b, a], "the override set's prop is set first");
        let (a, b, fired) = ordered_doodads_fired(own(0), over(7));
        assert_eq!(fired, [a, b], "whichever entity it is");
        let (a, b, fired) = ordered_doodads_fired(over(3), over(7));
        assert_eq!(fired, [a, b], "and the later named of two is set first");
    }

    /// The stalker model with nothing hung on it (map entity flag `0x4000`, `0x792e6e`) goes to the
    /// left-out list; with a model hung on it (`0x792e79`) it is culled as any object. The
    /// sorted-models pass stops a stalker left out either way (`0x7934d8` -> `0x79354d`), 20 yd
    /// behind the camera, where any other object is set.
    #[test]
    fn a_bare_stalker_model_is_left_out_and_one_with_an_attached_model_is_not() {
        let mut app = key_app();
        let bare = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        let near = spawn_keyed_go(&mut app, [5.0, 0.0, 0.0], -2);
        let armed = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -3);
        let behind = spawn_keyed_go(&mut app, [-20.0, 0.0, 0.0], -4);
        let other = spawn_keyed_go(&mut app, [-20.0, 0.0, 0.0], -5);
        let item = app.world_mut().spawn_empty().id();
        let all = [bare, near, armed, behind, other];
        for e in all {
            app.world_mut().entity_mut(e).insert(SceneBounds::default());
        }
        for e in [bare, near] {
            let stalker = (StalkerModel, HeldAttached::default());
            app.world_mut().entity_mut(e).insert(stalker);
        }
        for e in [armed, behind] {
            let stalker = (StalkerModel, HeldAttached::hung(item));
            app.world_mut().entity_mut(e).insert(stalker);
        }
        // A GameObject's art kit hangs models on it as well.
        let kitted = spawn_keyed_go(&mut app, [40.0, 2.0, 0.0], -6);
        let kit = crate::entities::AppliedArtKit::hung(item);
        let stalker = (SceneBounds::default(), StalkerModel, kit);
        app.world_mut().entity_mut(kitted).insert(stalker);
        let all = [bare, near, armed, behind, other, kitted];
        let fired = fire_frame(&mut app, &all);
        assert!(fired[0] == other && fired.len() == 3, "{fired:?}");
        assert!(fired.contains(&armed) && fired.contains(&kitted));
        let world = app.world();
        let kept = |e| world.get::<SceneKept>(e).unwrap().0;
        let linked = |e| world.get::<SceneAnimLinked>(e).unwrap().0;
        assert_eq!(all.map(kept), [false, false, true, false, false, true]);
        assert_eq!(all.map(linked), [false, false, true, false, true, true]);
    }

    /// A passenger attached to a seat and a quest mark are models hung on a stalker too
    /// (`0x74ad02`, `0x719395`); a passenger the seat has no attachment for is not (`0x74acf8`).
    #[test]
    fn a_stalker_model_with_a_passenger_or_a_quest_mark_is_not_bare() {
        let mut app = key_app();
        let [ridden, loose, marked, alone] = [-1, -2, -3, -4].map(|link| {
            let e = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], link);
            let stalker = (StalkerModel, SceneBounds::default());
            app.world_mut().entity_mut(e).insert(stalker);
            e
        });
        app.world_mut().init_resource::<GuidIndex>();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(7, marked);
        app.world_mut()
            .spawn(SeatRide::seated_for_tests(ridden, true));
        app.world_mut()
            .spawn(SeatRide::seated_for_tests(loose, false));
        app.world_mut().spawn(QuestMarkerRoot::hung_for_tests(7));
        app.update();
        let kept = |e| app.world().get::<SceneKept>(e).unwrap().0;
        assert_eq!(
            [ridden, loose, marked, alone].map(kept),
            [true, false, true, false]
        );
    }

    /// Runs updates until each entity's 1 s clip crosses its `$TST` key at 0.5 s (in the 200 ms
    /// window ending at 0.6 s) and returns the entities whose keys fired, in order.
    fn fire_frame(app: &mut App, entities: &[Entity]) -> Vec<Entity> {
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Ensure Time has advanced at least once (first app.update has dt=0).
        if app.world().resource::<Time>().elapsed().is_zero() {
            app.update();
        }
        let next_now = app.world().resource::<AnimClock>().now_ms + 200;
        for &e in entities {
            if let Some(mut player) = app.world_mut().get_mut::<AnimPlayer>(e) {
                player.seek_bone_ms(0, 600, next_now);
            }
        }
        app.update();
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect()
    }

    /// An animated GameObject at a WoW point, linked at `link` in the map entity list.
    fn spawn_keyed_go(app: &mut App, at: [f32; 3], link: i64) -> Entity {
        let anims = clip_anims(0, 0.5);
        let clock = *app.world().resource::<AnimClock>();
        let mut player = AnimPlayer::default();
        player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
        app.world_mut()
            .spawn((
                crate::go_anim::GoAnim::seen_in(crate::go_anim::GO_STATE_READY),
                anims,
                player,
                GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy(at)),
                MapLinkOrder(link),
            ))
            .id()
    }

    /// Moves an entity's world frame to a WoW point.
    fn place_at(app: &mut App, entity: Entity, at: [f32; 3]) {
        *app.world_mut().get_mut::<GlobalTransform>(entity).unwrap() =
            GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy(at));
    }

    /// Moves the world camera to a Bevy point looking along a WoW direction, keeping its frustum
    /// on the same frame as the engine's camera update does.
    fn aim_camera(app: &mut App, at: Vec3, dir: [f32; 3]) {
        let mut state = app
            .world_mut()
            .query_filtered::<Entity, With<WorldCamera>>();
        let camera = state.single(app.world()).expect("one world camera");
        let transform = Transform::from_translation(at)
            .looking_to(benilla_assets::coords::wow_to_bevy(dir), Vec3::Y);
        let projection = test_projection();
        let frustum = bevy::camera::primitives::Frustum::from_clip_from_world(
            &(projection.get_clip_from_view()
                * GlobalTransform::from(transform).affine().inverse()),
        );
        *app.world_mut().get_mut::<GlobalTransform>(camera).unwrap() =
            GlobalTransform::from(transform);
        *app.world_mut()
            .get_mut::<bevy::camera::primitives::Frustum>(camera)
            .unwrap() = frustum;
    }

    /// Turns the world camera to look along a WoW direction from the origin.
    fn look_along(app: &mut App, dir: [f32; 3]) {
        aim_camera(app, Vec3::ZERO, dir);
    }

    /// A minimal app and a building with one exterior (`0x8`) group at 0-120 x 0-20 yd, whose box
    /// stays in view looking along WoW +X or +Y.
    fn exterior_group_app() -> (App, Entity) {
        with_exterior_group(key_app())
    }

    fn with_exterior_group(mut app: App) -> (App, Entity) {
        use benilla_assets::{WmoGroupNav, WmoModel};
        let model = WmoModel {
            group_nav: vec![WmoGroupNav {
                flags: 0x8,
                bbox_min: [0.0, 0.0, 0.0],
                bbox_max: [120.0, 20.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let building = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(model);
        let building = app
            .world_mut()
            .spawn(benilla_world::wmo_portal::WmoPortalInstance {
                handle: building,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        (app, building)
    }

    /// A keyed doodad host of `building`'s exterior group 0 at a WoW point, with a `box_size` yd
    /// placed box that picks its fade level.
    fn spawn_keyed_doodad(
        app: &mut App,
        building: Entity,
        at: [f32; 3],
        radius: f32,
        box_size: f32,
    ) -> Entity {
        let center = benilla_assets::coords::wow_to_bevy(at);
        app.world_mut()
            .spawn((
                benilla_world::doodad_anim::DoodadAnimHost::staged(
                    radius,
                    center,
                    building,
                    &[0],
                    true,
                )
                .with_box_size(box_size),
                running_clip(0.5),
                GlobalTransform::from_translation(center),
                DoodadOrder::listed(&[0]),
            ))
            .id()
    }

    /// `0x79a160` judges a building group once a frame (`0x79a205`, `0x79a212`, `0x79a221`) and
    /// each of its doodads reads that answer, so its two queries do not repeat per doodad.
    #[test]
    fn a_groups_verdict_is_asked_once_however_many_doodads_it_holds() {
        let asked = |doodads: usize| {
            let (mut app, building) = exterior_group_app();
            for _ in 0..doodads {
                spawn_keyed_doodad(&mut app, building, [40.0, 5.0, 0.0], 1.0, 15.0);
            }
            let mut count = || {
                app.update();
                let list = app.world().resource::<AnimateList>().walked().len();
                assert_eq!(list, doodads, "every doodad is kept");
                app.world()
                    .resource::<benilla_world::occlusion::OcclusionQueries>()
                    .query_counts()
                    .0
            };
            // The build resets the count each frame, so a second frame asks the same again.
            let first = count();
            assert_eq!(first, count(), "each frame asks anew");
            first
        };
        let (one, two, many) = (asked(1), asked(2), asked(40));
        let own = two - one;
        assert_eq!(many - one, 39 * own, "a doodad adds its own queries alone");
        assert_eq!(one - own, 2, "the group's volumes and box queries, once");
    }

    /// The list is drained each frame (`0x821a20` at `0x79ac13`; `0x821c09`-`0x821c28`), so the
    /// culls rebuild it: a model set each frame links at the head in this frame's set order, so
    /// the farther bucket, set later, fires first (`0x823f10` at `0x823f3b`-`0x823f4b`).
    #[test]
    fn a_model_set_each_frame_follows_this_frames_bucket_order() {
        let mut app = key_app();
        let a = spawn_keyed_go(&mut app, [100.0, 0.0, 0.0], -1);
        assert_eq!(fire_frame(&mut app, &[a]), [a], "a links and fires alone");
        let b = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        assert_eq!(
            fire_frame(&mut app, &[a, b]),
            [a, b],
            "the nearer b is set first, so the farther a links at the head ahead of it"
        );
        place_at(&mut app, a, [40.0, 0.0, 0.0]);
        place_at(&mut app, b, [100.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[a, b]),
            [b, a],
            "the swapped buckets put b's farther bucket at the head"
        );
        assert_eq!(app.world().resource::<AnimateList>().walked(), [b, a]);
    }

    /// A model a cull stops unlinks (`0x823f10` with 0), losing its place: set again, it links
    /// anew at its bucket's place in the fresh frame list (`0x821c09`-`0x821c28`).
    #[test]
    fn a_stop_unlinks_a_linked_model() {
        let mut app = key_app();
        let a = spawn_keyed_go(&mut app, [100.0, 0.0, 0.0], -1);
        let b = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        assert_eq!(fire_frame(&mut app, &[a, b]), [a, b]);
        // b is behind the camera at 40 yd: rejected and beyond 33.3 yd, so it stops.
        place_at(&mut app, b, [-40.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[a, b]),
            [a],
            "the stopped b fires nothing"
        );
        assert_eq!(app.world().resource::<AnimateList>().walked(), [a]);
        place_at(&mut app, b, [40.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[a, b]),
            [a, b],
            "b links anew in bucket order: a's farther bucket links at the head"
        );
    }

    /// Seeks `entity`'s playing clip so the next 200 ms frame ends at `t`, runs one frame and
    /// counts its `$TST` keys.
    fn keys_at(app: &mut App, entity: Entity, t: f32) -> usize {
        let next_now = app.world().resource::<AnimClock>().now_ms + 200;
        if let Some(mut player) = app.world_mut().get_mut::<AnimPlayer>(entity) {
            player.seek_bone_ms(0, (t * 1000.0).round() as i32, next_now);
        }
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        app.update();
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST" && ev.entity == entity)
            .count()
    }

    /// A unit, or with `unit` false a GameObject, playing the 1 s clip keyed at 0.5 s, 40 yd ahead.
    fn spawn_walker(app: &mut App, unit: bool) -> Entity {
        let walker = spawn_keyed_go(app, [40.0, 0.0, 0.0], -1);
        if unit {
            app.world_mut()
                .entity_mut(walker)
                .remove::<crate::go_anim::GoAnim>()
                .insert(AnimDriver::playing_gait(7));
        }
        walker
    }

    /// The key window is the scene's time less its step up to its time (`0x832288`-`0x83228d`),
    /// whether or not the model was listed the frame before.
    #[test]
    fn a_model_listed_again_fires_this_frames_keys_once() {
        for unit in [true, false] {
            let mut app = key_app();
            let walker = spawn_walker(&mut app, unit);
            app.update();
            keys_at(&mut app, walker, 0.1);
            place_at(&mut app, walker, [-40.0, 0.0, 0.0]);
            assert_eq!(keys_at(&mut app, walker, 0.3), 0, "unlisted");
            place_at(&mut app, walker, [40.0, 0.0, 0.0]);
            assert_eq!(keys_at(&mut app, walker, 0.6), 1, "(0.4, 0.6], unit={unit}");
            assert_eq!(keys_at(&mut app, walker, 0.8), 0, "and not twice");
            // Away while the key passes: nothing is owed on the way back.
            place_at(&mut app, walker, [-40.0, 0.0, 0.0]);
            keys_at(&mut app, walker, 0.4);
            keys_at(&mut app, walker, 0.6);
            place_at(&mut app, walker, [40.0, 0.0, 0.0]);
            assert_eq!(keys_at(&mut app, walker, 0.8), 0, "(0.6, 0.8]");
        }
    }

    /// A model new to the list takes the same window: the walk keeps nothing per model.
    #[test]
    fn a_model_listed_for_the_first_time_fires_this_frames_keys() {
        for unit in [true, false] {
            let mut app = key_app();
            app.update();
            app.update();
            let walker = spawn_walker(&mut app, unit);
            assert_eq!(keys_at(&mut app, walker, 0.6), 1, "unit={unit}");
            assert_eq!(keys_at(&mut app, walker, 0.8), 0);
        }
    }

    /// A doodad's clock is the scene's: listed again across its key, it fires it once.
    #[test]
    fn a_doodad_listed_again_fires_this_frames_keys_once() {
        let (mut app, building) = exterior_group_app();
        let doodad = spawn_keyed_doodad(&mut app, building, [40.0, 10.0, 0.0], 0.5, 40.0);
        // 200 ms frames on a 1 s loop armed at 0: the window (0.4, 0.6] is the only one with the key.
        let in_window = |app: &App| {
            let phase = app
                .world()
                .resource::<Time>()
                .elapsed_secs()
                .rem_euclid(1.0);
            (phase - 0.6).abs() < 0.01
        };
        let frame = |app: &mut App| keys_over(app, 1).iter().filter(|&&e| e == doodad).count();
        app.update();
        while !in_window(&app) {
            frame(&mut app);
        }
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        for _ in 0..4 {
            assert_eq!(frame(&mut app), 0, "unlisted");
        }
        look_along(&mut app, [1.0, 0.0, 0.0]);
        assert_eq!(frame(&mut app), 1, "listed again on the key's frame");
        assert!(in_window(&app));
        assert_eq!(frame(&mut app), 0, "and not twice");
    }

    /// A prop on a mover, which no map cull lists, rolls its variation at each pass end while its
    /// mover draws it (`0x831fc0`): from the pass end, blending out of the variation that ended. An
    /// undrawn one hears no pass end, and neither fires a key.
    #[test]
    fn a_mover_prop_rolls_its_variation_at_each_pass_end_while_drawn() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = key_app();
        let spawn = |app: &mut App, active: bool| {
            let mut anims = clip_anims(0, 0.5);
            anims.clips[0].blend_time = 0.15;
            anims.clips.push(anims.clips[0].clone());
            anims.clips[0].frequency = 16384;
            anims.clips[1].frequency = 16384;
            let mut player = AnimPlayer::default();
            let idle = ArmParams {
                auto_vary: true,
                ..ArmParams::default()
            };
            player.arm_bone(0, 0, &anims.clips[0], idle, &AnimClock::at(0));
            app.world_mut()
                .spawn((
                    DoodadAnimHost::staged_map(0.5, Vec3::ZERO, active),
                    anims,
                    player,
                    GlobalTransform::default(),
                ))
                .id()
        };
        let (drawn, hidden) = (spawn(&mut app, true), spawn(&mut app, false));
        let root =
            |app: &App, e: Entity| *app.world().get::<AnimPlayer>(e).unwrap().root().unwrap();
        // The walk alone: the gate would take the props' draw set off a camera with no such mover.
        let walk = |app: &mut App, now: i64| {
            app.insert_resource(AnimClock::in_walk(now, now - 100));
            app.world_mut()
                .run_system_once(fire_scene_anim_keys)
                .expect("the walk runs");
        };
        for e in [drawn, hidden] {
            app.world_mut().entity_mut(e).insert(MoverGate::staged());
        }
        let (mut rolled, mut start) = ([0u32; 2], 1);
        for pass in 1..=60 {
            for ms in (100..=1000).step_by(100) {
                walk(&mut app, (pass - 1) * 1000 + ms);
            }
            let b = root(&app, drawn);
            assert_eq!(b.current.start_ms, start + 999, "from the pass end");
            assert_eq!(b.outgoing.start_ms, start, "out of the pass that ended");
            start = b.current.start_ms;
            rolled[usize::from(b.current.clip.unwrap())] += 1;
        }
        assert!(rolled.iter().all(|&n| n > 10), "both come up: {rolled:?}");
        assert_eq!(root(&app, hidden).current.start_ms, 1, "undrawn: runs on");
        assert!(keys_over(&mut app, 1).is_empty());
    }

    /// A model past the last bucket gets no cull call and no sorted-models set, so with the
    /// animate draining the list (`0x821c09`-`0x821c28`) it stays unlinked and fires nothing.
    #[test]
    fn a_model_no_cull_reaches_unlinks_and_fires_nothing() {
        let mut app = key_app();
        let a = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        assert_eq!(fire_frame(&mut app, &[a]), [a]);
        // Past the last bucket: no bucket list holds it, so no cull reaches it.
        place_at(&mut app, a, [2500.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[a]),
            Vec::<Entity>::new(),
            "the unreached model fires nothing"
        );
        assert!(app.world().resource::<AnimateList>().walked().is_empty());
    }

    /// A doodad rejected by the frustum is set within 10 yd (`0x799a79`, `0x7988fc`,
    /// `0x799c18`) and stopped beyond (`0x823f10` with 0). Both sit inside the building's
    /// exterior group box, which stays in view after the turn (`0x79a205`).
    #[test]
    fn a_doodad_rejected_at_five_yards_stays_linked_and_at_fifteen_unlinks() {
        let (mut app, building) = exterior_group_app();
        let near = spawn_keyed_doodad(&mut app, building, [5.0, 0.5, 0.0], 0.5, 2.0);
        let far = spawn_keyed_doodad(&mut app, building, [15.0, 0.5, 0.0], 0.5, 2.0);
        // In view facing +X: both link on the first update.
        app.update();
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Turn to face +Y: the group box stays in view, both spheres are rejected by the side
        // plane, at 5 yd and at 15 yd from the camera.
        look_along(&mut app, [0.0, 1.0, 0.0]);
        for _ in 0..3 {
            app.update();
        }
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired: Vec<Entity> = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        assert_eq!(
            fired,
            [near],
            "only the doodad within 10 yd stays linked (far {far:?})"
        );
        assert_eq!(app.world().resource::<AnimateList>().walked(), [near]);
    }

    /// An object left out by the sort table is set within 33.3 yd (`0x793510`) by the
    /// sorted-models pass (`0x793450` at `0x79ab2f`, after the bucket cull) and stopped beyond
    /// (`0x823f10` with 0).
    #[test]
    fn a_left_out_object_at_twenty_yards_stays_and_at_forty_unlinks() {
        let mut app = key_app();
        let p = spawn_keyed_go(&mut app, [100.0, 0.0, 0.0], -1);
        let a = spawn_keyed_go(&mut app, [20.0, 0.0, 0.0], -1);
        let b = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        assert_eq!(fire_frame(&mut app, &[p, a, b]), [p, b, a]);
        // Move a and b behind the camera, at 20 yd and 40 yd: a stays set left out, b stops.
        place_at(&mut app, a, [-20.0, 0.0, 0.0]);
        place_at(&mut app, b, [-40.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[p, a, b]),
            [a, p],
            "the sorted-models pass sets a after the bucket cull, so a links at the head"
        );
        assert_eq!(app.world().resource::<AnimateList>().walked(), [a, p]);
    }

    /// A model whose object is gone fires no key (`0x734a58`), a mount's with its rider; a transport's own still do (`0x7bd5a0`).
    #[test]
    fn a_gone_objects_fading_model_fires_no_key() {
        for unit in [true, false] {
            for (case, fires) in [("gone", 0), ("transport", 1), ("mount", 0)] {
                if unit == (case == "transport") && case != "gone" {
                    continue;
                }
                let mut app = key_app();
                let model = spawn_walker(&mut app, unit);
                let host = app.world_mut().spawn_empty().id();
                if case == "transport" {
                    app.world_mut()
                        .entity_mut(model)
                        .insert(Transport::parked());
                }
                if case == "mount" {
                    app.world_mut().entity_mut(model).insert(MountBody { host });
                }
                app.update();
                keys_at(&mut app, model, 0.1);
                assert_eq!(keys_at(&mut app, model, 0.6), 1, "{case}, unit={unit}");
                keys_at(&mut app, model, 0.1);
                let object = if case == "mount" { host } else { model };
                app.world_mut()
                    .entity_mut(object)
                    .insert(DespawnFade::default());
                assert_eq!(keys_at(&mut app, model, 0.6), fires, "{case}, unit={unit}");
            }
        }
    }

    /// A model frame's unit is on its own scene's list, never the world's (the world walks its
    /// scene alone, `0x821a20` at `0x79ac13`): the world's culls never link it, beside a world
    /// unit they link and whose key fires.
    #[test]
    fn the_worlds_culls_never_link_a_frame_scenes_unit() {
        let mut app = key_app();
        let world = spawn_walker(&mut app, true);
        let frame = spawn_walker(&mut app, true);
        app.world_mut()
            .entity_mut(frame)
            .insert(benilla_world::scene_list::FrameSceneMember);
        app.update();
        assert_eq!(fire_frame(&mut app, &[world, frame]), [world]);
        assert_eq!(
            app.world().resource::<AnimateList>().walked(),
            [world],
            "the frame's unit is not on the world's list"
        );
    }

    /// With no world camera the key walk fires every unit its park lets animate, but never a model
    /// frame's: its keys are its own scene's.
    #[test]
    fn the_cameraless_key_walk_never_fires_a_frame_scenes_unit() {
        let mut app = key_app();
        let mut cameras = app
            .world_mut()
            .query_filtered::<Entity, With<WorldCamera>>();
        let camera = cameras.single(app.world()).expect("one world camera");
        app.world_mut().despawn(camera);
        let world = spawn_walker(&mut app, true);
        let frame = spawn_walker(&mut app, true);
        app.world_mut()
            .entity_mut(frame)
            .insert(benilla_world::scene_list::FrameSceneMember);
        app.update();
        assert_eq!(fire_frame(&mut app, &[world, frame]), [world]);
    }

    /// A despawned model leaves the list and fires nothing; a model no cull reaches is unlinked
    /// too, since the animate drains the list every frame (`0x821c09`-`0x821c28`).
    #[test]
    fn a_despawned_model_leaves_the_list() {
        let mut app = key_app();
        let a = spawn_keyed_go(&mut app, [100.0, 0.0, 0.0], -1);
        let b = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        assert_eq!(fire_frame(&mut app, &[a, b]), [a, b]);
        app.world_mut().despawn(a);
        let c = spawn_keyed_go(&mut app, [20.0, 0.0, 0.0], -1);
        place_at(&mut app, b, [2500.0, 0.0, 0.0]);
        assert_eq!(
            fire_frame(&mut app, &[b, c]),
            [c],
            "c links; the unreached b and the despawned a fire nothing"
        );
        assert_eq!(
            app.world().resource::<AnimateList>().walked(),
            [c],
            "the despawned a and the unreached b left the list"
        );
    }

    /// The per-frame list rebuild drops despawned and unreached models from the animate list so
    /// neither fires (`0x821a20` drains the list at `0x821c09`-`0x821c28`).
    #[test]
    fn a_despawned_or_unreached_models_track_memory_is_pruned() {
        let mut app = key_app();
        let kept = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        let gone = spawn_keyed_go(&mut app, [60.0, 0.0, 0.0], -2);
        let unreached = spawn_keyed_go(&mut app, [80.0, 0.0, 0.0], -3);
        let fired = fire_frame(&mut app, &[kept, gone, unreached]);
        assert_eq!(fired.len(), 3, "all three link and fire in view");
        app.world_mut().despawn(gone);
        place_at(&mut app, unreached, [2500.0, 0.0, 0.0]);
        assert_eq!(fire_frame(&mut app, &[kept]), [kept]);
        let list = app.world().resource::<AnimateList>();
        assert_eq!(list.walked(), [kept]);
    }

    /// A building of one group with `flags` over a WoW box; no flood has narrowed its views.
    fn one_group_building(app: &mut App, flags: u32, lo: [f32; 3], hi: [f32; 3]) -> Entity {
        use benilla_assets::{WmoGroupNav, WmoModel};
        let model = WmoModel {
            group_nav: vec![WmoGroupNav {
                flags,
                bbox_min: lo,
                bbox_max: hi,
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(model);
        app.world_mut()
            .spawn(benilla_world::wmo_portal::WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id()
    }

    /// A clock-driven doodad of `building`'s group 0 with a `$TST` key, 1 yd across, at a WoW point.
    /// Its 15 yd placed box picks fade level 2, whose fade ends at 200 yd, past the tests' distances.
    fn prop_at(app: &mut App, building: Entity, at: [f32; 3]) -> Entity {
        let centre = benilla_assets::coords::wow_to_bevy(at);
        app.world_mut()
            .spawn((
                DoodadAnimHost::staged(0.5, centre, building, &[0], true).with_box_size(15.0),
                running_clip(0.5),
                GlobalTransform::from_translation(centre),
                DoodadOrder::listed(&[0]),
            ))
            .id()
    }

    /// Runs `frames` updates and returns the entities whose `$TST` keys fired, in order.
    fn keys_over(app: &mut App, frames: usize) -> Vec<Entity> {
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let mut fired = Vec::new();
        for _ in 0..frames {
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            fired.extend(
                cursor
                    .read(messages)
                    .filter(|ev| &ev.ident == b"$TST")
                    .map(|ev| ev.entity),
            );
        }
        fired
    }

    /// The animate list from its head.
    fn list_of(app: &App) -> Vec<Entity> {
        app.world().resource::<AnimateList>().walked()
    }

    /// The list is drained each frame (`0x821a20` at `0x79ac13`; `0x821c09`-`0x821c28`), so a
    /// prop set again links anew: the sort-table cull sets the nearer bucket first, so the
    /// farther prop links at the head ahead of it (`0x823f10` at `0x823f3b`-`0x823f4b`).
    #[test]
    fn a_prop_set_again_each_frame_follows_its_buckets_order() {
        let mut app = key_app();
        let building = one_group_building(&mut app, 0x8, [30.0, -10.0, 0.0], [120.0, 10.0, 10.0]);
        let far = prop_at(&mut app, building, [100.0, 0.0, 1.0]);
        keys_over(&mut app, 5);
        assert_eq!(list_of(&app), [far]);
        let near = prop_at(&mut app, building, [40.0, 0.0, 1.0]);
        assert_eq!(keys_over(&mut app, 5), [far, near]);
        assert_eq!(list_of(&app), [far, near]);
    }

    /// The room walk's cull (`0x799b70`) sets an interior prop the view rejects within 10 yd and
    /// stops one beyond (`0x799c18` -> `0x799c2f`): the far one unlinks and fires nothing; turned
    /// back into view both link anew, the far one stopped then set again in the same frame
    /// (`0x799c2f` with 0, `0x791e33` with 1).
    #[test]
    fn an_interior_prop_behind_the_camera_stays_within_ten_yards_and_unlinks_beyond() {
        let mut app = key_app();
        let room = one_group_building(&mut app, 0, [-20.0, -20.0, -5.0], [20.0, 20.0, 5.0]);
        let near = prop_at(&mut app, room, [-6.0, 0.0, 0.0]);
        let far = prop_at(&mut app, room, [-12.0, 0.0, 0.0]);
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        keys_over(&mut app, 2);
        assert_eq!(list_of(&app).len(), 2, "both in view link");
        look_along(&mut app, [1.0, 0.0, 0.0]);
        assert_eq!(
            keys_over(&mut app, 5),
            [near],
            "only the prop within 10 yd fires"
        );
        assert_eq!(list_of(&app), [near]);
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        keys_over(&mut app, 1);
        assert_eq!(
            list_of(&app),
            [near, far],
            "both link anew; the far prop stops and sets again at its room-walk place"
        );
    }

    /// A prop in a group the room walk does not visit gets no call from the room cull
    /// (`0x799b70` walks only the visited groups, `0x799310`), so it is not set and, the animate
    /// draining the list (`0x821c09`-`0x821c28`), unlinks and fires nothing.
    #[test]
    fn a_prop_in_a_room_the_walk_skips_unlinks_and_fires_nothing() {
        let mut app = key_app();
        let room = one_group_building(&mut app, 0, [10.0, -40.0, -5.0], [40.0, 40.0, 5.0]);
        let prop = prop_at(&mut app, room, [30.0, 0.0, 0.0]);
        keys_over(&mut app, 2);
        assert_eq!(list_of(&app), [prop]);
        app.world_mut()
            .get_mut::<benilla_world::wmo_portal::WmoPortalInstance>(room)
            .unwrap()
            .visible[0] = false;
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        assert_eq!(
            keys_over(&mut app, 5),
            Vec::<Entity>::new(),
            "the unvisited prop fires nothing"
        );
        assert!(list_of(&app).is_empty(), "and is unlinked");
    }

    /// The room walk stops an interior prop beyond 10 yd (`0x799c2f`) before its view keeps it and
    /// sets it (`0x799ca8` -> `0x791e33`), so each frame it relinks at the head after the sort
    /// table's sets, ahead of a prop the table newly linked.
    #[test]
    fn an_interior_prop_in_view_past_ten_yards_relinks_after_the_sort_table_each_frame() {
        let mut app = key_app();
        let room = one_group_building(&mut app, 0, [10.0, -10.0, -5.0], [40.0, 10.0, 5.0]);
        let inside = prop_at(&mut app, room, [20.0, 0.0, 0.0]);
        keys_over(&mut app, 2);
        assert_eq!(list_of(&app), [inside]);
        let outdoors = one_group_building(&mut app, 0x8, [30.0, 20.0, 0.0], [120.0, 40.0, 10.0]);
        let table = prop_at(&mut app, outdoors, [60.0, 30.0, 1.0]);
        keys_over(&mut app, 1);
        assert_eq!(list_of(&app), [inside, table]);
    }

    /// The sorted-models pass sets a left-out object within 33.3 yd and stops it beyond
    /// (`0x793510` against 1111.11, `0x793551`): behind the camera at 33 yd it stays, at 34 yd it
    /// unlinks.
    #[test]
    fn a_left_out_object_unlinks_past_a_third_of_a_hundred_yards() {
        let mut app = key_app();
        let inside = spawn_keyed_go(&mut app, [33.0, 0.0, 0.0], -1);
        let outside = spawn_keyed_go(&mut app, [34.0, 0.0, 0.0], -2);
        fire_frame(&mut app, &[inside, outside]);
        assert_eq!(list_of(&app).len(), 2);
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        assert_eq!(fire_frame(&mut app, &[inside, outside]), [inside]);
        assert_eq!(list_of(&app), [inside]);
    }

    /// A model whose host is torn down leaves the list; given its model again, it links anew in
    /// the frame's set order, keeping no place from before (`0x821c09`-`0x821c28`).
    #[test]
    fn a_torn_down_model_leaves_and_relinks_anew() {
        let mut app = key_app();
        let first = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -1);
        fire_frame(&mut app, &[first]);
        let second = spawn_keyed_go(&mut app, [40.0, 0.0, 0.0], -2);
        fire_frame(&mut app, &[first, second]);
        assert_eq!(list_of(&app), [second, first]);
        app.world_mut()
            .entity_mut(first)
            .remove::<benilla_assets::ModelAnimations>();
        app.update();
        assert_eq!(list_of(&app), [second], "the torn-down model unlinks");
        app.world_mut().entity_mut(first).insert(clip_anims(0, 0.5));
        assert_eq!(fire_frame(&mut app, &[first, second]), [second, first]);
    }

    /// A chunk's doodads are culled only after its box passes the frustum (`0x799df5` ->
    /// `0x799980` at `0x799e3f`): a map doodad whose chunk cell leaves the view is not set and,
    /// the animate draining the list (`0x821c09`-`0x821c28`), unlinks and fires nothing.
    #[test]
    fn a_doodad_whose_chunk_box_leaves_the_view_unlinks_and_fires_nothing() {
        let mut app = key_app();
        let center = benilla_assets::coords::wow_to_bevy([65.0, 0.0, 0.0]);
        let doodad = app
            .world_mut()
            .spawn((
                DoodadAnimHost::staged_map(0.5, center, true).with_box_size(2.0),
                clip_anims(0, 0.5),
                GlobalTransform::from_translation(center),
            ))
            .id();
        app.update();
        assert_eq!(list_of(&app), [doodad], "the in-view chunk links it");
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Turn to face −X: the chunk cell x 33..66 is behind the camera, so the chunk cull does
        // not run and the doodad is not set.
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        for _ in 0..3 {
            app.update();
        }
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired: Vec<Entity> = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        assert!(
            fired.is_empty(),
            "the unreached chunk doodad fires nothing: {fired:?}"
        );
        assert!(list_of(&app).is_empty(), "and unlinks");
    }

    /// An exterior group's doodads enter the buckets only after its box passes the frustum
    /// (`0x79a205` -> `0x7998a0` at `0x79a242`): turning the camera so the whole group box is
    /// behind it leaves the doodad unset and, the animate draining the list (`0x821c09`-
    /// `0x821c28`), unlinked and firing nothing.
    #[test]
    fn a_doodad_whose_group_box_leaves_the_view_unlinks_and_fires_nothing() {
        let mut app = key_app();
        let building = one_group_building(&mut app, 0x8, [60.0, -10.0, 0.0], [80.0, 10.0, 10.0]);
        let doodad = spawn_keyed_doodad(&mut app, building, [65.0, 0.0, 1.0], 0.5, 2.0);
        app.update();
        assert_eq!(list_of(&app), [doodad], "the in-view group links it");
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        for _ in 0..3 {
            app.update();
        }
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired: Vec<Entity> = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        assert!(
            fired.is_empty(),
            "the unreached group doodad fires nothing: {fired:?}"
        );
        assert!(list_of(&app).is_empty(), "and unlinks");
    }

    /// A chunk mesh carrying only its tile index, terrain heights and the MDDF/MODF references
    /// `FacetMap` links.
    fn ref_chunk(
        index_x: u32,
        index_y: u32,
        mcvt: Vec<f32>,
        doodad_refs: Vec<u32>,
        wmo_refs: Vec<u32>,
    ) -> benilla_formats::ChunkMesh {
        benilla_formats::ChunkMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: Vec::new(),
            layer_effect_ids: Vec::new(),
            layer_flags: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x,
            index_y,
            area_id: 0,
            impassable: false,
            liquids: Vec::new(),
            liquid_grids: Vec::new(),
            mcvt,
            base_z: 0.0,
            flags: 0,
            doodad_refs,
            wmo_refs,
        }
    }

    /// Moves the world camera to a WoW point looking along a WoW direction.
    fn place_camera(app: &mut App, at: [f32; 3], dir: [f32; 3]) {
        aim_camera(app, benilla_assets::coords::wow_to_bevy(at), dir);
    }

    /// A keyed doodad host of `building`'s group 0 at a WoW point, with a `box_size` yd placed
    /// box, a running player on node 0 and an `armed_at` of 0, born parked as at spawn.
    fn spawn_anim_doodad(
        app: &mut App,
        building: Entity,
        at: [f32; 3],
        radius: f32,
        box_size: f32,
    ) -> Entity {
        let center = benilla_assets::coords::wow_to_bevy(at);
        let anims = clip_anims(0, 0.5);
        let clock = *app.world().resource::<AnimClock>();
        let mut player = AnimPlayer::default();
        player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
        app.world_mut()
            .spawn((
                benilla_world::doodad_anim::DoodadAnimHost::staged(
                    radius,
                    center,
                    building,
                    &[0],
                    false,
                )
                .with_box_size(box_size),
                anims,
                player,
                GlobalTransform::from_translation(center),
                DoodadOrder::listed(&[0]),
            ))
            .id()
    }

    /// A host's animation state: its ticking flag, and whether it is parked.
    fn anim_state(app: &App, host: Entity) -> (bool, bool) {
        let world = app.world();
        let ticking = world.entity(host).get::<DoodadAnimHost>().unwrap().active;
        let parked = world.entity(host).contains::<AnimParked>();
        (ticking, parked)
    }

    /// A doodad the frustum rejects stays animating within 10 yd and fires its keys, while one
    /// rejected beyond 10 yd stops and fires nothing (`0x799a79` -> `0x799aab`/`0x799a8c`,
    /// `0x7988fc` -> `0x798926`/`0x79890f`).
    #[test]
    fn a_doodad_rejected_behind_the_camera_animates_within_ten_yards_and_stops_beyond() {
        let (mut app, building) = exterior_group_app();
        let near = spawn_anim_doodad(&mut app, building, [5.0, 0.5, 0.0], 0.5, 2.0);
        let far = spawn_anim_doodad(&mut app, building, [15.0, 0.5, 0.0], 0.5, 2.0);
        // In view facing +X: both link and animate.
        app.update();
        assert_eq!(anim_state(&app, near), (true, false), "near in view");
        assert_eq!(anim_state(&app, far), (true, false), "far in view");
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Turn to face +Y: the group box stays in view, both spheres are rejected by the side
        // plane, at 5 yd and at 15 yd from the camera.
        look_along(&mut app, [0.0, 1.0, 0.0]);
        for _ in 0..3 {
            app.update();
            assert_eq!(
                anim_state(&app, near),
                (true, false),
                "5 yd behind stays animating"
            );
        }
        assert_eq!(
            anim_state(&app, far),
            (false, true),
            "15 yd behind stops and parks"
        );
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        let fired: Vec<Entity> = cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect();
        assert!(
            fired.contains(&near),
            "the doodad within 10 yd behind keeps firing its keys: {fired:?}"
        );
        assert!(
            !fired.contains(&far),
            "the doodad beyond 10 yd fires nothing: {fired:?}"
        );
    }

    /// A doodad turned behind the camera within 10 yd is never stopped on the way out or back
    /// (`0x799a79` sets it animating; the culls never stop a model within 10 yd).
    #[test]
    fn a_doodad_within_ten_yards_leaving_view_and_returning_is_never_stopped() {
        let (mut app, building) = exterior_group_app();
        let near = spawn_anim_doodad(&mut app, building, [5.0, 0.5, 0.0], 0.5, 2.0);
        app.update();
        assert_eq!(anim_state(&app, near), (true, false), "in view");
        look_along(&mut app, [0.0, 1.0, 0.0]);
        for _ in 0..3 {
            app.update();
            assert_eq!(
                anim_state(&app, near),
                (true, false),
                "behind the camera within 10 yd: never stopped"
            );
        }
        look_along(&mut app, [1.0, 0.0, 0.0]);
        for _ in 0..3 {
            app.update();
            assert_eq!(
                anim_state(&app, near),
                (true, false),
                "back in view: still the same run"
            );
        }
    }

    /// An interior prop the room walk stops and sets again in one frame (past 10 yd, kept in
    /// view; `0x799c2f` with 0, `0x799ca8` -> `0x791e33` with 1) relinks at the head each frame
    /// without stopping or reseeking its player: the animate list only links and unlinks
    /// (`0x823f10`).
    #[test]
    fn a_prop_set_again_in_the_same_frame_is_never_stopped_or_reseeked() {
        let mut app = key_app();
        let room = one_group_building(&mut app, 0, [10.0, -10.0, -5.0], [40.0, 10.0, 5.0]);
        // A sealed room's own prop: the room walk sets it, no exterior window open.
        app.insert_resource(benilla_world::wmo_portal::ExteriorWindows::Windows(
            Vec::new(),
        ));
        let prop = spawn_anim_doodad(&mut app, room, [20.0, 0.0, 0.0], 0.5, 15.0);
        app.update();
        assert_eq!(
            anim_state(&app, prop),
            (true, false),
            "the in-view prop past 10 yd is set again and animates"
        );
        // Pin bone 0's start_ms: a stop and resume would re-arm and change start_ms.
        let pinned_start = {
            let now_ms = app.world().resource::<AnimClock>().now_ms;
            let mut player = app.world_mut().get_mut::<AnimPlayer>(prop).unwrap();
            player.seek_bone_ms(0, 750, now_ms);
            player.root().unwrap().current.start_ms
        };
        for _ in 0..4 {
            app.update();
            assert_eq!(
                anim_state(&app, prop),
                (true, false),
                "set again each frame without a stop"
            );
            let player = app.world().entity(prop).get::<AnimPlayer>().unwrap();
            let start = player.root().unwrap().current.start_ms;
            assert_eq!(
                start, pinned_start,
                "never reseeked: {start} vs {pinned_start}"
            );
        }
    }

    /// A model no cull reaches is not set this frame and, the animate draining the list
    /// (`0x821c09`-`0x821c28`), unlinks: a chunk doodad whose chunk box leaves the view stops
    /// animating and fires nothing, and one the last cull stopped stays stopped and fires nothing.
    #[test]
    fn a_doodad_no_cull_reaches_stops_and_fires_nothing() {
        let mut app = key_app();
        let spawn = |app: &mut App, at: [f32; 3]| {
            let center = benilla_assets::coords::wow_to_bevy(at);
            let anims = clip_anims(0, 0.5);
            let clock = *app.world().resource::<AnimClock>();
            let mut player = AnimPlayer::default();
            player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
            app.world_mut()
                .spawn((
                    DoodadAnimHost::staged_map(0.5, center, false).with_box_size(2.0),
                    anims,
                    player,
                    GlobalTransform::from_translation(center),
                ))
                .id()
        };
        let doodad = spawn(&mut app, [65.0, 0.0, 0.0]);
        let stopped = spawn(&mut app, [20.0, 0.0, 0.0]);
        app.update();
        assert_eq!(anim_state(&app, doodad), (true, false), "in view");
        assert_eq!(anim_state(&app, stopped), (true, false), "in view");
        // The camera at x = 32 facing +X: the second doodad's chunk cell [0, 33] still passes the
        // frustum, but its sphere sits 12 yd behind the camera, so the cull stops it (`0x799a8c`).
        place_camera(&mut app, [32.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        app.update();
        assert_eq!(
            anim_state(&app, stopped),
            (false, true),
            "rejected 12 yd behind a kept chunk cell stops"
        );
        assert_eq!(
            anim_state(&app, doodad),
            (true, false),
            "the doodad ahead is still set"
        );
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // The camera at x = 70 facing +X: both chunk cells (x ≤ 66.7) are behind it, so the chunk
        // cull runs for neither and neither is set this frame.
        place_camera(&mut app, [70.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let mut fired = Vec::new();
        for _ in 0..6 {
            app.update();
            assert_eq!(
                anim_state(&app, doodad),
                (false, true),
                "the unreached doodad unlinks, stops and parks"
            );
            assert_eq!(
                anim_state(&app, stopped),
                (false, true),
                "the unreached stopped doodad stays stopped"
            );
            fired.extend(keys_since(&app, &mut cursor));
        }
        assert!(
            fired.is_empty(),
            "no unreached doodad fires its keys: {fired:?}"
        );
    }

    /// A building's exterior group is culled by its grown box: `0x7b4fa0` (`0x7b4feb`) unions
    /// each placed doodad's box into the group box `[group+0x24]` that `0x79a205` tests. A lamp at
    /// x 85 outside its group's own 60..80 box is culled and links when the camera at x 81 looks
    /// past the group's wall.
    #[test]
    fn a_building_doodad_outside_its_groups_own_box_is_culled_by_the_grown_box() {
        use benilla_assets::{WmoGroupNav, WmoModel};
        use benilla_formats::{WmoDoodad, WmoDoodadSet};
        use benilla_movement::doodad;
        use benilla_movement::math::{Bounds, Vec3 as MVec3};
        use benilla_movement::terrain::MAP_ORIGIN;
        use benilla_movement::wmo;
        use benilla_world::terrain_stream::{FacetMap, FacetModels};
        use benilla_world::wmo_portal::WmoPlacementId;
        use std::sync::Arc;

        struct Models {
            m2: Arc<doodad::Model>,
            wmo: WmoModel,
        }
        impl FacetModels for Models {
            fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
                Some(self.m2.clone())
            }
            fn wmo(&self, _: &str) -> Option<&WmoModel> {
                Some(&self.wmo)
            }
        }

        let mut app = key_app();
        // The group's model box is x −80..−60 (world 60..80 under the placement's half turn);
        // its 1 yd MODD lamp at local −85 sits at world 85, outside the group's own box.
        let group_box = Bounds::new(MVec3::new(-80.0, -10.0, 0.0), MVec3::new(-60.0, 10.0, 10.0));
        let model = WmoModel {
            group_nav: vec![WmoGroupNav {
                flags: 0x8,
                bbox_min: [-80.0, -10.0, 0.0],
                bbox_max: [-60.0, 10.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            doodads: vec![WmoDoodad {
                model: "lamp.m2".into(),
                position: [-85.0, 0.0, 0.0],
                orientation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                color: [0; 4],
            }],
            doodad_sets: vec![WmoDoodadSet { start: 0, count: 1 }],
            group_doodad_refs: vec![vec![0]],
            movement: Some(Arc::new(wmo::Model {
                bounds: group_box,
                group_bounds: vec![group_box],
                group_flags: vec![0x8],
                ground_types: Vec::new(),
                blended: Vec::new(),
                portals: Default::default(),
                loaded: true,
                groups: vec![None],
            })),
            ..Default::default()
        };
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(model.clone());
        let building = app
            .world_mut()
            .spawn((
                benilla_world::wmo_portal::WmoPortalInstance {
                    handle,
                    world_from_local: bevy::math::Affine3A::IDENTITY,
                    name_set: 0,
                    visible: vec![true],
                    interior_fog: vec![false],
                    liquid_visited: vec![false],
                    views: Vec::new(),
                    flooded: vec![None],
                },
                WmoPlacementId(7),
            ))
            .id();
        let wmo_instance = benilla_formats::WmoInstance {
            model: "building.wmo".into(),
            position: [0.0, 0.0, 0.0],
            rotation: [0.0; 3],
            unique_id: 7,
            doodad_set: 0,
            name_set: 0,
            flags: 0,
            raw_position: [MAP_ORIGIN, 0.0, MAP_ORIGIN],
        };
        let m2 = Arc::new(doodad::Model {
            bounds: Bounds::new(MVec3::new(-0.5, -0.5, -0.5), MVec3::new(0.5, 0.5, 0.5)),
            ..doodad::Model::default()
        });
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(
            31,
            31,
            &[ref_chunk(0, 0, vec![0.0; 145], Vec::new(), vec![7])],
            &[],
            &[wmo_instance],
            None,
            &Models { m2, wmo: model },
        );
        app.insert_resource(map);
        let doodad = spawn_keyed_doodad(&mut app, building, [85.0, 0.0, 0.0], 0.5, 2.0);
        place_camera(&mut app, [81.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(
            keys_over(&mut app, 5),
            [doodad],
            "the grown group box keeps the lamp and links it"
        );
        assert_eq!(list_of(&app), [doodad]);
    }

    /// A map doodad with MDDF flag `0x1` carries the def flag `0x800` (`0x7beda0`/`0x7beda6`),
    /// which skips the scene add's feather (`0x791d65`/`0x791d6a`, alpha 1.0 from `0x791d5a`)
    /// at any distance: only the class its chunk is walked at cuts it (`0x7999bc`), so it links and
    /// fires in a near chunk and never in one past its level.
    #[test]
    fn a_map_doodad_with_mddf_flag_one_is_its_chunks_class_to_cut() {
        let mut app = key_app();
        let spawn = |app: &mut App, at: f32| {
            let center = benilla_assets::coords::wow_to_bevy([at, 0.0, 0.0]);
            app.world_mut()
                .spawn((
                    DoodadAnimHost::staged_map(0.5, center, true)
                        .with_box_size(1.0) // fade level 0: the 25..30 yd band
                        .with_no_fade(),
                    running_clip(0.5),
                    GlobalTransform::from_translation(center),
                ))
                .id()
        };
        let near = spawn(&mut app, 20.0);
        let _far = spawn(&mut app, 65.0);
        assert_eq!(
            keys_over(&mut app, 5),
            [near],
            "the near doodad links and fires; the one in a chunk past its class fires nothing"
        );
        assert_eq!(list_of(&app), [near]);
    }

    /// The scene add (`0x791cb0` at `0x799a2a`) sets a kept doodad animating only while its
    /// distance fade is above zero (`0x791daf`): one whose box is past its fade band is not
    /// reached, so it never links and fires nothing.
    #[test]
    fn a_doodad_kept_past_its_fade_band_stays_unlinked_and_fires_nothing() {
        let (mut app, building) = exterior_group_app();
        // A 1 yd box picks fade level 0, whose fade ends at 30 yd.
        let doodad = spawn_keyed_doodad(&mut app, building, [65.0, 5.0, 1.0], 0.5, 1.0);
        assert_eq!(
            keys_over(&mut app, 5),
            Vec::<Entity>::new(),
            "the faded doodad fires nothing"
        );
        assert!(
            list_of(&app).is_empty(),
            "and never links (doodad {doodad:?})"
        );
    }

    /// The room walk's 10 yd test stops an interior prop past 10 yd (`0x799c2f`) and the scene
    /// add (`0x799ca8` -> `0x791e33`) sets it again only while its distance fade is above zero
    /// (`0x791daf`): kept in view but past its fade, it stays stopped.
    #[test]
    fn an_interior_prop_kept_past_its_fade_band_stays_stopped() {
        let mut app = key_app();
        let room = one_group_building(&mut app, 0, [10.0, -10.0, -5.0], [300.0, 10.0, 5.0]);
        // `prop_at`'s 15 yd box picks fade level 2, whose fade ends at 200 yd.
        let prop = prop_at(&mut app, room, [205.0, 0.0, 0.0]);
        assert_eq!(
            keys_over(&mut app, 5),
            Vec::<Entity>::new(),
            "the faded interior prop fires nothing"
        );
        assert!(
            list_of(&app).is_empty(),
            "and stays stopped (prop {prop:?})"
        );
    }

    /// A `FacetMap` of tile `(31, 31)` with one flat chunk per `(index_x, index_y, mcrf_uids)`
    /// listing those unique ids, and a 1 yd placement per id in `placed_uids`.
    fn map_facet_map(
        chunks: &[(u32, u32, &[u32])],
        placed_uids: &[u32],
    ) -> benilla_world::terrain_stream::FacetMap {
        map_facet_tiles(&[(31, 31, chunks)], placed_uids)
    }

    /// A tile's chunks: `(index_x, index_y, mcrf_uids)` each list those unique ids.
    type ChunkRefs<'a> = (u32, u32, &'a [u32]);

    /// A `FacetMap` of tiles `(tile_x, tile_y, chunks)`, each chunk `(index_x, index_y, mcrf_uids)`
    /// listing those unique ids, with a 1 yd placement per id in `placed_uids`.
    fn map_facet_tiles(
        tiles: &[(u32, u32, &[ChunkRefs<'_>])],
        placed_uids: &[u32],
    ) -> benilla_world::terrain_stream::FacetMap {
        use benilla_movement::doodad;
        use benilla_movement::math::{Bounds, Vec3 as MVec3};
        use benilla_world::terrain_stream::{FacetMap, FacetModels};
        use std::sync::Arc;

        struct Hull(Arc<doodad::Model>);
        impl FacetModels for Hull {
            fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
                Some(self.0.clone())
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }
        let hull = Arc::new(doodad::Model {
            bounds: Bounds::new(MVec3::new(-0.5, -0.5, -0.5), MVec3::new(0.5, 0.5, 0.5)),
            ..doodad::Model::default()
        });
        let placed: Vec<benilla_formats::Doodad> = placed_uids
            .iter()
            .map(|&unique_id| benilla_formats::Doodad {
                model: format!("d{unique_id}.m2"),
                position: [0.0; 3],
                rotation: [0.0; 3],
                scale: 1.0,
                unique_id,
                flags: 0,
                raw_scale: 1024,
                raw_position: [0.0; 3],
            })
            .collect();
        let mut map = FacetMap::new(false, |_, _| true);
        for &(tile_x, tile_y, chunks) in tiles {
            let meshes: Vec<benilla_formats::ChunkMesh> = chunks
                .iter()
                .map(|&(index_x, index_y, refs)| {
                    ref_chunk(index_x, index_y, vec![0.0; 145], refs.to_vec(), Vec::new())
                })
                .collect();
            map.insert_tile(
                tile_x,
                tile_y,
                &meshes,
                &placed,
                &[],
                None,
                &Hull(hull.clone()),
            );
        }
        map
    }

    /// A keyed map doodad host at a WoW point carrying the placement id `uid`, a `$TST` key at
    /// 0.5 s on a 1 s clip and a 20 yd placed box (fade level 3, far edge 750 yd).
    fn spawn_map_doodad(app: &mut App, uid: u32, at: [f32; 3]) -> Entity {
        let center = benilla_assets::coords::wow_to_bevy(at);
        app.world_mut()
            .spawn((
                benilla_world::doodad_anim::DoodadAnimHost::staged_map(0.5, center, true)
                    .with_box_size(20.0),
                running_clip(0.5),
                GlobalTransform::from_translation(center),
                benilla_world::interact::WorldObject {
                    kind: benilla_world::model_render::ModelKind::Doodad,
                    label: String::new(),
                    id: uid,
                    detail: String::new(),
                },
            ))
            .id()
    }

    /// A map doodad listed by a chunk its sphere does not overlap takes that chunk's bucket
    /// (`0x7c3e70` puts the chunk in the sort table, `0x792d80` tail-links it by its facing-near
    /// corner point, `0x799d40` walks each bucket's chunks into `0x799980`): `d` is listed only by the
    /// chunk at row 12 (bucket 2) while its sphere sits in the chunk at row 15 (bucket 0, listing
    /// nothing), and `r` is listed by the chunk at row 13 (bucket 1), so the farther bucket fires
    /// first only when `d` takes its listing chunk's bucket.
    #[test]
    fn a_map_doodad_takes_the_bucket_of_a_chunk_listing_it_not_its_overlapping_chunk() {
        let mut app = key_app();
        place_camera(&mut app, [10.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(
            &[(15, 15, &[]), (15, 13, &[2]), (15, 12, &[1])],
            &[1, 2],
        ));
        let d = spawn_map_doodad(&mut app, 1, [15.0, 4.0, 0.5]);
        let r = spawn_map_doodad(&mut app, 2, [70.0, 4.0, 0.5]);
        assert_eq!(
            keys_over(&mut app, 5),
            [d, r],
            "d's listing chunk buckets to 2, r's to 1, and the farther bucket fires first"
        );
    }

    /// A map doodad no visible chunk's MCRF lists is not reached (`0x799d40` walks only the
    /// chunks' MCRF lists into `0x799980`): it never links and fires no key.
    #[test]
    fn a_map_doodad_no_visible_chunk_lists_is_not_reached() {
        let mut app = key_app();
        place_camera(&mut app, [10.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(15, 15, &[])], &[]));
        let _d = spawn_map_doodad(&mut app, 1, [15.0, 4.0, 0.5]);
        assert!(
            keys_over(&mut app, 5).is_empty(),
            "no visible chunk lists it, so its keys never fire"
        );
        assert!(list_of(&app).is_empty(), "and it never links");
    }

    fn reached(app: &App) -> Vec<Entity> {
        app.world().resource::<SceneDoodads>().reached().to_vec()
    }

    /// The doodad cull walks the lists of the chunks the chunk cull kept (`0x799980` from
    /// `0x799e3f`): of a tile's doodads only those are visited, however many are resident, and one
    /// a turned camera leaves is stopped and left out on that frame.
    #[test]
    fn only_the_kept_chunks_doodads_are_visited() {
        let mut app = key_app();
        // Facing +X from the tile's middle: row 5 is ahead, row 14 behind.
        let behind: Vec<u32> = (10..60).collect();
        let placed: Vec<u32> = (1..60).collect();
        place_camera(&mut app, [250.0, 250.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(8, 5, &[1]), (8, 14, &behind)], &placed));
        let ahead = spawn_map_doodad(&mut app, 1, [350.0, 250.0, 0.5]);
        for &uid in &behind {
            spawn_map_doodad(&mut app, uid, [50.0, 250.0, 0.5]);
        }
        app.update();
        assert_eq!(reached(&app), [ahead]);
        assert_eq!(app.world().resource::<SceneDoodads>().resident(), 51);
        assert_eq!(list_of(&app), [ahead]);
        let left_out = app
            .world_mut()
            .query::<&DoodadAnimHost>()
            .iter(app.world())
            .filter(|h| !h.kept && !h.linked)
            .count();
        assert_eq!(left_out, 50, "born kept, left out by the first cull");

        place_camera(&mut app, [250.0, 250.0, 1.0], [-1.0, 0.0, 0.0]);
        app.update();
        assert_eq!(reached(&app).len(), 50);
        assert!(!reached(&app).contains(&ahead));
        let host = app.world().get::<DoodadAnimHost>(ahead).unwrap();
        assert!(!host.linked && !host.kept, "no list reaches it: stopped");
    }

    /// The chunks' lists follow the tiles: a doodad is visited once a tile listing it joins, no
    /// more once it goes, and one despawned leaves its list.
    #[test]
    fn a_doodads_visit_follows_the_tile_that_lists_it() {
        let mut app = key_app();
        // Facing +X from the tile's middle: row 5 is ahead, row 14 behind.
        place_camera(&mut app, [250.0, 250.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(8, 14, &[1])], &[1]));
        let d = spawn_map_doodad(&mut app, 1, [350.0, 250.0, 0.5]);
        app.update();
        assert!(reached(&app).is_empty(), "the chunk behind lists it");
        app.insert_resource(map_facet_map(&[(8, 5, &[1])], &[1]));
        app.update();
        assert_eq!((reached(&app), list_of(&app)), (vec![d], vec![d]));
        app.world_mut()
            .resource_mut::<benilla_world::terrain_stream::FacetMap>()
            .remove_tile(31, 31);
        app.update();
        assert!(list_of(&app).is_empty(), "its tile went");
        app.insert_resource(map_facet_map(&[(8, 5, &[1])], &[1]));
        app.update();
        assert_eq!(list_of(&app), [d]);
        app.world_mut().despawn(d);
        app.update();
        assert!(reached(&app).is_empty());
        assert_eq!(app.world().resource::<SceneDoodads>().resident(), 0);
    }

    /// A doodad landing on the entity index of one that was linked and went is left out by its first
    /// cull like any other.
    #[test]
    fn a_doodad_on_a_gone_ones_entity_index_is_left_out() {
        let mut app = key_app();
        place_camera(&mut app, [250.0, 250.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(8, 5, &[1]), (8, 14, &[2])], &[1, 2]));
        let ahead = spawn_map_doodad(&mut app, 1, [350.0, 250.0, 0.5]);
        app.update();
        assert_eq!(list_of(&app), [ahead]);
        app.world_mut().despawn(ahead);
        // The next spawns come off the freed indices: take them up to the gone doodad's.
        let behind = (0..4096)
            .map(|_| spawn_map_doodad(&mut app, 2, [50.0, 250.0, 0.5]))
            .find(|e| e.index() == ahead.index())
            .expect("the index is given out again");
        app.update();
        let host = app.world().get::<DoodadAnimHost>(behind).unwrap();
        assert!(!host.kept && !host.linked);
    }

    /// A building's doodads are visited by the group that lists them (`0x7998a0` from `0x79a242`):
    /// none of a group its cull cut.
    #[test]
    fn a_cut_groups_doodads_are_not_visited() {
        let (mut app, building) = exterior_group_app();
        let prop = prop_at(&mut app, building, [60.0, 0.0, 0.0]);
        app.update();
        assert_eq!(reached(&app), [prop]);
        look_along(&mut app, [-1.0, 0.0, 0.0]);
        app.update();
        assert!(reached(&app).is_empty(), "the group's box is behind");
        let host = app.world().get::<DoodadAnimHost>(prop).unwrap();
        assert!(!host.linked && !host.kept);
    }

    /// A sealed room clears the sort table (`0x79aa67`), and only the room walk (`0x799b70`) goes
    /// over doodads: the room's own prop is kept and drawn, and a map doodad in the same view is
    /// neither, though its sphere is on screen.
    #[test]
    fn a_sealed_room_draws_its_own_props_and_no_map_doodad() {
        use benilla_world::wmo_portal::{ExteriorWindows, SortPortalView};
        let mut app = key_app();
        place_camera(&mut app, [250.0, 250.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(8, 5, &[1])], &[1]));
        let room = one_group_building(&mut app, 0, [240.0, 240.0, -5.0], [270.0, 260.0, 5.0]);
        let prop = prop_at(&mut app, room, [265.0, 250.0, 0.5]);
        let map = spawn_map_doodad(&mut app, 1, [350.0, 250.0, 0.5]);
        let state = |app: &App, e: Entity| {
            let host = app.world().get::<DoodadAnimHost>(e).unwrap();
            (host.kept, host.drawn)
        };
        app.update();
        assert_eq!(state(&app, prop), (true, true));
        assert_eq!(state(&app, map), (true, true), "open: on screen");
        app.insert_resource(SortPortalView {
            inside: true,
            view_depth: -1.0,
            ..default()
        });
        app.insert_resource(ExteriorWindows::Windows(Vec::new()));
        app.update();
        assert_eq!(state(&app, prop), (true, true), "the room's own");
        assert_eq!(state(&app, map), (false, false), "the cleared table's");
    }

    /// A body the culls left out is marked for the shadow maps when its sphere reaches one
    /// (`0x7bb9d0` tests the map's own box), and never with the maps off.
    #[test]
    fn a_body_left_out_casts_only_within_a_shadow_maps_reach() {
        let mut app = key_app();
        let bounds = SceneBounds {
            bbox: [Vec3::splat(-1.0), Vec3::splat(1.0)],
            radius: 1.0,
        };
        let mut body = |at: [f32; 3]| {
            app.world_mut()
                .spawn((
                    GlobalTransform::from_translation(benilla_assets::coords::wow_to_bevy(at)),
                    SceneAnimLinked::default(),
                    bounds,
                ))
                .id()
        };
        let near = body([-15.0, 0.0, 0.0]);
        let far = body([-300.0, 0.0, 0.0]);
        let cast = |app: &App, e: Entity| {
            assert!(!app.world().get::<SceneKept>(e).unwrap().0, "behind");
            app.world().get::<SceneCast>(e).unwrap().0
        };
        app.update();
        assert!(!cast(&app, near) && !cast(&app, far), "mode 0: no maps");
        app.insert_resource(EntityCasts::new(4, Vec3::NEG_Y, Some(Vec3::ZERO)));
        app.update();
        assert!(cast(&app, near), "within the 20 yd map");
        assert!(!cast(&app, far), "past every band that takes its size");
        // Mode 5's 640 yd band reaches it, but takes no sphere under 10 yd; its 160 yd one is short.
        app.insert_resource(EntityCasts::new(5, Vec3::NEG_Y, Some(Vec3::ZERO)));
        app.update();
        assert!(!cast(&app, far));
        app.world_mut().get_mut::<SceneBounds>(far).unwrap().radius = 12.0;
        app.update();
        assert!(cast(&app, far));
        app.insert_resource(EntityCasts::new(4, Vec3::NEG_Y, Some(Vec3::ZERO)));
        app.update();
        assert!(cast(&app, far), "an object is in the held bands too");
    }

    /// Two map doodads in one chunk follow the chunk's MCRF list (`0x7c6150` tail-links them in
    /// file order, `0x799980` walks the list head to tail and `0x823f10` head-links each set
    /// model, so the later MCRF entry fires first). `first` is spawned first, whose entity tie
    /// would fire it first.
    #[test]
    fn two_map_doodads_in_one_chunk_fire_in_mcrf_order() {
        let mut app = key_app();
        app.insert_resource(map_facet_map(&[(15, 15, &[1, 2])], &[1, 2]));
        let first = spawn_map_doodad(&mut app, 1, [15.0, 4.0, 0.5]);
        let second = spawn_map_doodad(&mut app, 2, [15.0, 8.0, 0.5]);
        assert_eq!(
            keys_over(&mut app, 5),
            [second, first],
            "the later MCRF entry fires first"
        );
    }

    /// Two map doodads in two chunks of one bucket follow the bucket list's chunk order
    /// (`0x7d6bf0` walks the 4x4 block from `0x7b4df0`'s depth-2 split in chunk-y outer, chunk-x
    /// inner order, `0x792d80` tail-links each chunk at `0x6ded60`, and `0x799d40` walks the list
    /// from its head): the chunk later in the tile's quadtree walk fires first. Chunks (index_x 0,
    /// index_y 1) and (index_x 5, index_y 0) share bucket 9; the first precedes the second in the
    /// quadtree's block order (low-x block before high-x block of the low-y half), where a
    /// row-major y-outer, x-inner index would put the second first.
    #[test]
    fn two_map_doodads_in_one_bucket_fire_in_reverse_bucket_list_order() {
        let mut app = key_app();
        // Facing (5, 1) gives both chunks' facing-near corners the same bucket-9 plane distance.
        place_camera(&mut app, [162.69, 439.20, 1.0], [5.0, 1.0, 0.0]);
        app.insert_resource(map_facet_map(&[(0, 1, &[1]), (5, 0, &[2])], &[1, 2]));
        // `early` is spawned first, so an entity tie would fire it first.
        let early = spawn_map_doodad(&mut app, 1, [483.0, 516.0, 0.5]);
        let late = spawn_map_doodad(&mut app, 2, [516.0, 350.0, 0.5]);
        assert_eq!(
            keys_over(&mut app, 5),
            [late, early],
            "the later chunk in the bucket list fires first"
        );
    }

    /// The `$TST` fire order of map doodads `(uid, WoW point)` spawned in the given order, the
    /// camera at `eye` looking along `dir`, over a tile whose chunks list MCRF uids as given.
    fn mcrf_fire_order(
        chunks: &[(u32, u32, &[u32])],
        doodads: &[(u32, [f32; 3])],
        eye: [f32; 3],
        dir: [f32; 3],
    ) -> Vec<u32> {
        let mut app = key_app();
        place_camera(&mut app, eye, dir);
        let uids: Vec<u32> = doodads.iter().map(|d| d.0).collect();
        app.insert_resource(map_facet_map(chunks, &uids));
        let spawned: Vec<(Entity, u32)> = doodads
            .iter()
            .map(|&(uid, at)| (spawn_map_doodad(&mut app, uid, at), uid))
            .collect();
        let uid_of = |e: Entity| spawned.iter().find(|s| s.0 == e).map(|s| s.1).unwrap();
        keys_over(&mut app, 5).into_iter().map(uid_of).collect()
    }

    /// A map doodad is bucketed by the chunk whose MCRF lists it (`0x799d40` hands each chunk's
    /// MCRF list to `0x799980` at `0x799e3f`), not the chunk under its sphere: doodad 1 stands in
    /// a bucket-1 chunk that lists nothing and is listed by a bucket-4 chunk, doodad 2 by a
    /// bucket-2 chunk, so 1 is set after 2 and fires first.
    #[test]
    fn a_map_doodad_listed_by_a_far_chunk_takes_that_chunks_bucket() {
        let fired = mcrf_fire_order(
            &[(14, 15, &[]), (14, 14, &[2]), (14, 12, &[1])],
            &[(1, [20.0, 60.0, 0.5]), (2, [60.0, 60.0, 0.5])],
            [-40.0, 50.0, 1.0],
            [1.0, 0.0, 0.0],
        );
        assert_eq!(fired, [1, 2], "doodad 1 takes its listing chunk's bucket 4");
    }

    /// A map doodad in view that no chunk's MCRF lists is never reached (`0x799980` walks only
    /// the MCRF lists): it never links and fires nothing, while its chunk's listed neighbour does.
    #[test]
    fn a_map_doodad_its_chunk_does_not_list_never_links() {
        let mut app = key_app();
        place_camera(&mut app, [-40.0, 50.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(14, 15, &[2])], &[1, 2]));
        let unlisted = spawn_map_doodad(&mut app, 1, [20.0, 60.0, 0.5]);
        let listed = spawn_map_doodad(&mut app, 2, [20.0, 55.0, 0.5]);
        let fired = keys_over(&mut app, 5);
        assert!(
            fired.contains(&listed),
            "the listed doodad fires: {fired:?}"
        );
        assert!(!fired.contains(&unlisted), "the unlisted one never fires");
        assert!(!list_of(&app).contains(&unlisted), "and never links");
    }

    /// A chunk reaches its MCRF doodads only when its box passes the frustum (`0x799df5`, reject
    /// `0x799dfc`): a doodad in view listed only by a chunk behind the camera is not reached.
    #[test]
    fn a_map_doodad_listed_only_by_a_chunk_behind_the_camera_is_not_reached() {
        let mut app = key_app();
        place_camera(&mut app, [90.0, 60.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(14, 15, &[1]), (14, 11, &[2])], &[1, 2]));
        let behind = spawn_map_doodad(&mut app, 1, [150.0, 60.0, 0.5]);
        let ahead = spawn_map_doodad(&mut app, 2, [150.0, 70.0, 0.5]);
        let fired = keys_over(&mut app, 5);
        assert!(
            fired.contains(&ahead),
            "the in-view chunk's doodad fires: {fired:?}"
        );
        assert!(
            !fired.contains(&behind),
            "the culled chunk's doodad never fires"
        );
        assert!(!list_of(&app).contains(&behind), "and never links");
    }

    /// A map doodad two visible chunks list is culled by the first one the walk reaches, the
    /// nearer bucket (`0x79a7f0` walks buckets ascending; the stamp at `0x7999dc`/`0x7999f5` lets
    /// later chunks skip it): doodad 1, listed first by a bucket-4 chunk and then by a bucket-2
    /// one, is set in bucket 2 before doodad 2's bucket 3, so 2 fires first.
    #[test]
    fn a_map_doodad_two_chunks_list_takes_the_nearer_chunks_bucket() {
        let fired = mcrf_fire_order(
            &[(14, 12, &[1]), (14, 13, &[2]), (14, 14, &[1])],
            &[(1, [20.0, 60.0, 0.5]), (2, [60.0, 60.0, 0.5])],
            [-40.0, 50.0, 1.0],
            [1.0, 0.0, 0.0],
        );
        assert_eq!(fired, [2, 1], "doodad 1 is set from its bucket-2 chunk");
    }

    /// One chunk's doodads are set in its MCRF order (`0x799980` walks the list `0x7c6150`
    /// tail-linked in file order), so the later entry fires first, whichever entity is older.
    #[test]
    fn one_chunks_doodads_fire_in_reverse_mcrf_order_whatever_the_spawn_order() {
        for doodads in [
            [(1, [20.0, 60.0, 0.5]), (2, [20.0, 40.0, 0.5])],
            [(2, [20.0, 40.0, 0.5]), (1, [20.0, 60.0, 0.5])],
        ] {
            let fired = mcrf_fire_order(
                &[(14, 15, &[2, 1])],
                &doodads,
                [-40.0, 50.0, 1.0],
                [1.0, 0.0, 0.0],
            );
            assert_eq!(
                fired,
                [1, 2],
                "MCRF [2, 1] sets 2 then 1 (spawned {doodads:?})"
            );
        }
    }

    /// Chunks in one bucket are set in the order the tile walk adds them (`0x792d80` tail-links
    /// at `0x792de6`, `0x799d40` walks from the head): `0x7b4df0` visits the high-y half's
    /// high-x quadrant before its low-x one, so chunk (8, 8) is set before (0, 8) and the
    /// doodad of (0, 8) fires first.
    #[test]
    fn one_buckets_chunks_follow_the_tile_walks_quadrant_order() {
        for doodads in [
            [(1, [250.0, 510.0, 0.5]), (2, [250.0, 250.0, 0.5])],
            [(2, [250.0, 250.0, 0.5]), (1, [250.0, 510.0, 0.5])],
        ] {
            let fired = mcrf_fire_order(
                &[(0, 8, &[1]), (8, 8, &[2])],
                &doodads,
                [-110.0, 380.0, 1.0],
                [1.0, 0.0, 0.0],
            );
            assert_eq!(
                fired,
                [1, 2],
                "chunk (8, 8) is set first (spawned {doodads:?})"
            );
        }
    }

    /// Within a 4x4 block the walk runs chunk y outer and chunk x inner (`0x7d6c10`/`0x7d6d04`
    /// outer, `0x7d6c30`/`0x7d6cf5` inner): chunks (1, 0) and (0, 1) in one bucket are set
    /// (1, 0) first, so the doodad of (0, 1) fires first.
    #[test]
    fn one_buckets_chunks_in_a_block_follow_chunk_y_then_chunk_x() {
        for doodads in [
            [(1, [485.0, 515.0, 0.5]), (2, [515.0, 485.0, 0.5])],
            [(2, [515.0, 485.0, 0.5]), (1, [485.0, 515.0, 0.5])],
        ] {
            let fired = mcrf_fire_order(
                &[(0, 1, &[1]), (1, 0, &[2])],
                &doodads,
                [300.0, 300.0, 1.0],
                [1.0, 1.0, 0.0],
            );
            assert_eq!(
                fired,
                [1, 2],
                "chunk (1, 0) is set first (spawned {doodads:?})"
            );
        }
    }

    /// A tile still waiting on its models carries its chunks' MCRF lists from the tile load
    /// (`0x7c6150` builds the lists with the chunk): its listed doodad is reached through the
    /// pending chunk's terrain box.
    #[test]
    fn a_pending_tiles_mcrf_list_reaches_its_doodad() {
        let mut app = key_app();
        place_camera(&mut app, [-40.0, 50.0, 1.0], [1.0, 0.0, 0.0]);
        let mut map = benilla_world::terrain_stream::FacetMap::new(false, |_, _| true);
        map.set_pending_boxes(
            31,
            31,
            &[ref_chunk(14, 15, vec![0.0; 145], vec![1], Vec::new())],
        );
        app.insert_resource(map);
        let doodad = spawn_map_doodad(&mut app, 1, [20.0, 60.0, 0.5]);
        assert!(
            keys_over(&mut app, 5).contains(&doodad),
            "the pending chunk's MCRF list reaches it"
        );
        assert_eq!(list_of(&app), [doodad], "and it links");
    }

    /// Re-sizes a doodad's placed box, which picks its fade level, with def flag `0x800`, so that
    /// only a cull's class can cut it (`0x791d65`).
    fn unfeathered(app: &mut App, doodad: Entity, box_size: f32) {
        let mut doodad = app.world_mut().entity_mut(doodad);
        let host = doodad.take::<DoodadAnimHost>().expect("a doodad host");
        doodad.insert(host.with_box_size(box_size).with_no_fade());
    }

    /// The exterior-doodad cull passes over a doodad whose fade level is below the chunk's class
    /// (`0x7999bc`), the chunk's distance and not the doodad's own: beside the camera but listed by
    /// a chunk 150 yd off, a 3 yd doodad (level 1) is not reached and a 10 yd one (level 2) is; a
    /// near chunk listing the small one reaches it.
    #[test]
    fn a_map_doodad_below_its_chunks_class_is_passed_over_for_the_next_chunk_naming_it() {
        let run = |chunks: &[ChunkRefs<'_>]| {
            let mut app = key_app();
            place_camera(&mut app, [10.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
            app.insert_resource(map_facet_map(chunks, &[1, 2]));
            let small = spawn_map_doodad(&mut app, 1, [40.0, 4.0, 0.5]);
            let large = spawn_map_doodad(&mut app, 2, [40.0, 4.0, 0.5]);
            unfeathered(&mut app, small, 3.0);
            unfeathered(&mut app, large, 10.0);
            keys_over(&mut app, 5);
            let listed = list_of(&app);
            (listed.contains(&small), listed.contains(&large))
        };
        assert_eq!(run(&[(15, 10, &[1, 2])]), (false, true), "class 2");
        assert_eq!(
            run(&[(15, 10, &[1, 2]), (15, 14, &[1])]),
            (true, true),
            "the near chunk's class takes it"
        );
    }

    /// On a map whose chunks name their doodads by falling size (`MPHD` bit 3, `0xcf08d0` bit
    /// `0x8`) a chunk's walk ends at the first below its class (`0x799b41`): the one named after it
    /// is not reached, whatever its size.
    #[test]
    fn a_sorted_chunks_walk_ends_at_the_first_doodad_below_its_class() {
        let run = |by_size: bool| {
            let mut app = key_app();
            place_camera(&mut app, [10.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
            // The map's own placements are 1 yd boxes, level 0 or 1, under the class 2.
            let mut map = map_facet_map(&[(15, 10, &[1, 2])], &[1, 2]);
            map.set_doodads_by_size(by_size);
            app.insert_resource(map);
            let after = spawn_map_doodad(&mut app, 2, [40.0, 4.0, 0.5]);
            keys_over(&mut app, 5);
            list_of(&app).contains(&after)
        };
        assert!(run(false), "an unsorted chunk's walk goes on");
        assert!(!run(true), "a sorted one's returns");
    }

    /// A 3 yd doodad (level 1) and a 10 yd one (level 2) of `building`, both past the feather, at a
    /// WoW point: whether each links.
    fn small_and_large_link(app: &mut App, building: Entity, at: [f32; 3]) -> (bool, bool) {
        let [small, large] = [3.0, 10.0].map(|size| {
            let prop = prop_at(app, building, at);
            unfeathered(app, prop, size);
            prop
        });
        keys_over(app, 5);
        let listed = list_of(app);
        (listed.contains(&small), listed.contains(&large))
    }

    /// The room walk passes over a doodad below its group's class (`0x799bb2`), taken from the group
    /// box's nearest corner (`0x79a2c3`) and not from the doodad: 150 yd into a room that starts
    /// 150 yd off only the large one is reached, and in one that starts by the camera both are.
    #[test]
    fn a_prop_below_its_rooms_class_is_passed_over() {
        let run = |start: f32| {
            let mut app = key_app();
            let room = one_group_building(&mut app, 0, [start, -20.0, -5.0], [190.0, 20.0, 5.0]);
            small_and_large_link(&mut app, room, [160.0, 0.0, 0.0])
        };
        assert_eq!(run(150.0), (false, true));
        assert_eq!(run(5.0), (true, true), "the group's class, not the prop's");
    }

    /// An exterior group's doodads take the class of the bucket they are walked in (`0x798821`): in a
    /// group that starts by the camera the small one is reached near it and not 150 yd off.
    #[test]
    fn a_group_doodad_below_its_buckets_class_is_passed_over() {
        let run = |at: f32| {
            let mut app = key_app();
            let group = one_group_building(&mut app, 0x8, [5.0, -20.0, -5.0], [190.0, 20.0, 5.0]);
            small_and_large_link(&mut app, group, [at, 0.0, 0.0])
        };
        assert_eq!(run(160.0), (false, true));
        assert_eq!(run(20.0), (true, true));
    }

    /// Each doodad read raises the box of every chunk naming it while its tile still settles
    /// (`0x7b55e0` over its parents, `0x7b4fb5`), so a doodad 38 yd tall in a flat chunk is reached
    /// when only its top is in view.
    #[test]
    fn a_doodad_read_in_a_settling_tile_raises_its_chunks_box() {
        use benilla_movement::doodad;
        use benilla_movement::math::{Bounds, Vec3 as MVec3};
        let run = |raised: bool| {
            let mut app = key_app();
            // Pitched 60 degrees up on a 90 degree view: its lower edge climbs 15 degrees.
            place_camera(&mut app, [-40.0, 50.0, 1.0], [1.0, 0.0, 1.732]);
            let mut map = benilla_world::terrain_stream::FacetMap::new(false, |_, _| true);
            map.set_pending_boxes(
                31,
                31,
                &[ref_chunk(14, 15, vec![0.0; 145], vec![1], Vec::new())],
            );
            if raised {
                let tall = doodad::Model {
                    bounds: Bounds::new(MVec3::new(-0.5, -0.5, 0.0), MVec3::new(0.5, 0.5, 38.0)),
                    ..doodad::Model::default()
                };
                let placed = benilla_formats::Doodad {
                    model: "tall.m2".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: 1.0,
                    unique_id: 1,
                    flags: 0,
                    raw_scale: 1024,
                    raw_position: [0.0; 3],
                };
                map.raise_pending(31, 31, &placed, std::sync::Arc::new(tall));
            }
            app.insert_resource(map);
            let doodad = spawn_map_doodad(&mut app, 1, [20.0, 60.0, 35.0]);
            keys_over(&mut app, 5);
            list_of(&app).contains(&doodad)
        };
        assert!(!run(false), "the flat chunk is out of view");
        assert!(run(true), "its raised box is in it");
    }

    /// The tile walk adds a chunk only when its 4x4 block rect overlaps the frustum corners'
    /// chunk rect (`0x7d6ccc` -> `0x7d6690`, the bounding box of the frustum corners converted at
    /// `0x7959cb`-`0x795a42`): chunk (12, 12) sits one 4x4 block past the frustum's chunk-X edge
    /// though its box still passes the per-plane frustum test at the cone's far corner. Its
    /// listed doodad is not reached; the in-rect control chunk (0, 12) is.
    #[test]
    fn a_map_doodad_in_a_chunk_block_outside_the_frustum_chunk_rect_is_not_reached() {
        let mut app = key_app();
        place_camera(&mut app, [-669.0, 928.0, 0.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_map(&[(0, 12, &[1]), (12, 12, &[2])], &[1, 2]));
        let control = spawn_map_doodad(&mut app, 1, [-600.0, 928.0, 0.0]);
        let beyond = spawn_map_doodad(&mut app, 2, [-600.0, 928.0, 10.0]);
        // Fade level 4, which no chunk's class passes over: the chunks stand 769 yd off.
        unfeathered(&mut app, control, 150.0);
        unfeathered(&mut app, beyond, 150.0);
        assert_eq!(
            keys_over(&mut app, 5),
            [control],
            "the control chunk's doodad fires; the block past the frustum rect does not (beyond {beyond:?})"
        );
        assert_eq!(
            list_of(&app),
            [control],
            "the doodad of the block past the frustum rect is not reached"
        );
    }

    /// Two same-bucket chunks in two tiles follow the areas' distance order (`0x7b5950`: each
    /// area's bounds `[area+0x24]` to the point at `0xcd7778`/`0xcd777c` at `0x7b5ae3`, sorted
    /// nearest first at `0x7b5b4c` by `0x7b47f0`, walked at `0x7b5c41` into `0x7b4df0`), not the
    /// tile index: chunk (index_x 15, index_y 2) of tile (31, 31) and chunk (index_x 0, index_y
    /// 2) of tile (32, 31) share bucket 4, and moving the camera across the tiles' shared edge
    /// makes either area the nearer one. The farther area's chunk is set later, so its doodad
    /// fires first.
    #[test]
    fn two_same_bucket_chunks_in_two_tiles_follow_the_nearer_area() {
        let fired = |cam_y: f32| {
            let mut app = key_app();
            place_camera(&mut app, [300.0, cam_y, 1.0], [1.0, 0.0, 0.0]);
            app.insert_resource(map_facet_tiles(
                &[(31, 31, &[(15, 2, &[1])]), (32, 31, &[(0, 2, &[2])])],
                &[1, 2],
            ));
            let one = spawn_map_doodad(&mut app, 1, [450.0, 10.0, 0.5]);
            let two = spawn_map_doodad(&mut app, 2, [450.0, -10.0, 0.5]);
            keys_over(&mut app, 5)
                .into_iter()
                .map(|e| {
                    if e == one {
                        1
                    } else {
                        assert_eq!(e, two);
                        2
                    }
                })
                .collect::<Vec<u32>>()
        };
        assert_eq!(
            fired(-50.0),
            [1, 2],
            "tile (32, 31) is nearer: its chunk is set first, so tile (31, 31)'s doodad fires first"
        );
        assert_eq!(
            fired(50.0),
            [2, 1],
            "tile (31, 31) is nearer: its chunk is set first, so tile (32, 31)'s doodad fires first"
        );
    }

    /// The areas' distance order measures from the area of interest (`0x780860`), the position
    /// of the unit the camera follows (`0x74b620` -> `0x7815c0`), not the camera: with the camera
    /// nearer tile (31, 31) and the followed body nearer tile (32, 31), tile (32, 31)'s chunk is
    /// set first, so tile (31, 31)'s doodad fires first.
    #[test]
    fn the_area_order_measures_from_the_followed_body_not_the_camera() {
        let mut app = key_app();
        place_camera(&mut app, [300.0, 50.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(benilla_world::terrain_stream::ViewFocus::body(
            [300.0, -50.0, 1.0],
            true,
        ));
        app.insert_resource(map_facet_tiles(
            &[(31, 31, &[(15, 2, &[1])]), (32, 31, &[(0, 2, &[2])])],
            &[1, 2],
        ));
        let one = spawn_map_doodad(&mut app, 1, [450.0, 10.0, 0.5]);
        let two = spawn_map_doodad(&mut app, 2, [450.0, -10.0, 0.5]);
        assert_eq!(
            keys_over(&mut app, 5),
            [one, two],
            "the body's nearer area (32, 31) is walked first, whatever the camera's"
        );
    }

    /// A map doodad listed by chunks in two tiles in one bucket takes the nearer area's chunk
    /// (`0x7b5950` orders the areas, `0x7b4df0` walks each area's chunks): chunks of tile (32, 31)
    /// list doodad 1 at quadtree rank 9 and doodad 2 at rank 8 while tile (31, 31) also lists
    /// doodad 1, and the camera sits nearer tile (32, 31). Taking tile (31, 31)'s chunk would set
    /// doodad 1 before doodad 2 and fire 2 first; the nearer area's chunk sets 1 after 2.
    #[test]
    fn a_two_tile_doodad_takes_the_nearer_areas_chunk() {
        let mut app = key_app();
        place_camera(&mut app, [300.0, -50.0, 1.0], [1.0, 0.0, 0.0]);
        app.insert_resource(map_facet_tiles(
            &[
                (31, 31, &[(15, 2, &[1])]),
                (32, 31, &[(0, 2, &[2]), (1, 2, &[1])]),
            ],
            &[1, 2],
        ));
        let one = spawn_map_doodad(&mut app, 1, [450.0, -50.0, 0.5]);
        let two = spawn_map_doodad(&mut app, 2, [450.0, -10.0, 0.5]);
        let fired: Vec<u32> = keys_over(&mut app, 5)
            .into_iter()
            .map(|e| {
                if e == one {
                    1
                } else {
                    assert_eq!(e, two);
                    2
                }
            })
            .collect();
        assert_eq!(
            fired,
            [1, 2],
            "doodad 1 takes tile (32, 31)'s rank-9 chunk, set after doodad 2's rank-8 chunk"
        );
    }

    /// A map doodad host of the scaffold's chunk grid at a WoW point, its player running clip 0
    /// born parked as at spawn.
    fn spawn_chunk_doodad(app: &mut App, at: [f32; 3]) -> Entity {
        let center = benilla_assets::coords::wow_to_bevy(at);
        let anims = clip_anims(0, 0.5);
        let clock = *app.world().resource::<AnimClock>();
        let mut player = AnimPlayer::default();
        player.arm_bone(0, 0, &anims.clips[0], ArmParams::default(), &clock);
        player.seek_bone_ms(0, 750, clock.now_ms);
        app.world_mut()
            .spawn((
                DoodadAnimHost::staged_map(0.5, center, false).with_box_size(2.0),
                anims,
                player,
                GlobalTransform::from_translation(center),
            ))
            .id()
    }

    /// A host's gate state (animating, parked) and its player's root `start_ms`.
    fn gate_state(app: &App, host: Entity) -> ((bool, bool), Option<i64>) {
        let start = app
            .world()
            .entity(host)
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .map(|s| s.current.start_ms);
        (anim_state(app, host), start)
    }

    /// The `$TST` keys fired since `cursor`, by host.
    fn keys_since(
        app: &App,
        cursor: &mut bevy::ecs::message::MessageCursor<AnimSoundEvent>,
    ) -> Vec<Entity> {
        let messages = app.world().resource::<Messages<AnimSoundEvent>>();
        cursor
            .read(messages)
            .filter(|ev| &ev.ident == b"$TST")
            .map(|ev| ev.entity)
            .collect()
    }

    /// Straight behind the camera, a chunk doodad the frustum rejects within 10 yd keeps its run
    /// and fires its keys; one beyond 10 yd stops on the same frame and fires nothing (`0x799a79`
    /// -> `0x799aab` set / `0x799a8c` stop, before the time advance `0x81c9c0` at `0x79ac08`).
    #[test]
    fn a_chunk_doodad_straight_behind_the_camera_animates_within_ten_yards_only() {
        let mut app = key_app();
        let near = spawn_chunk_doodad(&mut app, [-6.0, 0.0, 0.0]);
        let far = spawn_chunk_doodad(&mut app, [-16.0, 0.0, 0.0]);
        // Facing −X from x = −1: both in view, both set.
        place_camera(&mut app, [-1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
        app.update();
        assert_eq!(anim_state(&app, near), (true, false), "near in view");
        assert_eq!(anim_state(&app, far), (true, false), "far in view");
        let now_ms = app.world().resource::<AnimClock>().now_ms;
        for e in [near, far] {
            app.world_mut()
                .get_mut::<AnimPlayer>(e)
                .unwrap()
                .seek_bone_ms(0, 750, now_ms);
        }
        let near_start = app
            .world()
            .entity(near)
            .get::<AnimPlayer>()
            .unwrap()
            .root()
            .unwrap()
            .current
            .start_ms;
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Turn to +X: the chunk box still holds the eye, both spheres sit behind it, 5 and 15 yd.
        place_camera(&mut app, [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        app.update();
        assert_eq!(
            gate_state(&app, near),
            ((true, false), Some(near_start)),
            "5 yd behind: the same run, never stopped or reseeked"
        );
        assert_eq!(
            anim_state(&app, far),
            (false, true),
            "15 yd behind: stopped and parked on the turning frame itself"
        );
        let mut fired = keys_since(&app, &mut cursor);
        for _ in 0..6 {
            app.update();
            assert_eq!(gate_state(&app, near), ((true, false), Some(near_start)));
            assert_eq!(anim_state(&app, far), (false, true));
            fired.extend(keys_since(&app, &mut cursor));
        }
        assert!(
            fired.contains(&near),
            "5 yd behind fires its key: {fired:?}"
        );
        assert!(
            !fired.contains(&far),
            "15 yd behind fires nothing: {fired:?}"
        );
    }

    /// A model no cull reaches is not set this frame: the animate drains the list every frame
    /// (`0x821c09`-`0x821c28`), so a linked doodad unlinks and stops, and a stopped one stays
    /// stopped and fires nothing.
    #[test]
    fn an_unreached_doodad_leaves_the_list_and_stops() {
        let mut app = key_app();
        let near = spawn_chunk_doodad(&mut app, [-6.0, 0.0, 0.0]);
        let far = spawn_chunk_doodad(&mut app, [-16.0, 0.0, 0.0]);
        place_camera(&mut app, [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        app.update();
        assert_eq!(anim_state(&app, near), (true, false), "set within 10 yd");
        assert_eq!(anim_state(&app, far), (false, true), "stopped beyond");
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        // Step forward to x = 5: the chunk box (x ≤ 0) leaves the view, so no cull reaches either.
        place_camera(&mut app, [5.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let mut fired = Vec::new();
        for _ in 0..6 {
            app.update();
            assert_eq!(
                anim_state(&app, near),
                (false, true),
                "unreached at 11 yd: unlinked, stopped and parked"
            );
            assert_eq!(
                anim_state(&app, far),
                (false, true),
                "unreached: still stopped"
            );
            fired.extend(keys_since(&app, &mut cursor));
        }
        assert!(fired.is_empty(), "no unreached doodad fires: {fired:?}");
    }

    mod building_chain;
}

#[cfg(test)]
#[path = "scene_keys_1800_tests.rs"]
mod tests_1800;

#[cfg(test)]
#[path = "scene_keys_link_tests.rs"]
mod link_tests;

#[cfg(test)]
#[path = "scene_keys_attached_tests.rs"]
mod attached_tests;

#[cfg(test)]
#[path = "scene_keys_place_tests.rs"]
mod place_tests;
