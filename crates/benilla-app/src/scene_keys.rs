//! The frame's unit, GameObject and placed-doodad animation keys, fired in one walk of the scene's
//! animate list ([`benilla_world::scene_list`]): the scene's time advance (`0x81c9c0` at
//! `0x79ac08`) walks it from the head, the last model set animating first, after the world update
//! whose room walk set this frame's views. The three write one [`AnimSoundEvent`] stream, whose
//! order is the order the router plays the one-shots, claims the ambient emitter pool's 32 entries
//! and draws a kit's file from the one random stream.
//!
//! Within a lane the walk runs 12340's set order backwards, and that order is the map's link order:
//! the map entity list's order for objects (`0xaeedd0`, reversed by a bucket's head link at
//! `0x792f46`; the room's objects use it in place of the group's entity link list, which
//! head-links GameObjects at `0x7c1ff0` and relinks on move at `0x7c2f80`), the listing group's
//! MODR order for doodads (`0x7bf740`), and the portal walk's visit order for rooms (`0x799310`);
//! the chunk lane orders by entity until the chunks' MCRF references are read (#1804).
//!
//! A transport's model is a world object too, its keys the doodad callback's (`0x7bd5a0`): a
//! tram's `$DSL`/`$DSO` and the ship keys (`$EWT`, `$EAC`, `$EMV`, `$EDC`) its object effects
//! take ([`crate::sound::object_effect`]).
//!
//! A doodad's key is a `$DSL`/`$DSO`/`$SND` on its own idle sequence: a lamp's hum, a campfire's
//! crackle. The reference arms every placed doodad but scans an event track only for a model in
//! the frame's animate list, which the scene's culls refill each frame: frustum, horizon occlusion,
//! and a distance fade above zero. A doodad outside that set fires nothing and holds none of the
//! pool's entries; scanning every resident doodad would let far, inaudible ones take the pool's
//! channels by claim order. A bind-posed model with a sound marker gets a clock-only host
//! (`doodad_anim::spawn_anim_host`). A registration is released only by `$DSE`, a `$DSL` naming
//! another id, or the doodad's teardown, so a campfire behind the camera keeps sounding.
//!
//! A doodad's clock is [`DoodadAnimHost::arm_clock`]'s, which the gate's resume seeks the player
//! to. Its scan window is one frame wide off the absolute scene clock, which the reference advances
//! whether or not the model is linked, with no persisted cursor: markers crossed while culled are
//! lost, and on re-link the watchdog re-arms at offset 0. So a parked host's track memory is
//! dropped and its resume is an arm frame.

use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_world::doodad_anim::DoodadAnimHost;
use benilla_world::rig_anim::RigPose;
use benilla_world::scene_list::{
    self, DoodadOrder, MapLinkOrder, Placed, SceneBounds, SceneCull, SceneRooms, SetStep, SortView,
};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::UnitWmoRoom;

use crate::creature_anim::events::{fire_unit_keys, ScannedUnit, UnitTracks};
use crate::creature_anim::{advance_track, scan_events, AnimSoundEvent, EventFrame, TrackMemory};
use crate::go_anim::{GoAnim, ScannedGo};
use crate::transport::Transport;
use benilla_assets::ModelAnimations;

/// Per doodad host: its clock and the frame its fired keys resolve in.
type ScannedDoodad = (
    Entity,
    &'static DoodadAnimHost,
    &'static ModelAnimations,
    &'static GlobalTransform,
    Option<&'static RigPose>,
);

/// Per GameObject: its model box and sphere and its room, which place it in the scene's culls.
type PlacedGo = (Option<&'static SceneBounds>, Option<&'static UnitWmoRoom>);
/// The objects whose model keys fire: the animated types, and the transports (`0x7bd5a0`).
type KeyedGo = Or<(With<GoAnim>, With<Transport>)>;

/// Which model one animate-list link is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Model {
    Doodad,
    Object,
    Unit,
}

/// One frame's animate list, reused: each model's set step and entity.
#[derive(Default)]
pub(crate) struct AnimateList(Vec<(SetStep, Entity, Model)>);

/// The walk order of an animate list: the reverse of set order (`0x823f10` links at the head),
/// each lane's ties carried by [`SetStep`]; the chunk lane orders by entity until the chunks' MCRF
/// references are read (#1804).
fn walk_order(list: &mut [(SetStep, Entity, Model)]) {
    list.sort_unstable_by_key(|&(step, entity, _)| std::cmp::Reverse((step, entity)));
}

/// Fires the keys each animating unit, GameObject and placed doodad crossed this frame, in the
/// animate list's order.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(crate) fn fire_scene_anim_keys(
    time: Res<Time>,
    camera: Query<(Entity, &GlobalTransform, &Projection), With<WorldCamera>>,
    distance: Res<ViewDistance>,
    rooms: SceneRooms,
    doodads: Query<ScannedDoodad>,
    doodad_orders: Query<&'static DoodadOrder>,
    gos: Query<(ScannedGo, PlacedGo), KeyedGo>,
    units: Query<ScannedUnit>,
    map_orders: Query<&'static MapLinkOrder>,
    placed: crate::pass_now::PlacedNow,
    (mut list, mut last, mut tracks): (Local<AnimateList>, Local<TrackMemory>, Local<UnitTracks>),
    mut out: MessageWriter<AnimSoundEvent>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
) {
    let catalog = anim_data.as_deref().map(|d| &d.0);
    // No world camera, no world scene render and no animate list: a rig harness's units fire
    // while their park lets them animate.
    let Ok((camera_entity, camera, projection)) = camera.single() else {
        last.clear();
        for (entity, anims, player, drv, parked, world, pose, _) in &units {
            if parked {
                tracks.forget(entity);
                continue;
            }
            let unit = (entity, anims, player, drv, world, pose);
            fire_unit_keys(unit, &placed, catalog, &mut tracks, &mut out);
        }
        return;
    };
    // The culls and the keys read this frame's world matrices, which the sorted models set ahead
    // of the time advance (`0x7197d0` at `0x71fed0`); Bevy's propagation runs after the animate.
    let camera = &placed.global(camera_entity).unwrap_or(*camera);
    let view = SortView::of_camera(camera);
    // The culls' sphere tests, through the clip matrix the frame's room walk flooded with.
    let cull = SceneCull::of_camera(camera, projection, distance.farclip);
    let AnimateList(list) = &mut *list;
    list.clear();
    for (entity, host, ..) in &doodads {
        // The worklist gate: `active` is `gate_doodad_anim`'s animate-set verdict, this frame's,
        // from the world update ahead of the render.
        if !host.active {
            continue;
        }
        match scene_list::doodad_step(host, doodad_orders.get(entity).ok(), &view, &rooms) {
            Some(step) => list.push((step, entity, Model::Doodad)),
            None => _ = last.remove(&entity),
        }
    }
    for ((entity, _, _, _, world, _), (bounds, room)) in &gos {
        let world = placed.global(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        let link = map_orders.get(entity).copied().unwrap_or_default();
        match scene_list::object_step(&view, &cull, &at, link, room, &rooms) {
            Some(step) => list.push((step, entity, Model::Object)),
            None => _ = last.remove(&entity),
        }
    }
    // A unit is a map entity on the GameObjects' cull path: the culls' sphere tests (`0x793060`,
    // `0x793270`) or the sorted-models pass within 33.3 yd (`0x793450`), on this frame's room walk.
    // Nothing else sets it animating (`0x823f10`'s callers), so one left out fires no key.
    for (entity, _, _, _, _, world, _, (bounds, room)) in &units {
        let world = placed.global(entity).unwrap_or(*world);
        let at = Placed::of(bounds, &world);
        let link = map_orders.get(entity).copied().unwrap_or_default();
        match scene_list::object_step(&view, &cull, &at, link, room, &rooms) {
            Some(step) => list.push((step, entity, Model::Unit)),
            None => tracks.forget(entity),
        }
    }
    walk_order(list);
    trace!(
        "scene keys: {} models walked, {} objects, first {:?}, last {:?}",
        list.len(),
        list.iter().filter(|m| m.2 == Model::Object).count(),
        list.first().map(|m| m.0),
        list.last().map(|m| m.0),
    );
    for &(_, entity, model) in list.iter() {
        match model {
            Model::Doodad => {
                if let Ok((_, host, anims, world, pose)) = doodads.get(entity) {
                    let world = placed.global(entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.global(p.joints_root));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    fire_doodad(host, anims, entity, &time, &frame, &mut last, &mut out);
                }
            }
            Model::Object => {
                if let Ok(((_, anims, player, _, world, pose), _)) = gos.get(entity) {
                    let world = placed.global(entity).unwrap_or(*world);
                    let root = pose.and_then(|p| placed.global(p.joints_root));
                    let frame = EventFrame {
                        world: &world,
                        rig: pose.zip(root.as_ref()),
                    };
                    crate::go_anim::fire_go_keys(
                        entity, anims, player, &frame, &mut last, &mut out,
                    );
                }
            }
            Model::Unit => {
                if let Ok((entity, anims, player, drv, _, world, pose, _)) = units.get(entity) {
                    let unit = (entity, anims, player, drv, world, pose);
                    fire_unit_keys(unit, &placed, catalog, &mut tracks, &mut out);
                }
            }
        }
    }
    // Keep only the live, set-animating models' tracks: a resume re-arms rather than replaying
    // what the park skipped, and placements stream in and out by the tens of thousands. The memory
    // holds the active few, so this costs far less than a removal per parked model.
    last.retain(|e, _| doodads.get(*e).is_ok_and(|(_, host, ..)| host.active) || gos.contains(*e));
}

/// Fires the event keys a doodad host's armed clip crossed this frame. A variation re-roll changes
/// the node, so [`advance_track`] sees a fresh arm and never scans across it.
fn fire_doodad(
    host: &DoodadAnimHost,
    anims: &ModelAnimations,
    entity: Entity,
    time: &Time,
    frame: &EventFrame<'_>,
    last: &mut TrackMemory,
    out: &mut MessageWriter<AnimSoundEvent>,
) {
    let Some((node, cur)) = host.arm_clock(time.elapsed_secs()) else {
        return; // a gseq-only host with no sound arm
    };
    let Some(clip) = anims.clips.iter().find(|c| c.node == node) else {
        return;
    };
    // A clock-only host has no rig, so its keys resolve at the placement.
    if let Some(prev) = advance_track(last, entity, node, cur) {
        scan_events(clip, entity, prev, cur, frame, out);
    }
}

pub(crate) fn plugin(app: &mut App) {
    // The scene's time advance (`0x81c9c0` at `0x79ac08`, inside `0x79a870`) fires the keys.
    app.add_systems(
        PostUpdate,
        fire_scene_anim_keys.in_set(crate::go_anim::AnimKeyFire),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::scene_list::{LeftOut, MapLinkOrder, RoomLane, RoomTie, SortLane, SortTie};

    fn e(n: u32) -> Entity {
        Entity::from_raw_u32(n).expect("valid entity id")
    }

    /// The walk order of `list`, as the entities it fires.
    fn walked(mut list: Vec<(SetStep, Entity, Model)>) -> Vec<Entity> {
        walk_order(&mut list);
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
            SetStep::SortTable(3, SortLane::Chunk, SortTie::Entity),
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
            SetStep::SortTable(2, SortLane::Chunk, SortTie::Entity),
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
        let building = e(9);
        let link = MapLinkOrder::default();
        let outside = (
            SetStep::SortTable(
                63,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 63,
                    group: 0,
                    modr: 0,
                },
            ),
            e(1),
            Model::Doodad,
        );
        let prop = (
            SetStep::Room(building, 4, 4, RoomLane::Doodad, RoomTie::Doodad(0)),
            e(2),
            Model::Doodad,
        );
        let chest = (
            SetStep::Room(building, 4, 4, RoomLane::Object, RoomTie::Object(link)),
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
            SetStep::SortTable(3, SortLane::Chunk, SortTie::Entity),
            e(1),
            Model::Doodad,
        );
        let roomed = (
            SetStep::Room(e(9), 2, 2, RoomLane::Object, RoomTie::Object(link)),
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
        let behind = (SetStep::LeftOut(LeftOut::Rejected, 0), e(5), Model::Unit);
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
        let chest = (SetStep::LeftOut(LeftOut::Rejected, 0), e(2), Model::Object);
        let prop = (
            SetStep::Room(e(9), 4, 4, RoomLane::Doodad, RoomTie::Doodad(0)),
            e(3),
            Model::Doodad,
        );
        let linked = (SetStep::LeftOut(LeftOut::Interior, 0), e(4), Model::Object);
        assert_eq!(
            walked(vec![near, chest, prop, linked]),
            [e(2), e(4), e(3), e(1)]
        );
    }

    /// Two objects in one bucket: the map entity list is walked head to tail (`0x7b5590`) into
    /// the bucket's head (`0x792f46`), so the cull sets the bucket list backwards (`0x793060`) and
    /// the walk fires in map entity list order (`0xaeedd0`).
    #[test]
    fn two_objects_in_one_bucket_fire_in_map_entity_list_order() {
        let first = MapLinkOrder(-1);
        let second = MapLinkOrder(-2);
        // The first enterer has the larger entity id, so an entity tie would fire it first.
        let a = (
            SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(first)),
            ),
            e(2),
            Model::Object,
        );
        let b = (
            SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(second)),
            ),
            e(1),
            Model::Object,
        );
        assert_eq!(
            walked(vec![a, b]),
            [e(1), e(2)],
            "the second enterer, at the map entity list's head, fires first"
        );
    }

    /// Two doodads of one exterior group: the group's MODR order (`0x7bf740`) tail-links them
    /// into the bucket's doodad list as the group is culled (`0x79995f`), and the cull walks that
    /// list from its head (`0x7987a0`), so the later MODR entry fires first.
    #[test]
    fn two_group_doodads_fire_in_reverse_modr_order() {
        let tie = |modr| SortTie::Group {
            cull_bucket: 1,
            group: 0,
            modr,
        };
        // MODR entry 0 has the larger entity id, so an entity tie would fire it first.
        let earlier = (
            SetStep::SortTable(1, SortLane::Group, tie(0)),
            e(2),
            Model::Doodad,
        );
        let later = (
            SetStep::SortTable(1, SortLane::Group, tie(1)),
            e(1),
            Model::Doodad,
        );
        assert_eq!(
            walked(vec![earlier, later]),
            [e(1), e(2)],
            "the later MODR entry fires first"
        );
    }

    /// Two rooms: the room walk takes its groups in the portal walk's visit order (`0x799310`,
    /// tail link `0x799366`), so the later visit fires first.
    #[test]
    fn rooms_fire_in_reverse_visit_order() {
        let building = e(9);
        // The first visit is group 1, the later one group 0: the reverse of group index order.
        let first_visit = (
            SetStep::Room(building, 0, 1, RoomLane::Doodad, RoomTie::Doodad(0)),
            e(1),
            Model::Doodad,
        );
        let later_visit = (
            SetStep::Room(building, 4, 0, RoomLane::Doodad, RoomTie::Doodad(0)),
            e(2),
            Model::Doodad,
        );
        assert_eq!(
            walked(vec![first_visit, later_visit]),
            [e(2), e(1)],
            "the later visit fires first"
        );
    }
}
