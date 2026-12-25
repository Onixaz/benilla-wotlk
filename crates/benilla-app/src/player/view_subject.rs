//! What the camera orbits: our body, or a far-sight subject elsewhere. Far sight moves only the
//! eye, so the subject is published for the camera, not made a control branch like free-fly.
//!
//! The server's signal is `PLAYER_FARSIGHT` (player field 712) on our own object: non-zero
//! looks through that guid, zero comes home. vmangos defers the set by 400 ms
//! (`Player::ScheduleCameraUpdate`, `Player.cpp:19136`), so the subject has streamed first, and
//! sends the clear at once to every client in range (`DirectSendPublicValueUpdate`), so only our
//! [`SelfPlayer`] store is read. Mind Control sets the same field (`SpellAuras.cpp:2975`).
//! `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` ends far sight while the field still names the subject
//! ([`FarSightClear`]).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::{head_height, CameraPivot};
use crate::creature_anim::move_flags::{self, MoveFlags};
use crate::net::{Embodied, GuidIndex, ObjectStore, RemoteMotion, SelfPlayer, UnitMoveModes};
use crate::transport::TransportRider;
use crate::vehicle::{is_vehicle_transport, Passenger, Vehicle, VehicleTables, SEATED};
use benilla_protocol::EntityKind;

/// The active camera's own world position (`[cam+0x8]`) and facing (`[cam+0x11c]`), used by
/// `GetPlayerFacing` (`0x60a4ea`), the minimap layer update (`0x57c6fa`) and the minimap draw
/// (`0x581ef6`) when the camera's followed guid does not resolve to a held object.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CameraPose {
    pub(crate) position: Vec3,
    pub(crate) facing: f32,
}

/// Where the camera rig sits this frame when it is not our body; `None` is the body. It carries a
/// resolved pose because the controller, holding our own `Transform`, cannot query another's.
#[derive(Resource, Default)]
pub(crate) struct ViewSubject {
    pub(crate) remote: Option<RemoteView>,
    /// `true` when the camera's followed guid (`[cam+0x88]`/`[cam+0x8c]`) does not resolve to a
    /// held object (for instance, a far-sight target that despawned or left the stream before the
    /// clear). `GetPlayerFacing` (`0x60a4ea`) and the minimap (`0x57c6fa`, `0x581ef6`) then read
    /// the camera's own pose instead of our body.
    pub(crate) unheld_subject: bool,
    /// Last published active camera pose; `None` when no active camera exists (`0x60a494`).
    pub(crate) camera_pose: Option<CameraPose>,
}

/// A vehicle seat's camera focus (`0x759200`), which the camera orbits while no far sight does:
/// the vehicle, or our body, at the seat's camera offset. While an enter or exit motion runs
/// (`state` in `1, 2, 4, 5`), holding `ViewSubject::remote` also holds mover input, matching
/// 12340's control precondition (`0x5fa060` -> `0x74ba40`, `0x74ba50`-`0x74ba6c` rejecting
/// `state != 0 && state != 3`).
#[derive(Resource, Default)]
pub(crate) struct VehicleFocus(pub(crate) Option<RemoteView>);

/// A far-sight subject's pose, in the two forms the camera rig asks for.
#[derive(Clone, Copy)]
pub(crate) struct RemoteView {
    /// For readers of the followed unit's state: the reference's camera shake reads the followed
    /// unit (`[cam+0x88]`/`[cam+0x8c]`), never the active player.
    pub(crate) entity: Entity,
    /// The subject's feet in world space, which the rig orbits.
    pub(crate) feet: Vec3,
    /// Its framing pivot height above the feet, under the unit ceiling `0x718080` sets.
    pub(crate) pivot_height: f32,
    /// Its facing, the yaw of its rotation, which a unit builds from its wire yaw alone; what
    /// `GetPlayerFacing` (`0x60a490`) answers while the camera follows it.
    pub(crate) facing: f32,
}

/// What a unit is on, and how it moves.
type UnitCarriage = (
    Option<&'static TransportRider>,
    Option<&'static RemoteMotion>,
    Option<&'static UnitMoveModes>,
);

/// Reads what the camera asks of the unit it follows (`[cam+0x88]`): our body, or another under far
/// sight or in a vehicle.
#[derive(SystemParam)]
pub(super) struct FollowedUnit<'w, 's> {
    driven: Query<'w, 's, Entity, With<Embodied>>,
    units: Query<'w, 's, UnitCarriage>,
    me: Query<'w, 's, Entity, With<SelfPlayer>>,
    seats: Query<'w, 's, &'static Passenger>,
    vehicles: Query<'w, 's, &'static Vehicle>,
    tables: Option<Res<'w, VehicleTables>>,
    index: Option<Res<'w, GuidIndex>>,
    bodies: Query<
        'w,
        's,
        (
            &'static crate::net::NetEntity,
            Option<&'static crate::entities::CollisionHeight>,
        ),
    >,
}

impl FollowedUnit<'_, '_> {
    /// The followed unit's collision height (`[unit+0x854]`), `None` for what is no unit
    /// (`0x605f90`).
    pub(super) fn collision_height(&self, view: &ViewSubject) -> Option<f32> {
        let driven = self.driven.single().ok();
        let followed = view.remote.map(|v| v.entity).or(driven)?;
        let (net, height) = self.bodies.get(followed).ok()?;
        matches!(net.kind, EntityKind::Unit | EntityKind::Player)
            .then(|| height.copied().unwrap_or_default().0)
    }

    /// Whether the camera keeps its view when the water moves the eye: the unit may fly (`0x60760e`)
    /// or is on a transport (`[cam+0xa0]`, `0x6075d7`).
    pub(super) fn keeps_view(&self, view: &ViewSubject, player: &super::Player) -> bool {
        let driven = self.driven.single().ok();
        let followed = view.remote.map(|v| v.entity).or(driven);
        let flags = if followed == driven {
            player.move_flags
        } else {
            let unit = followed.and_then(|e| self.units.get(e).ok());
            unit.map_or(MoveFlags::empty(), |(_, remote, modes)| {
                remote.map_or(MoveFlags::empty(), |r| r.flags)
                    | modes.map_or(MoveFlags::empty(), |m| m.0)
            })
        };
        flags.intersects(move_flags::CAN_FLY)
            || followed.is_some_and(|e| self.on_transport(e, driven, player))
    }

    /// Whether the camera holds a transport for `followed` (`[cam+0xa0]`): the unit's own, a vehicle
    /// included (`0x606871`, `0x6ec78c`). For a unit in a seat, its exit's motion included, its
    /// vehicle camera answers instead, each frame (`0x600970` -> `0x7599d0`), and our own does for
    /// the vehicle we sit in (`0x604c06`).
    fn on_transport(
        &self,
        followed: Entity,
        driven: Option<Entity>,
        player: &super::Player,
    ) -> bool {
        let ours = self
            .me
            .iter()
            .next()
            .filter(|&me| self.seat_of(me).is_some_and(|(_, v)| v == followed));
        let mut unit = ours.unwrap_or(followed);
        // Vehicles nest a few deep; the bound ends a cycle the wire could describe.
        for _ in 0..8 {
            let Some((passenger, vehicle)) = self.seat_of(unit) else {
                return self.aboard(unit, driven, player);
            };
            if matches!(passenger.state, 1..=SEATED) {
                let row = self.vehicles.get(vehicle).ok().and_then(|v| {
                    let tables = self.tables.as_deref()?;
                    tables.seat(v.id, usize::from(passenger.seat))
                });
                // A control seat's camera is on the vehicle, which answers for itself.
                if row.is_some_and(|r| r.flags & 0x800 != 0) {
                    unit = vehicle;
                    continue;
                }
                // The vehicle itself is the transport (`0x75a9f1`), but under `flagsB & 0x80001`.
                if row.is_none_or(|r| r.flags_b & 0x8_0001 == 0) {
                    return true;
                }
            }
            // What the root of the vehicles is on; through an exit's motion of the one left, wherever
            // the unit goes (`0x75aa07`).
            return self.root_aboard(vehicle, driven, player);
        }
        false
    }

    /// The seat `unit` boards, holds or leaves, and its vehicle.
    fn seat_of(&self, unit: Entity) -> Option<(&Passenger, Entity)> {
        let passenger = self.seats.get(unit).ok().filter(|p| p.state != 0)?;
        Some((passenger, self.held(passenger.vehicle)?))
    }

    /// Whether the vehicle at the root of `vehicle`'s rides is on a transport (`0x74c650`).
    fn root_aboard(&self, vehicle: Entity, driven: Option<Entity>, player: &super::Player) -> bool {
        let mut root = vehicle;
        for _ in 0..8 {
            let Some(under) = self.vehicle_under(root) else {
                return self.aboard(root, driven, player);
            };
            let Some(up) = self.held(under) else {
                return false;
            };
            root = up;
        }
        false
    }

    /// Whether `unit` is on a transport of any kind. The mover keeps a deck's frame itself.
    fn aboard(&self, unit: Entity, driven: Option<Entity>, player: &super::Player) -> bool {
        if Some(unit) == driven {
            return self.vehicle_under(unit).is_some()
                || player.move_flags.intersects(move_flags::ON_TRANSPORT);
        }
        self.units
            .get(unit)
            .is_ok_and(|(rider, ..)| rider.is_some())
    }

    /// The vehicle `unit` rides.
    fn vehicle_under(&self, unit: Entity) -> Option<u64> {
        let (rider, ..) = self.units.get(unit).ok()?;
        rider
            .map(|r| r.transport_guid)
            .filter(|&g| is_vehicle_transport(g))
    }

    fn held(&self, guid: u64) -> Option<Entity> {
        self.index.as_ref()?.0.get(&guid).copied()
    }
}

/// `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` (`0x6e2b00`): far sight ends at once through the toggle's
/// release ([`crate::far_sight::release_if_engaged`]), though the field still names the subject. The field's value at
/// the clear stays ignored until the field moves, whose watcher then finds far sight already off.
/// Only handlers write it, so every reader sees it in wire order.
#[derive(Resource, Default)]
pub(crate) struct FarSightClear {
    /// The field value the clear ended, until the field moves.
    held: Option<u64>,
}

impl FarSightClear {
    /// Whether a clear has ended far sight through `field`, which the field still names.
    pub(crate) fn cuts(&self, field: u64) -> bool {
        self.held == Some(field)
    }
}

/// Registers the `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` handler and the field's watcher.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    use benilla_protocol::SessionEventKind as K;
    app.net_handler(K::ClearFarSight, on_clear_far_sight)
        .net_handler(K::ObjectValues, on_far_sight_field)
        .net_handler(K::ObjectCreate, on_far_sight_field);
}

pub(crate) fn on_clear_far_sight(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut clear: ResMut<FarSightClear>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    ui: Option<ResMut<crate::ui_script::live::UiEvents>>,
) {
    if let benilla_protocol::SessionEvent::ClearFarSight = ev {
        clear.held = self_store
            .iter()
            .next()
            .and_then(|store| store.0.player_farsight());
        // The handler's leg: our player held, the immediate clear (`0x6e38d4`-`0x6e38e3`).
        if let Some(mut ui) = ui {
            ui.world(crate::far_sight::release_if_engaged);
        }
    }
}

/// Our own create, or a values update moving our `PLAYER_FARSIGHT` off the held value, ends a
/// clear's hold.
pub(crate) fn on_far_sight_field(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut clear: ResMut<FarSightClear>,
    self_guid: Res<crate::net::SelfGuid>,
) {
    use benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    use benilla_protocol::SessionEvent;
    let moved = match &ev {
        SessionEvent::ObjectCreate { guid, .. } => self_guid.0 == Some(*guid),
        SessionEvent::ObjectValues { guid, fields } => {
            self_guid.0 == Some(*guid)
                && fields
                    .raw_fields()
                    .any(|(i, _)| (FIELD_PLAYER_FARSIGHT..=FIELD_PLAYER_FARSIGHT + 1).contains(&i))
                && fields.player_farsight() != clear.held
        }
        _ => false,
    };
    if moved {
        clear.held = None;
    }
}

/// A far-sight subject's pose, model pivot, wire kind and scale, and collision height.
type SubjectPose = (
    &'static Transform,
    Option<&'static CameraPivot>,
    Option<&'static crate::net::NetEntity>,
    Option<&'static crate::entities::CollisionHeight>,
);

/// Resolves our `PLAYER_FARSIGHT` into a pose, before the controller runs; a subject not yet
/// streamed leaves the camera on the body.
pub(super) fn publish_view_subject(
    mut subject: ResMut<ViewSubject>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    index: Res<GuidIndex>,
    // The pivot height takes the raw `OBJECT_FIELD_SCALE_X`, not the eased render scale.
    poses: Query<SubjectPose>,
    cams: Query<(&Transform, &super::camera::FlyCam)>,
    vehicle: Option<Res<VehicleFocus>>,
    clear: Res<FarSightClear>,
) {
    let field = self_store
        .iter()
        .next()
        .and_then(|store| store.0.player_farsight());
    let anchor = field.filter(|&f| !clear.cuts(f));
    let resolved_anchor = anchor
        .and_then(|guid| index.0.get(&guid).copied())
        .and_then(|entity| Some((entity, poses.get(entity).ok()?)))
        .map(|(entity, (t, pivot, net, height))| RemoteView {
            entity,
            feet: t.translation,
            // `0x604e00` caps a unit subject's pivot under `0x718080` (`0x604e85`), as any target's.
            pivot_height: if net
                .is_some_and(|n| matches!(n.kind, EntityKind::Unit | EntityKind::Player))
            {
                super::body_pose::pivot_target(pivot, net, height, false)
                    .unwrap_or_else(|| head_height(None, 1.0))
            } else {
                head_height(pivot, net.map_or(1.0, |n| n.scale))
            },
            facing: t.rotation.to_euler(EulerRot::YXZ).0,
        });
    subject.unheld_subject = anchor.is_some() && resolved_anchor.is_none();
    subject.remote = resolved_anchor.or_else(|| vehicle.as_deref().and_then(|v| v.0));
    subject.camera_pose = cams.iter().next().map(|(t, c)| CameraPose {
        position: t.translation,
        facing: c.yaw(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIP: u64 = 0x1fc0_0000_0000_0001;
    const LIFT: u64 = 0xf120_0000_0000_0002;
    const VEHICLE: u64 = 0xf150_0000_0000_0003;
    const CARRIER: u64 = 0xf150_0000_0000_0004;

    fn on(transport_guid: u64) -> TransportRider {
        TransportRider {
            transport_guid,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat: -1,
        }
    }

    fn keeps(world: &mut World, remote: Option<Entity>, flags: MoveFlags) -> bool {
        use bevy::ecs::system::RunSystemOnce;
        let player = super::super::Player {
            move_flags: flags,
            ..default()
        };
        let view = ViewSubject {
            remote: remote.map(|entity| RemoteView {
                entity,
                feet: Vec3::ZERO,
                pivot_height: 1.0,
                facing: 0.0,
            }),
            ..default()
        };
        world
            .run_system_once(move |unit: FollowedUnit| unit.keeps_view(&view, &player))
            .unwrap()
    }

    /// The camera keeps its view for a flyer and on any transport, a vehicle included, by the unit
    /// it follows (`0x606871`, `0x71b810`).
    #[test]
    fn a_followed_unit_keeps_the_view_when_it_flies_or_rides_a_transport() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.spawn((Embodied, SelfPlayer));
        let other = world.spawn_empty().id();
        let none = MoveFlags::empty();
        let aboard = move_flags::ON_TRANSPORT;
        // Our own body: on the ground, flying, and on a deck.
        assert!(!keeps(&mut world, None, none));
        assert!(keeps(&mut world, None, move_flags::CAN_FLY));
        assert!(keeps(&mut world, None, aboard));
        // Under far sight the unit looked through, not our own body.
        assert!(!keeps(&mut world, Some(other), aboard));
        for transport in [SHIP, LIFT, VEHICLE] {
            world.entity_mut(other).insert(on(transport));
            assert!(keeps(&mut world, Some(other), none), "{transport:#x}");
        }
        world.entity_mut(other).remove::<TransportRider>();
        assert!(!keeps(&mut world, Some(other), none));
        world
            .entity_mut(other)
            .insert(UnitMoveModes(move_flags::CAN_FLY));
        assert!(keeps(&mut world, Some(other), none));
    }

    /// From a seat the vehicle camera says what counts (`0x75a930`), in every state of the
    /// passenger, ours or one under far sight: with the vehicle on the ground, on a ship, in the seat of a vehicle on the ground
    /// and in that of one on a ship.
    #[test]
    fn a_seat_says_whose_transport_keeps_the_view() {
        use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
        const CONTROL: u8 = 0;
        const ROOT: [u8; 2] = [1, 2];
        const PLAIN: u8 = 3;
        let mut catalog = VehicleCatalog::default();
        for (id, flags, flags_b) in [(11, 0x800, 0), (12, 0, 0x1), (13, 0, 0x8_0000), (14, 0, 0)] {
            let seat = VehicleSeatRec {
                id,
                flags,
                flags_b,
                ..default()
            };
            catalog.seats.insert(id, seat);
        }
        let record = VehicleRec {
            seat_ids: [11, 12, 13, 14, 0, 0, 0, 0],
            ..default()
        };
        catalog.vehicles.insert(5, record);
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.insert_resource(VehicleTables::of_catalog(catalog));
        let body = world.spawn((Embodied, SelfPlayer)).id();
        let vehicle = world
            .spawn(Vehicle {
                id: 5,
                raw_facing: 0.0,
            })
            .id();
        let carrier = world
            .spawn(Vehicle {
                id: 5,
                raw_facing: 0.0,
            })
            .id();
        let other = world.spawn_empty().id();
        let mut index = world.resource_mut::<GuidIndex>();
        index.0.insert(VEHICLE, vehicle);
        index.0.insert(CARRIER, carrier);
        let none = MoveFlags::empty();
        let aboard = move_flags::ON_TRANSPORT;

        let control = [false, true, true, true];
        let root = [false, true, false, true];
        let mut cases = vec![];
        for state in 1..=SEATED {
            cases.push((state, CONTROL, control));
            cases.extend(ROOT.map(|seat| (state, seat, root)));
            cases.push((state, PLAIN, [true; 4]));
        }
        for state in [4, 5] {
            cases.extend([CONTROL, ROOT[0], ROOT[1], PLAIN].map(|seat| (state, seat, root)));
        }
        for (state, seat, want) in cases {
            for unit in [body, other] {
                let mut unit = world.entity_mut(unit);
                unit.insert(Passenger {
                    vehicle: VEHICLE,
                    seat,
                    state,
                });
                // The unit's own transport is the vehicle until the exit begins.
                if state <= SEATED {
                    unit.insert(on(VEHICLE));
                } else {
                    unit.remove::<TransportRider>();
                }
            }
            let places = [
                (None, None),
                (Some(SHIP), None),
                (Some(CARRIER), None),
                (Some(CARRIER), Some(SHIP)),
            ];
            for ((under, carrier_under), want) in places.into_iter().zip(want) {
                for (unit, transport) in [(vehicle, under), (carrier, carrier_under)] {
                    let mut unit = world.entity_mut(unit);
                    match transport {
                        Some(guid) => unit.insert(on(guid)),
                        None => unit.remove::<TransportRider>(),
                    };
                }
                // Whichever of them the camera follows, and wherever the exit leads.
                for followed in [None, Some(body), Some(vehicle), Some(other)] {
                    for flags in [none, aboard] {
                        assert_eq!(
                            keeps(&mut world, followed, flags),
                            want,
                            "state {state}, seat {seat}, on {under:x?} {carrier_under:x?}, \
                             {followed:?}, {flags:?}"
                        );
                    }
                }
            }
        }
        // From a control seat, the vehicle's own seat says it in turn (`0x759a0a`).
        world.entity_mut(body).insert(Passenger {
            vehicle: VEHICLE,
            seat: CONTROL,
            state: SEATED,
        });
        world.entity_mut(vehicle).insert(on(CARRIER));
        for (seat, on_ship, want) in [
            (ROOT[0], false, false),
            (ROOT[0], true, true),
            (PLAIN, false, true),
        ] {
            world.entity_mut(vehicle).insert(Passenger {
                vehicle: CARRIER,
                seat,
                state: SEATED,
            });
            let mut under = world.entity_mut(carrier);
            if on_ship {
                under.insert(on(SHIP));
            } else {
                under.remove::<TransportRider>();
            }
            assert_eq!(keeps(&mut world, None, none), want, "{seat}, {on_ship}");
        }
        // Once the exit is over, our own transport.
        world.entity_mut(body).remove::<Passenger>();
        assert!(!keeps(&mut world, None, none));
        assert!(keeps(&mut world, None, aboard));
    }

    /// The vehicle we drive from its control seat is the mover, whose deck is the mover's own.
    #[test]
    fn a_driven_vehicle_keeps_the_view_on_a_deck() {
        use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
        let mut catalog = VehicleCatalog::default();
        let seat = VehicleSeatRec {
            id: 11,
            flags: 0x800,
            ..default()
        };
        catalog.seats.insert(11, seat);
        let record = VehicleRec {
            seat_ids: [11, 0, 0, 0, 0, 0, 0, 0],
            ..default()
        };
        catalog.vehicles.insert(5, record);
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.insert_resource(VehicleTables::of_catalog(catalog));
        let vehicle = world
            .spawn((
                Embodied,
                Vehicle {
                    id: 5,
                    raw_facing: 0.0,
                },
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(VEHICLE, vehicle);
        world.spawn((
            SelfPlayer,
            on(VEHICLE),
            Passenger {
                vehicle: VEHICLE,
                seat: 0,
                state: SEATED,
            },
        ));
        assert!(!keeps(&mut world, None, MoveFlags::empty()));
        assert!(keeps(&mut world, None, move_flags::ON_TRANSPORT));
    }

    #[test]
    fn an_unset_or_unstreamed_far_sight_both_resolve_to_the_body() {
        let mut app = App::new();
        const ME: u64 = 0x7;
        app.init_resource::<ViewSubject>()
            .init_resource::<FarSightClear>()
            .init_resource::<GuidIndex>()
            .insert_resource(crate::net::SelfGuid(Some(ME)))
            .add_systems(Update, publish_view_subject);
        register(&mut app);
        // A subject standing 100 yards away, at scale 1.
        let subject = app
            .world_mut()
            .spawn((
                Transform::from_xyz(100.0, 0.0, 0.0),
                CameraPivot {
                    height_local: 2.0,
                    swim_drop_local: 0.0,
                },
            ))
            .id();

        // No far sight: the body.
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                Transform::default(),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[])),
            ))
            .id();
        app.update();
        assert!(
            app.world().resource::<ViewSubject>().remote.is_none(),
            "no far sight set → the camera stays on the body"
        );

        // Far sight set, the object not streamed: still the body, not the origin. The store takes
        // the field as the values handler merges it, and the update reaches the field's watcher.
        const FARSIGHT: u16 = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
        let set = |app: &mut App, lo: u32| {
            let fields =
                benilla_protocol::ObjectFields::from_pairs(&[(FARSIGHT, lo), (FARSIGHT + 1, 0)]);
            *app.world_mut().get_mut::<ObjectStore>(me).unwrap() = ObjectStore(fields.clone());
            crate::net::handlers::dispatch(
                app.world_mut(),
                vec![benilla_protocol::SessionEvent::ObjectValues { guid: ME, fields }],
            );
        };
        set(&mut app, 0x1234);
        app.update();
        assert!(
            app.world().resource::<ViewSubject>().remote.is_none(),
            "far sight naming an unstreamed object → the body, never the world origin"
        );

        // Streamed: the subject's feet and its pivot's height, from which the arm sweeps.
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(0x1234, subject);
        app.update();
        let remote = app
            .world()
            .resource::<ViewSubject>()
            .remote
            .expect("a streamed far-sight object resolves");
        assert_eq!(remote.feet, Vec3::new(100.0, 0.0, 0.0));
        assert_eq!(remote.pivot_height, 2.0);

        // Cleared to zero: home.
        set(&mut app, 0);
        app.update();
        assert!(
            app.world().resource::<ViewSubject>().remote.is_none(),
            "a zeroed field comes home"
        );

        // `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` while the field still names the subject: home at once,
        // and the stale field stays ignored until it moves.
        set(&mut app, 0x1234);
        app.update();
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![benilla_protocol::SessionEvent::ClearFarSight],
        );
        app.update();
        assert!(app.world().resource::<ViewSubject>().remote.is_none());
        app.update();
        assert!(app.world().resource::<ViewSubject>().remote.is_none());
        set(&mut app, 0x1234);
        app.update();
        assert!(
            app.world().resource::<ViewSubject>().remote.is_none(),
            "a resend of the held value keeps the clear"
        );
        set(&mut app, 0);
        app.update();
        set(&mut app, 0x1234);
        app.update();
        assert!(
            app.world().resource::<ViewSubject>().remote.is_some(),
            "a fresh set looks again"
        );
    }

    #[test]
    fn a_far_sight_unit_frames_under_the_unit_ceiling_and_an_effect_does_not() {
        let mut app = App::new();
        const ME: u64 = 0x7;
        app.init_resource::<ViewSubject>()
            .init_resource::<FarSightClear>()
            .init_resource::<GuidIndex>()
            .insert_resource(crate::net::SelfGuid(Some(ME)))
            .add_systems(Update, publish_view_subject);
        register(&mut app);
        let tall = CameraPivot {
            height_local: 12.86,
            swim_drop_local: 0.0,
        };
        let net = |kind| crate::net::NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        // A vehicle whose model has no neck attachment, so its pivot is its whole box.
        let vehicle = app
            .world_mut()
            .spawn((Transform::default(), tall, net(EntityKind::Unit)))
            .id();
        let effect = app
            .world_mut()
            .spawn((Transform::default(), tall, net(EntityKind::DynamicObject)))
            .id();
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                Transform::default(),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[])),
            ))
            .id();
        let look_at = |app: &mut App, guid: u32, entity: Entity| {
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(u64::from(guid), entity);
            const FARSIGHT: u16 = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
            let fields =
                benilla_protocol::ObjectFields::from_pairs(&[(FARSIGHT, guid), (FARSIGHT + 1, 0)]);
            *app.world_mut().get_mut::<ObjectStore>(me).unwrap() = ObjectStore(fields.clone());
            crate::net::handlers::dispatch(
                app.world_mut(),
                vec![benilla_protocol::SessionEvent::ObjectValues { guid: ME, fields }],
            );
            app.update();
            app.world()
                .resource::<ViewSubject>()
                .remote
                .unwrap()
                .pivot_height
        };
        let unit_cap = crate::player::camera::pivot_ceiling(None, false);
        assert_eq!(
            look_at(&mut app, 0x10, vehicle),
            unit_cap,
            "a unit is capped at the default collision height less 1/6 yd, as `0x718080` sets"
        );
        assert!(
            look_at(&mut app, 0x20, effect) > 12.0,
            "a dynamic object takes no unit ceiling (`0x604e85` tests the unit bit)"
        );
    }
}
