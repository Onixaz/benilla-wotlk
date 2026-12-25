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
use crate::vehicle::{is_vehicle_transport, Passenger};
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

impl RemoteView {
    /// The camera-collision boom's origin: the subject's framing pivot, standing in for the capsule
    /// top our own body uses. Rooted at our body, the boom would sweep across the world to it.
    pub(crate) fn sweep_origin(&self) -> Vec3 {
        self.feet + Vec3::Y * self.pivot_height
    }
}

/// What a unit is on, and how it moves.
type UnitCarriage = (
    Option<&'static TransportRider>,
    Option<&'static Passenger>,
    Option<&'static RemoteMotion>,
    Option<&'static UnitMoveModes>,
);

/// Reads what the camera asks of the unit it follows (`[cam+0x88]`): our body, or another under far
/// sight or in a vehicle.
#[derive(SystemParam)]
pub(super) struct FollowedUnit<'w, 's> {
    driven: Query<'w, 's, Entity, With<Embodied>>,
    units: Query<'w, 's, UnitCarriage>,
    index: Option<Res<'w, GuidIndex>>,
}

impl FollowedUnit<'_, '_> {
    /// Whether the camera keeps its view when the water moves the eye: the unit may fly (`0x60760e`)
    /// or is on a transport (`[cam+0xa0]`, `0x6075d7`).
    pub(super) fn keeps_view(&self, view: &ViewSubject, player: &super::Player) -> bool {
        let driven = self.driven.single().ok();
        let followed = view.remote.map(|v| v.entity).or(driven);
        let flags = if followed == driven {
            player.move_flags
        } else {
            let unit = followed.and_then(|e| self.units.get(e).ok());
            unit.map_or(MoveFlags::empty(), |(_, _, remote, modes)| {
                remote.map_or(MoveFlags::empty(), |r| r.flags)
                    | modes.map_or(MoveFlags::empty(), |m| m.0)
            })
        };
        flags.intersects(move_flags::CAN_FLY)
            || followed.is_some_and(|e| self.on_transport(e, driven, player))
    }

    /// Whether `unit`, or the vehicle at the root of its seats, is on a ship, a lift or the like: a
    /// vehicle is none (`0x71c4d0`, `0x7599d0`). A vehicle not streamed has no transport.
    fn on_transport(
        &self,
        mut unit: Entity,
        driven: Option<Entity>,
        player: &super::Player,
    ) -> bool {
        // Vehicles nest a few deep; the bound ends a cycle the wire could describe.
        for _ in 0..8 {
            let Ok((rider, passenger, ..)) = self.units.get(unit) else {
                return false;
            };
            let deck = rider.map(|r| r.transport_guid);
            let vehicle = passenger
                .map(|p| p.vehicle)
                .or(deck.filter(|&g| is_vehicle_transport(g)));
            let Some(vehicle) = vehicle else {
                return if Some(unit) == driven {
                    player.seat.is_none() && player.move_flags.intersects(move_flags::ON_TRANSPORT)
                } else {
                    deck.is_some()
                };
            };
            let Some(&up) = self.index.as_ref().and_then(|i| i.0.get(&vehicle)) else {
                return false;
            };
            unit = up;
        }
        false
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

    /// The camera keeps its view for a flyer and on a ship or a lift, by the unit it follows, and a
    /// vehicle counts for what it stands on (`0x7599d0`).
    #[test]
    fn a_followed_unit_keeps_the_view_when_it_flies_or_rides_a_transport() {
        use bevy::ecs::system::RunSystemOnce;
        const SHIP: u64 = 0x1fc0_0000_0000_0001;
        const LIFT: u64 = 0xf120_0000_0000_0002;
        const VEHICLE: u64 = 0xf150_0000_0000_0003;
        let on = |transport_guid| TransportRider {
            transport_guid,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat: -1,
        };
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        let body = world.spawn(Embodied).id();
        let vehicle = world.spawn_empty().id();
        let other = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(VEHICLE, vehicle);
        let keeps = |world: &mut World, remote: Option<Entity>, flags: MoveFlags, seated: bool| {
            let seat = seated.then_some(super::super::SeatHold {
                pose: benilla_protocol::messages::TransportPose {
                    guid: VEHICLE,
                    pos: benilla_protocol::wire::Vector3d {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    orientation: 0.0,
                    seat: 0,
                },
                yaw: 0.0,
                fixed: false,
            });
            let player = super::super::Player {
                move_flags: flags,
                seat,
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
        };
        let none = MoveFlags::empty();
        let aboard = move_flags::ON_TRANSPORT;
        // Our own body: on the ground, flying, and on a deck.
        assert!(!keeps(&mut world, None, none, false));
        assert!(keeps(&mut world, None, move_flags::CAN_FLY, false));
        assert!(keeps(&mut world, None, aboard, false));
        // In a seat its vehicle decides, whichever of the two the camera follows.
        world.entity_mut(body).insert(Passenger {
            vehicle: VEHICLE,
            seat: 0,
            state: 3,
        });
        for followed in [None, Some(body), Some(vehicle)] {
            assert!(!keeps(&mut world, followed, aboard, true), "{followed:?}");
            world.entity_mut(vehicle).insert(on(SHIP));
            assert!(keeps(&mut world, followed, aboard, true), "{followed:?}");
            world.entity_mut(vehicle).remove::<TransportRider>();
        }
        // Under far sight the unit looked through, not our own body.
        assert!(!keeps(&mut world, Some(other), aboard, false));
        world.entity_mut(other).insert(on(LIFT));
        assert!(keeps(&mut world, Some(other), none, false));
        world.entity_mut(other).insert(on(VEHICLE));
        assert!(!keeps(&mut world, Some(other), none, false));
        world
            .entity_mut(other)
            .insert(UnitMoveModes(move_flags::CAN_FLY));
        assert!(keeps(&mut world, Some(other), none, false));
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

        // Streamed: the subject's feet, and its pivot as the sweep origin's height.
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
        assert_eq!(
            remote.sweep_origin(),
            Vec3::new(100.0, 2.0, 0.0),
            "the boom sweeps from the SUBJECT's head, not ours — otherwise it is cast across the \
             world and stops at the first wall in between"
        );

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
