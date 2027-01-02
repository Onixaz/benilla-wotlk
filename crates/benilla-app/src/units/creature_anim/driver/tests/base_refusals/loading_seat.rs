//! Seat anims asked of a model still loading (`0x832ae4`, `0x834330`), through the vehicle's move,
//! its seats and the driver.

use std::time::Duration;

use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::SessionEvent;
use benilla_world::rig_anim::RigPose;

use super::*;
use crate::game_world::transport::TransportRider;
use crate::units::entities::mount::MountChild;
use crate::units::vehicle::{
    hold_move, seat_frame, seat_placing, set_ride, TransitWait, Vehicle, VehicleTables,
};
use benilla_session::net::{Guid, GuidIndex, NetEntity, ObjectStore, SelfGuid};

const ME: u64 = 0x10;
const CART: u64 = 0xF150_0000_0000_0001;
/// The key-bone slot, and the bone it names.
const KEY: u8 = 4;
const BONE: u16 = 1;

/// A cart whose seat 0 enters with [`LIFT_OFF`], exits with [`LAND`] and rides [`HOLD`], on
/// `bone`; its model is `rig`'s unit, still loading.
struct Cart {
    rig: Rig,
    cart: Entity,
    me: Entity,
    model: Option<(ModelAnimations, AnimPlayer)>,
}

fn unit_store() -> ObjectStore {
    ObjectStore(
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        ])
        .into_created(ObjectType::Unit),
    )
}

fn net_unit() -> NetEntity {
    NetEntity {
        kind: benilla_protocol::EntityKind::Unit,
        display_id: Some(1),
        scale: 1.0,
    }
}

impl Cart {
    /// The cart's own model is the loading one.
    fn new(bone: i32) -> Self {
        let mut rig = Rig::new();
        let cart = rig.unit;
        let model = Self::unload(&mut rig);
        Self::of(rig, cart, bone, model)
    }

    /// A built cart body, or one still loading, under a mount whose model is the loading one.
    fn mounted(bone: i32, body_built: bool) -> Self {
        let mut rig = Rig::new();
        let model = Self::unload(&mut rig);
        let cart = rig.app.world_mut().spawn(net_unit()).id();
        if body_built {
            rig.app
                .world_mut()
                .entity_mut(cart)
                .insert(crate::units::entities::VisualAttached);
        }
        Self::of(rig, cart, bone, model)
    }

    fn unload(rig: &mut Rig) -> (ModelAnimations, AnimPlayer) {
        let unit = rig.unit;
        let mut e = rig.app.world_mut().entity_mut(unit);
        e.insert(net_unit());
        e.remove::<AnimDriver>();
        let mut anims = e.take::<ModelAnimations>().unwrap();
        anims.pose = std::sync::Arc::new(benilla_assets::PoseSource {
            bone_parents: vec![-1, 0],
            bone_key_ids: vec![-1, i16::from(KEY)],
            key_bones: vec![(KEY, BONE)],
            ..Default::default()
        });
        (anims, e.take::<AnimPlayer>().map(|_| default()).unwrap())
    }

    fn of(mut rig: Rig, cart: Entity, bone: i32, model: (ModelAnimations, AnimPlayer)) -> Self {
        let world = rig.app.world_mut();
        world.entity_mut(cart).insert((
            Guid(CART),
            unit_store(),
            Transform::default(),
            Vehicle {
                id: 36,
                raw_facing: 0.0,
            },
        ));
        let me = world
            .spawn((
                Guid(ME),
                unit_store(),
                net_unit(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        let root = world.spawn_empty().id();
        world
            .entity_mut(me)
            .insert(RigPose::new(root, &Default::default()));
        let mut index = GuidIndex::default();
        index.0.insert(ME, me);
        index.0.insert(CART, cart);
        world.insert_resource(index);
        world.insert_resource(SelfGuid(Some(ME)));
        world.init_resource::<Time<Real>>();
        let mut cat = VehicleCatalog::default();
        let mut seat_ids = [0; 8];
        seat_ids[0] = 7;
        cat.vehicles.insert(
            36,
            VehicleRec {
                id: 36,
                seat_ids,
                ..Default::default()
            },
        );
        cat.seats.insert(
            7,
            VehicleSeatRec {
                id: 7,
                flags: 0x40_0000 | 0x8_0000 | 0x2_0000,
                vehicle_anims: [i32::from(LIFT_OFF), i32::from(LAND), i32::from(HOLD)],
                vehicle_anim_bones: [bone; 3],
                ..Default::default()
            },
        );
        world.insert_resource(VehicleTables::of_catalog(cat));
        Self {
            rig,
            cart,
            me,
            model: Some(model),
        }
    }

    fn enter(&mut self) -> bool {
        let ev = SessionEvent::ObjectUpdateEnd;
        hold_move(self.rig.app.world_mut(), self.me, Some(CART), 0, &ev)
    }

    fn exit(&mut self) -> bool {
        let ev = SessionEvent::ObjectUpdateEnd;
        hold_move(self.rig.app.world_mut(), self.me, None, -1, &ev)
    }

    /// Seated by its create, no motion.
    fn seated(&mut self) {
        let ride = TransportRider {
            transport_guid: CART,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat: 0,
        };
        set_ride(self.rig.app.world_mut(), self.me, Some(ride), false);
        self.frame(0);
    }

    fn leaves(&mut self) {
        set_ride(self.rig.app.world_mut(), self.me, None, false);
        self.frame(0);
    }

    fn frame(&mut self, ms: u64) {
        let world = self.rig.app.world_mut();
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(ms));
        seat_frame(world);
        advance(&mut self.rig.app, ms);
    }

    /// `ms` in tenths of a second.
    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 100 {
            self.frame(100);
        }
    }

    /// The loading model is built.
    fn load(&mut self) {
        let (anims, player) = self.model.take().unwrap();
        self.rig.app.world_mut().entity_mut(self.rig.unit).insert((
            anims,
            player,
            AnimDriver::default(),
            crate::units::entities::VisualAttached,
        ));
        self.frame(0);
        self.frame(0);
    }

    fn waits(&self) -> bool {
        self.rig
            .app
            .world()
            .entity(self.me)
            .contains::<TransitWait>()
    }

    /// The anim on the key bone or the whole model.
    fn plays(&self, whole: bool) -> Option<u16> {
        if whole {
            return self.rig.base();
        }
        let e = self.rig.app.world().entity(self.rig.unit);
        let clip = e.get::<AnimPlayer>()?.bone(BONE)?.current.clip?;
        Some(e.get::<ModelAnimations>()?.clip(clip)?.anim_id)
    }

    fn started_ms(&self, whole: bool) -> i64 {
        let e = self.rig.app.world().entity(self.rig.unit);
        let player = e.get::<AnimPlayer>().unwrap();
        let bone = if whole { 0 } else { BONE };
        player.bone(bone).unwrap().current.start_ms
    }
}

/// Both kinds: the column, and whether it plays on the whole model.
const KINDS: [(i32, bool); 2] = [(-1, true), (KEY as i32, false)];

/// An enter asked of a loading vehicle is queued, plays as the model appears, as of its ask, and
/// the move waits for its end (`0x832ae4`, `0x834330`, `0x748070`).
#[test]
fn an_enter_asked_of_a_loading_vehicle_plays_as_it_loads_and_holds_the_move() {
    for (bone, whole) in KINDS {
        let mut c = Cart::new(bone);
        let asked = clock_now(&c.rig.app);
        assert!(c.enter(), "whole {whole}");
        c.run(800);
        assert!(c.waits(), "whole {whole}: loading");
        c.load();
        assert_eq!(c.plays(whole), Some(LIFT_OFF), "whole {whole}");
        // An arm outside the key walk starts a millisecond on (`0x826bc2`).
        assert!(
            (c.started_ms(whole) - asked).abs() <= 1,
            "whole {whole}: as of the ask"
        );
        c.run(900);
        assert!(c.waits(), "whole {whole}: short of its 2 s");
        c.run(500);
        assert!(!c.waits(), "whole {whole}: its end, not 2 s past the load");
    }
}

/// A model that never loads holds the move 3 s (`0x748070`).
#[test]
fn a_model_that_never_loads_holds_the_move_3_s() {
    for (bone, whole) in KINDS {
        let mut c = Cart::new(bone);
        assert!(c.enter(), "whole {whole}");
        c.run(2900);
        assert!(c.waits(), "whole {whole}");
        c.run(200);
        assert!(!c.waits(), "whole {whole}");
    }
}

/// A passenger's ride loop is queued as it is seated (`0x748f91`), so its exit asked behind it is
/// the one that plays, and the placing asks no loop over it.
#[test]
fn an_exit_asked_behind_the_passengers_own_ride_loop_is_the_one_that_plays() {
    for (bone, whole) in KINDS {
        let mut c = Cart::new(bone);
        c.seated();
        assert!(c.exit(), "whole {whole}");
        c.run(300);
        c.load();
        assert_eq!(c.plays(whole), Some(LAND), "whole {whole}");
        c.run(300);
        assert_eq!(c.plays(whole), Some(LAND), "whole {whole}: placed since");
        assert!(c.waits(), "whole {whole}");
        c.run(1700);
        assert!(!c.waits(), "whole {whole}");
    }
}

/// A seated passenger's ride loop plays as the loading model appears, and goes on.
#[test]
fn a_ride_loop_asked_of_a_loading_vehicle_plays_as_it_loads() {
    for (bone, whole) in KINDS {
        let mut c = Cart::new(bone);
        c.seated();
        c.run(300);
        c.load();
        c.run(2500);
        assert_eq!(c.plays(whole), Some(HOLD), "whole {whole}");
    }
}

/// A passenger gone again before the load takes nothing out of the queue: its loop plays one pass
/// and ends (`0x7577e0` returns on a loading model).
#[test]
fn a_ride_loop_left_before_the_load_plays_one_pass() {
    let mut c = Cart::new(-1);
    c.seated();
    c.leaves();
    c.run(200);
    c.load();
    assert_eq!(c.plays(true), Some(HOLD));
    c.run(1200);
    assert_eq!(c.plays(true), Some(STAND));
}

/// A mount's loading model queues as a loading vehicle does (`0x6e6f80`), one spawned only after
/// the ask too.
#[test]
fn a_loading_mount_queues_the_anim() {
    for (bone, whole) in KINDS {
        for body_built in [true, false] {
            let told = format!("whole {whole}, body built {body_built}");
            let mut c = Cart::mounted(bone, body_built);
            let mount = MountChild(c.rig.unit);
            if body_built {
                c.rig.app.world_mut().entity_mut(c.cart).insert(mount);
                assert!(c.enter(), "{told}");
            } else {
                assert!(c.enter(), "{told}");
                c.rig.app.world_mut().entity_mut(c.cart).insert(mount);
            }
            c.run(500);
            assert!(c.waits(), "{told}");
            c.load();
            assert_eq!(c.plays(whole), Some(LIFT_OFF), "{told}");
            c.run(1700);
            assert!(!c.waits(), "{told}");
        }
    }
}

/// A change of mount model while it loads ends the wait (`0x7578d0`).
#[test]
fn a_change_of_a_loading_mount_ends_the_wait() {
    for (bone, whole) in KINDS {
        let mut c = Cart::mounted(bone, true);
        let mount = MountChild(c.rig.unit);
        c.rig.app.world_mut().entity_mut(c.cart).insert(mount);
        assert!(c.enter(), "whole {whole}");
        c.run(300);
        assert!(c.waits(), "whole {whole}");
        c.rig
            .app
            .world_mut()
            .entity_mut(c.cart)
            .remove::<MountChild>();
        c.run(200);
        assert!(!c.waits(), "whole {whole}");
    }
}

/// A vehicle that goes away while loading frees its passenger.
#[test]
fn a_vehicle_gone_while_loading_frees_the_passenger() {
    for (bone, whole) in KINDS {
        let mut c = Cart::new(bone);
        assert!(c.enter(), "whole {whole}");
        c.run(300);
        assert!(c.waits(), "whole {whole}");
        let world = c.rig.app.world_mut();
        world.resource_mut::<GuidIndex>().0.remove(&CART);
        world.despawn(c.cart);
        seat_frame(world);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(200));
        seat_frame(world);
        assert!(!c.waits(), "whole {whole}");
    }
}

/// A mount spawned under a loading body takes the body's queue, rides and all.
#[test]
fn a_mount_spawned_later_takes_the_ride_loop_and_the_exit_behind_it() {
    for (bone, whole) in KINDS {
        let mut c = Cart::mounted(bone, false);
        c.seated();
        let mount = MountChild(c.rig.unit);
        c.rig.app.world_mut().entity_mut(c.cart).insert(mount);
        seat_placing(c.rig.app.world_mut());
        assert!(c.exit(), "whole {whole}");
        c.run(300);
        c.load();
        assert_eq!(c.plays(whole), Some(LAND), "whole {whole}");
    }
}
