//! The mount transition re-seats the rider and destroys nothing on it: the held item and the aura
//! glow hung off its bone anchor stay the same entities through a mount, a dismount and a re-mount.

use super::*;
use benilla_assets::{ModelJoint, ModelSkeleton};
use benilla_protocol::ObjectFields;

use crate::entities::{BoneAttach, VisualAttached};
use crate::net::ObjectStore;

/// `UNIT_FIELD_MOUNTDISPLAYID` (index 133), the wire's one mounted signal.
const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
/// The mount's attachment-0 bone in the fixture mount rig.
const SEAT_BONE: u16 = 3;

/// A standing rider: one consumer anchor (the rig's only child) with a held item and a persistent
/// spell-effect root under it, in the shape `attach_spell_fx` builds.
struct Standing {
    app: App,
    rider: Entity,
    anchor: Entity,
    held: Entity,
    glow: Entity,
}

/// A one-bone rig buffer rooted at `frame`, with `anchor` registered as bone 0's consumer anchor.
fn rig_at(frame: Entity, anchor: Entity) -> RigPose {
    let skeleton = ModelSkeleton {
        joints: vec![ModelJoint {
            parent: -1,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        }],
        ..Default::default()
    };
    let mut rig = RigPose::new(frame, &skeleton);
    rig.anchors.push((0, anchor));
    rig
}

fn mounted_on(display: u32) -> ObjectStore {
    ObjectStore(ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, display)]))
}

fn stand() -> Standing {
    let mut app = App::new();
    app.add_systems(Update, reseat_mounts);

    let rider = app
        .world_mut()
        .spawn((
            NetEntity {
                kind: EntityKind::Player,
                display_id: Some(42),
                scale: 1.0,
            },
            mounted_on(0),
            VisualAttached,
            AppliedMount(0),
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    let anchor = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default(), ChildOf(rider)))
        .id();
    let held = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default(), ChildOf(anchor)))
        .id();
    let glow = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default(), ChildOf(anchor)))
        .id();
    let rig = rig_at(rider, anchor);
    app.world_mut().entity_mut(rider).insert(rig);
    app.update();
    Standing {
        app,
        rider,
        anchor,
        held,
        glow,
    }
}

impl Standing {
    fn field(&mut self, display: u32) {
        self.app
            .world_mut()
            .entity_mut(self.rider)
            .insert(mounted_on(display));
        self.app.update();
    }

    /// Finish the mount child's build as `attach_entity_visuals` would: attached, with the
    /// attachment-0 point the seat hangs from.
    fn mount_attaches(&mut self) -> Entity {
        let child = self.mount_child().expect("a mount child was ordered");
        // The seat joint spawns on demand from the mount's pose, so the test gives only the pose.
        let pose =
            benilla_world::testing::test_rig_pose(child, &[Vec3::ZERO; SEAT_BONE as usize + 1]);
        self.app.world_mut().entity_mut(child).insert((
            VisualAttached,
            pose,
            BoneAttach {
                points: [(0u16, (SEAT_BONE, Vec3::Y))].into_iter().collect(),
                markers: Default::default(),
            },
        ));
        self.app.update();
        child
    }

    fn mount_child(&self) -> Option<Entity> {
        self.app
            .world()
            .entity(self.rider)
            .get::<MountChild>()
            .map(|c| c.0)
    }

    fn frame(&self) -> Entity {
        self.app
            .world()
            .entity(self.rider)
            .get::<RigPose>()
            .unwrap()
            .joints_root
    }

    fn parent_of(&self, e: Entity) -> Option<Entity> {
        self.app.world().entity(e).get::<ChildOf>().map(|c| c.0)
    }

    fn applied(&self) -> u32 {
        self.app
            .world()
            .entity(self.rider)
            .get::<AppliedMount>()
            .map_or(0, |a| a.0)
    }

    fn attachments_alive(&self) -> bool {
        let w = self.app.world();
        w.get_entity(self.anchor).is_ok()
            && w.get_entity(self.held).is_ok()
            && w.get_entity(self.glow).is_ok()
    }
}

/// The reference re-parents the body model onto the mount and never re-creates it: the same anchor,
/// held item and glow root, now under the mount's seat.
#[test]
fn mounting_re_seats_the_rig_and_destroys_nothing_on_the_rider() {
    let mut s = stand();
    s.field(2404);
    assert_eq!(s.applied(), 0, "still standing while the mount model loads");
    assert_eq!(s.frame(), s.rider, "…on its own frame");
    assert!(s.attachments_alive(), "…and nothing was torn down to wait");

    s.mount_attaches();
    assert_eq!(s.applied(), 2404);
    assert!(
        s.attachments_alive(),
        "the anchor, the held item and the aura glow all survive the mount"
    );
    let seat = s.frame();
    assert_ne!(seat, s.rider, "the rig re-rooted onto a seat anchor");
    assert_eq!(
        s.parent_of(s.anchor),
        Some(seat),
        "the rig's anchor moved onto the seat",
    );
    assert_eq!(
        (s.parent_of(s.held), s.parent_of(s.glow)),
        (Some(s.anchor), Some(s.anchor)),
        "and everything hanging off it rode along, unmoved",
    );
}

/// Dismount detaches the body onto its own frame and destroys the mount model.
#[test]
fn dismounting_puts_the_rig_back_on_its_own_frame_and_keeps_the_glow() {
    let mut s = stand();
    s.field(2404);
    let child = s.mount_attaches();
    let seat = s.frame();
    let loops = crate::vehicle::VehicleSeatLoop(vec![(1, 158)]);
    s.app.world_mut().entity_mut(s.rider).insert(loops);

    s.field(0);
    assert_eq!(s.applied(), 0);
    assert_eq!(s.frame(), s.rider, "the body is back at the unit matrix");
    let rider = s.app.world().entity(s.rider);
    assert!(
        !rider.contains::<crate::vehicle::VehicleSeatLoop>(),
        "the seats' anims go with the mount (`0x71792e`)"
    );
    assert_eq!(s.parent_of(s.anchor), Some(s.rider));
    assert!(
        s.mount_child().is_none(),
        "the `[unit+0xdc]` handle cleared"
    );
    assert!(
        s.app.world().get_entity(child).is_err() && s.app.world().get_entity(seat).is_err(),
        "the mount model and its seat are destroyed",
    );
    assert!(s.attachments_alive(), "the rider's own visual is untouched");
}

/// A re-mount is the reference's two calls in order: tear the old seat down, then build the new
/// one.
#[test]
fn a_re_mount_tears_the_old_seat_down_before_it_builds_the_new_one() {
    let mut s = stand();
    s.field(2404);
    let first = s.mount_attaches();

    s.field(2405);
    assert!(
        s.app.world().get_entity(first).is_err(),
        "the old mount model is destroyed first",
    );
    assert_eq!(s.frame(), s.rider, "…the body detached onto its own frame");
    assert_eq!(s.applied(), 0);

    s.app.update(); // the build leg orders the new model
    s.mount_attaches();
    assert_eq!(s.applied(), 2405);
    assert_eq!(s.parent_of(s.anchor), Some(s.frame()));
    assert!(s.attachments_alive());
}

/// A field that zeroes mid-load leaves `AppliedMount` at 0, so the diff also keys on the ordered
/// mount; otherwise the horse arrives riderless and stays for the unit's life.
#[test]
fn a_mount_ordered_and_then_cancelled_mid_load_is_dropped() {
    let mut s = stand();
    s.field(2404);
    let pending = s.mount_child().expect("ordered");
    s.field(0);
    assert!(
        s.app.world().get_entity(pending).is_err(),
        "the ordered-but-unseated mount is destroyed",
    );
    assert!(s.mount_child().is_none());
    assert_eq!(s.frame(), s.rider);
    s.app.update();
    assert!(s.mount_child().is_none(), "and it stays gone — no churn");
}

#[test]
fn a_field_that_moves_mid_load_drops_the_pending_mount() {
    let mut s = stand();
    s.field(2404);
    let pending = s.mount_child().expect("ordered");
    s.field(2405);
    assert!(
        s.app.world().get_entity(pending).is_err(),
        "the child built for the display we left is dropped",
    );
    s.app.update();
    let replacement = s.mount_child().expect("re-ordered");
    assert_eq!(
        s.app
            .world()
            .entity(replacement)
            .get::<NetEntity>()
            .unwrap()
            .display_id,
        Some(2405),
    );
}

/// A mount with no attachment 0 fails the reference's seat-present test: it logs and leaves the
/// body at the unit matrix. The field is still stamped, so the diff cannot churn.
#[test]
fn a_mount_without_a_seat_leaves_the_body_at_the_unit_matrix() {
    let mut s = stand();
    s.field(2404);
    let child = s.mount_child().expect("ordered");
    s.app.world_mut().entity_mut(child).insert((
        VisualAttached,
        BoneAttach {
            points: Default::default(),
            markers: Default::default(),
        },
    ));
    s.app.update();
    assert_eq!(s.applied(), 2404, "stamped — the diff cannot churn");
    assert_eq!(s.frame(), s.rider);
    assert!(s.attachments_alive());
}

/// A mount child rides its rider's appear ramp: it carries the rider's arrival, which the arrival
/// stamp leaves alone, as the reference writes the unit's one fade onto the mount model.
#[test]
fn a_mount_child_carries_its_riders_arrival() {
    use crate::entities::Arrival;
    use bevy::ecs::world::CommandQueue;

    let mut app = App::new();
    app.init_resource::<Time>()
        .add_systems(Update, crate::entities::stamp_arrivals);
    app.world_mut()
        .resource_mut::<Time>()
        .advance_to(std::time::Duration::from_secs(5));
    let rider = app
        .world_mut()
        .spawn((Transform::default(), Visibility::default(), Arrival(1.0)))
        .id();
    let mut queue = CommandQueue::default();
    let child = {
        let mut commands = Commands::new(&mut queue, app.world());
        spawn_mount_child(&mut commands, rider, 7, 1.0, false, Some(Arrival(1.0)))
    };
    queue.apply(app.world_mut());
    app.update();
    assert_eq!(
        app.world().get::<Arrival>(child),
        Some(&Arrival(1.0)),
        "the mount fades on its rider's clock, not from its own spawn"
    );
}

/// `SMSG_DISMOUNT` on a mount carrying a passenger holds the copy, the unit reading unmounted
/// (`0x741a97`); with no passenger it drops the mount (`0x741aab`).
#[test]
fn a_dismount_with_passengers_holds_the_mount() {
    use bevy::ecs::system::RunSystemOnce;
    const HOST: u64 = 0x0000_0000_0000_0011;
    let mut world = World::new();
    world.init_resource::<crate::net::GuidIndex>();
    world.init_resource::<Messages<MountDropped>>();
    let host = world
        .spawn(ObjectStore(
            ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 25_871)])
                .into_created(benilla_protocol::messages::ObjectType::Player),
        ))
        .id();
    world
        .resource_mut::<crate::net::GuidIndex>()
        .0
        .insert(HOST, host);
    let rider = world
        .spawn(crate::vehicle::Passenger {
            vehicle: HOST,
            seat: 1,
            state: crate::vehicle::SEATED,
        })
        .id();
    let dismount = |world: &mut World| {
        world
            .run_system_once_with(
                on_dismount,
                benilla_protocol::SessionEvent::Dismount { guid: HOST },
            )
            .unwrap();
    };
    dismount(&mut world);
    let store = world.get::<ObjectStore>(host).unwrap();
    assert!(!store.0.unit_is_mounted(), "held");
    assert_eq!(store.0.unit_mount_copy(), 25_871, "the copy stays");
    world.despawn(rider);
    world.get_mut::<ObjectStore>(host).unwrap().0 =
        ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 25_871)])
            .into_created(benilla_protocol::messages::ObjectType::Player);
    dismount(&mut world);
    let store = world.get::<ObjectStore>(host).unwrap();
    assert_eq!(store.0.unit_mount_display_id(), 0, "dropped");
}

/// `Dismount()` (`0x51d170` -> `0x7412e0`) sends `CMSG_CANCEL_MOUNT_AURA` and drops the copy in the
/// same call (`0x741398`), so the next read is on foot; a mount carrying a passenger is held
/// instead (`0x741377`), the unit reading unmounted with its copy kept.
#[test]
fn the_local_dismount_drops_or_holds_the_copy_in_its_call() {
    const ME: u64 = 0x0000_0000_0000_0007;
    let fresh = |world: &mut World, me: Entity| {
        world.get_mut::<ObjectStore>(me).unwrap().0 =
            ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 25_871)])
                .into_created(benilla_protocol::messages::ObjectType::Player);
    };
    let mut world = World::new();
    let (tx, rx) = crossbeam_channel::unbounded();
    world.insert_resource(crate::net::NetCommands(tx));
    world.insert_resource(crate::net::SelfGuid(Some(ME)));
    world.init_resource::<Messages<MountDropped>>();
    let me = world
        .spawn((crate::net::SelfPlayer, ObjectStore(ObjectFields::default())))
        .id();
    fresh(&mut world, me);
    crate::ui_shapeshift::dismount(&mut world);
    let store = world.get::<ObjectStore>(me).unwrap();
    assert!(!store.0.unit_is_mounted(), "dropped in the call");
    assert_eq!(store.0.unit_mount_copy(), 0, "no copy left");
    assert_eq!(
        world.resource::<Messages<MountDropped>>().len(),
        1,
        "the drop's teardown"
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [crate::net::ClientCommand::CancelMountAura]
    ));
    fresh(&mut world, me);
    let rider = world
        .spawn(crate::vehicle::Passenger {
            vehicle: ME,
            seat: 1,
            state: crate::vehicle::SEATED,
        })
        .id();
    crate::ui_shapeshift::dismount(&mut world);
    let store = world.get::<ObjectStore>(me).unwrap();
    assert!(!store.0.unit_is_mounted(), "held in the call");
    assert_eq!(store.0.unit_mount_copy(), 25_871, "the copy stays");
    assert_eq!(rx.try_iter().count(), 1, "sent once more");
    world.despawn(rider);
}

/// A sender holding no `World` (a mounted swing, a cast's dismount) queues the copy's drop with
/// its commands, applied before the frame's next reader.
#[test]
fn a_queued_dismount_tail_drops_the_copy() {
    use bevy::ecs::world::CommandQueue;
    let mut world = World::new();
    world.init_resource::<Messages<MountDropped>>();
    let me = world
        .spawn((
            crate::net::SelfPlayer,
            ObjectStore(
                ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 25_871)])
                    .into_created(benilla_protocol::messages::ObjectType::Player),
            ),
        ))
        .id();
    let mut queue = CommandQueue::default();
    crate::entities::queue_drop_own_mount(&mut Commands::new(&mut queue, &world));
    queue.apply(&mut world);
    assert!(!world.get::<ObjectStore>(me).unwrap().0.unit_is_mounted());
}
