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

use super::camera::{clamp_pivot, pivot_ceiling, CAM_PIVOT_CEIL};
use super::{head_height, CameraPivot};
use crate::creature_anim::move_flags::{self, MoveFlags};
use crate::creature_anim::MovementState;
use crate::entities::dest_fx::AreaModel;
use crate::entities::mount::MountChild;
use crate::net::{
    CreatureSwimming, Embodied, GuidIndex, NetEntity, ObjectStore, RemoteMotion, SelfPlayer,
    UnitMoveModes,
};
use crate::transport::TransportRider;
use crate::vehicle::{is_vehicle_transport, Passenger, Vehicle, VehicleTables, SEATED};
use benilla_protocol::EntityKind;
use benilla_world::scene_list::SceneBounds;
use benilla_world::world_point::{Subject, WorldPoint};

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
    /// Its facing, the yaw of its rotation, which a unit builds from its wire yaw alone; what
    /// `GetPlayerFacing` (`0x60a490`) answers while the camera follows it.
    pub(crate) facing: f32,
}

/// What the camera follows, as far as 12340 sets its target anew (`0x6066e0`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Target {
    /// The unit, our own body included.
    pub(super) unit: Option<Entity>,
    /// Our vehicle, seat and passenger state, while the camera is on us or on that vehicle: each
    /// step into a seat and out of it sets the target anew (`0x748eb6`-`0x748f2e`).
    pub(super) seat: Option<(u64, u8, u8)>,
    /// The unit is the one we drive, and was put somewhere else (`0x741625`), or a cinematic plays,
    /// whose end has the bits made anew (`0x5fe36c`).
    pub(super) moved: bool,
}

/// What a unit is on, and how it moves.
type UnitCarriage = (
    Option<&'static TransportRider>,
    Option<&'static RemoteMotion>,
    Option<&'static UnitMoveModes>,
    Has<CreatureSwimming>,
);

/// What sets a followed unit's heights: its scale, collision height and model, how it stands, and its
/// mount.
type UnitBody = (
    &'static NetEntity,
    Option<&'static crate::entities::CollisionHeight>,
    Option<&'static CameraPivot>,
    Option<&'static MovementState>,
    Option<&'static ObjectStore>,
    Option<&'static MountChild>,
);

/// A spell effect's own model: its sphere, once it is there, and its scale.
type AreaBody = (Option<&'static SceneBounds>, &'static Transform);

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
    bodies: Query<'w, 's, UnitBody>,
    pivots: Query<'w, 's, &'static CameraPivot>,
    children: Query<'w, 's, &'static Children>,
    areas: Query<'w, 's, AreaBody, (With<AreaModel>, Without<Camera>)>,
    places: Query<'w, 's, &'static Transform, Without<Camera>>,
    /// Absent before a world streams, which reads as dry.
    world: Option<WorldPoint<'w, 's>>,
    cinematic: Option<Res<'w, crate::cinematic::Cinematic>>,
}

impl FollowedUnit<'_, '_> {
    /// What the camera follows. `moved` says that the driven body was put somewhere else, which sets
    /// the target anew only while it is the driven body (`0x741567`-`0x741619`).
    pub(super) fn target(&self, view: &ViewSubject, moved: bool) -> Target {
        let driven = self.driven.single().ok();
        let unit = view.remote.map(|v| v.entity).or(driven);
        let ours = self.me.iter().next().and_then(|me| {
            let passenger = self.seats.get(me).ok().filter(|p| p.state != 0)?;
            (unit == Some(me) || unit == self.held(passenger.vehicle)).then_some(passenger)
        });
        let shot = self.cinematic.as_ref().is_some_and(|c| c.is_playing());
        Target {
            unit,
            seat: ours.map(|p| (p.vehicle, p.seat, p.state)),
            moved: (moved && unit == driven) || shot,
        }
    }

    /// The followed unit's collision height (`[unit+0x854]`), `None` for what is no unit
    /// (`0x605f90`).
    pub(super) fn collision_height(&self, view: &ViewSubject) -> Option<f32> {
        let driven = self.driven.single().ok();
        let followed = view.remote.map(|v| v.entity).or(driven)?;
        let (net, height, ..) = self.bodies.get(followed).ok()?;
        matches!(net.kind, EntityKind::Unit | EntityKind::Player)
            .then(|| height.copied().unwrap_or_default().0)
    }

    /// The height over the feet of the point the camera turns around (`0x604e00`), `None` until the
    /// unit's model is there, and its mount's (`0x6e6f80`). `swimming` is the driven body's own bit;
    /// `stoops` says a sitting, lying or kneeling unit lowers it, which it does in first person.
    pub(super) fn pivot_height(
        &self,
        view: &ViewSubject,
        swimming: bool,
        stoops: bool,
    ) -> Option<f32> {
        let driven = self.driven.single().ok();
        let followed = view.remote.map(|v| v.entity).or(driven)?;
        let Ok((net, height, pivot, movement, store, mount)) = self.bodies.get(followed) else {
            return Some(head_height(self.pivots.get(followed).ok(), 1.0));
        };
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            return self.object_pivot(followed, net.scale);
        }
        let pivot = pivot?;
        let swimming = if Some(followed) == driven {
            swimming
        } else {
            self.units
                .get(followed)
                .is_ok_and(|(_, remote, modes, swims)| {
                    swims
                        || remote.is_some_and(|r| r.flags.intersects(move_flags::SWIMMING))
                        || modes.is_some_and(|m| m.0.intersects(move_flags::SWIMMING))
                })
        };
        // The raw `OBJECT_FIELD_SCALE_X`, not the eased render scale.
        let mut lowered = pivot.height_local
            - if swimming {
                pivot.swim_drop_local
            } else if mount.is_some() {
                // Under every zoom, and whatever the stand state (`0x604f2b`, `0x605177`).
                pivot.mount_drop_local
            } else if stoops {
                // Our own state is the one last asked for (`0x6d64fa`).
                let state = movement.map_or_else(
                    || store.map_or(0, |s| s.0.unit_stand_state()),
                    |m| m.stand_state,
                );
                let drops = pivot.stand_state_drops_local;
                drops.get(usize::from(state)).copied().unwrap_or(0.0)
            } else {
                0.0
            };
        if let Some(&MountChild(child)) = mount {
            // The rider sits at the mount's seat, by the mount's own scale (`0x6051b5`).
            // A flyer's `$CFM` height is left out: 12340 zeroes it on every update but the one that
            // reads it (`0x600a29`, `0x600b50`), so it raises the camera 0.01 yd for two frames.
            let (mount_net, _, mount_pivot, ..) = self.bodies.get(child).ok()?;
            let mount_pivot = mount_pivot?;
            if let Some(seat) = mount_pivot.seat_local {
                let taxi =
                    store.is_some_and(|s| s.0.unit_flags() & super::UNIT_FLAG_TAXI_FLIGHT != 0);
                let fly_drop = if taxi {
                    mount_pivot.fly_seat_drop_local
                } else {
                    0.0
                };
                lowered += (seat - fly_drop) * mount_net.scale;
            }
        }
        // A morphed player keeps its own body's ceiling (`0x605287`); a rider's rides the mount.
        let ceiling = pivot_ceiling(height.map(|h| h.0), net.kind == EntityKind::Player);
        Some(clamp_pivot(lowered * net.scale, ceiling))
    }

    /// The height for what is no unit (`0x6052b0`): 0.99 of its model's sphere's radius for a spell
    /// effect with a model, `None` until that is there, else 2 yd. The effect's scale counts twice,
    /// as the object's own has it in too (`0x704eb3`).
    fn object_pivot(&self, object: Entity, scale: f32) -> Option<f32> {
        let (radius, scale) = match self.area_model(object) {
            Some((bounds, at)) => (bounds?.radius, scale * at.scale.x * at.scale.x),
            None => (0.0, scale),
        };
        let height = if radius > 0.01 { 0.99 * radius } else { 2.0 };
        Some(clamp_pivot(height * scale, CAM_PIVOT_CEIL))
    }

    /// A spell effect's own model, if it has one.
    fn area_model(&self, object: Entity) -> Option<(Option<&SceneBounds>, &Transform)> {
        self.areas.iter_many(self.children.get(object).ok()?).next()
    }

    /// How high what is no unit is, for the water alone: its model's box, 1 yd without one
    /// (`0x744230`, `0x745f10`).
    fn object_height(&self, object: Entity) -> Option<f32> {
        let (net, ..) = self.bodies.get(object).ok()?;
        let size = self
            .area_model(object)
            .and_then(|(bounds, _)| bounds)
            .map(|b| b.bbox[1] - b.bbox[0]);
        let height = match size {
            Some(size) if size.min_element() > 0.0 => size.y,
            Some(_) => 0.0,
            None => 1.0,
        };
        Some(height * net.scale)
    }

    /// The liquid the camera goes by: its surface (Bevy Y), and the height its depth is held against,
    /// a unit's collision height or an object's own (`0x604a24`-`0x604a38`). It is the liquid the
    /// followed unit is in, `feet` being the driven body's, wherever a seat's camera point is: every
    /// object in the world keeps its own in 12340 (`0x77f1e0`), renewed as it moves (`0x7a1bc0`).
    pub(super) fn water(&self, view: &ViewSubject, feet: Vec3) -> Option<(f32, f32)> {
        let other = view
            .remote
            .map(|v| v.entity)
            .filter(|&e| self.driven.single().ok() != Some(e));
        let (who, at) = match other {
            Some(e) => (Subject::Unit(e), self.places.get(e).ok()?.translation),
            None => (Subject::Player, feet),
        };
        let height = self
            .collision_height(view)
            .or_else(|| self.object_height(other?))?;
        let [x, y, z] = benilla_assets::coords::bevy_to_wow(at);
        let hit = self.world.as_ref()?.liquid_at(who, [x, y, z])?;
        Some((at.y + (hit.surface_z - z), height))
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
            unit.map_or(MoveFlags::empty(), |(_, remote, modes, _)| {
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

/// Resolves our `PLAYER_FARSIGHT` into a pose, before the controller runs; a subject not yet
/// streamed leaves the camera on the body.
pub(super) fn publish_view_subject(
    mut subject: ResMut<ViewSubject>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    index: Res<GuidIndex>,
    poses: Query<&Transform>,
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
        .map(|(entity, t)| RemoteView {
            entity,
            feet: t.translation,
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

    /// The camera's target is set anew for another unit, for our own steps in a seat while it is on us
    /// or our vehicle, and for a teleport of the unit we drive alone.
    #[test]
    fn a_target_is_set_anew_by_what_sets_12340_s() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        let me = world.spawn((Embodied, SelfPlayer)).id();
        let vehicle = world.spawn_empty().id();
        let other = world.spawn_empty().id();
        let mut index = world.resource_mut::<GuidIndex>();
        index.0.insert(VEHICLE, vehicle);
        let ask = |world: &mut World, remote: Option<Entity>, moved: bool| {
            let view = ViewSubject {
                remote: remote.map(|entity| RemoteView {
                    entity,
                    feet: Vec3::ZERO,
                    facing: 0.0,
                }),
                ..default()
            };
            world
                .run_system_once(move |unit: FollowedUnit| unit.target(&view, moved))
                .unwrap()
        };
        let on = |unit, seat, moved| Target {
            unit: Some(unit),
            seat,
            moved,
        };
        for moved in [false, true] {
            assert_eq!(ask(&mut world, None, moved), on(me, None, moved));
            assert_eq!(ask(&mut world, Some(me), moved), on(me, None, moved));
            // Our own body's teleport is not the watched unit's.
            assert_eq!(ask(&mut world, Some(other), moved), on(other, None, false));
        }
        for state in 1..=5 {
            world.entity_mut(me).insert(Passenger {
                vehicle: VEHICLE,
                seat: 2,
                state,
            });
            let seat = Some((VEHICLE, 2, state));
            assert_eq!(ask(&mut world, Some(me), false), on(me, seat, false));
            assert_eq!(
                ask(&mut world, Some(vehicle), false),
                on(vehicle, seat, false)
            );
            assert_eq!(ask(&mut world, Some(other), false), on(other, None, false));
        }
        // Out of the seat, and driving another unit without far sight.
        world.entity_mut(me).remove::<(Passenger, Embodied)>();
        world.entity_mut(other).insert(Embodied);
        assert_eq!(ask(&mut world, Some(me), true), on(me, None, false));
        assert_eq!(ask(&mut world, None, true), on(other, None, true));
        // A cinematic, whoever is followed.
        world.insert_resource(crate::cinematic::Cinematic::playing_for_test());
        for remote in [None, Some(me)] {
            assert!(ask(&mut world, remote, false).moved);
        }
    }

    /// The height and the water over it are the followed unit's own, ours and one looked through
    /// alike, and not those of a seat's camera point. An object that is no unit has its model's height
    /// at its scale (`0x604a2c`), and no collision height.
    #[test]
    fn a_followed_unit_brings_its_own_height_and_water() {
        use crate::entities::CollisionHeight;
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        // The lake reaches 10 yd round the origin.
        const DRY: f32 = 20.0;
        let mut body = |kind, scale, height, x| {
            let net = NetEntity {
                kind,
                display_id: Some(1),
                scale,
            };
            let at = Transform::from_xyz(x, 2.0, 0.0);
            world.spawn((net, CollisionHeight(height), at)).id()
        };
        let me = body(EntityKind::Player, 1.0, 1.2144, 0.0);
        let other = body(EntityKind::Unit, 1.0, 4.0, 0.0);
        let ashore = body(EntityKind::Unit, 1.0, 4.0, DRY);
        let effect = body(EntityKind::DynamicObject, 1.5, 9.0, 0.0);
        world.entity_mut(me).insert((Embodied, SelfPlayer));
        // `x` is where our own body is, `point` the camera point of a seat.
        let ask = |world: &mut World, entity: Option<Entity>, x: f32, point: f32| {
            let remote = entity.map(|entity| RemoteView {
                entity,
                feet: Vec3::new(point, 3.0, 0.0),
                facing: 0.0,
            });
            let view = ViewSubject {
                remote,
                ..default()
            };
            world
                .run_system_once(move |unit: FollowedUnit| {
                    unit.water(&view, Vec3::new(x, 2.0, 0.0))
                })
                .unwrap()
        };
        assert_eq!(ask(&mut world, None, 0.0, 0.0), None, "no lake");
        assert_eq!(ask(&mut world, Some(other), 0.0, 0.0), None, "no lake");
        let still = benilla_formats::LiquidKind::Still;
        benilla_world::world_point::lay_liquid_for_tests(&mut world, still, 5.0);
        let near = |got: Option<(f32, f32)>, height: f32| {
            let (surface, h) = got.expect("in the lake");
            assert!(
                (surface - 5.0).abs() < 1e-4 && (h - height).abs() < 1e-4,
                "{got:?}"
            );
        };
        for point in [0.0, DRY] {
            near(ask(&mut world, Some(other), DRY, point), 4.0);
            assert_eq!(ask(&mut world, Some(ashore), 0.0, point), None);
            // Our own body, at its feet whether a seat's camera point is looked at or not.
            for followed in [None, Some(me)] {
                near(ask(&mut world, followed, 0.0, point), 1.2144);
                assert_eq!(ask(&mut world, followed, DRY, point), None);
            }
        }
        // An effect without a model, before its model is there, with one, and with one of no width.
        near(ask(&mut world, Some(effect), DRY, 0.0), 1.5);
        let area = (AreaModel, Transform::default(), ChildOf(effect));
        let model = world.spawn(area).id();
        near(ask(&mut world, Some(effect), DRY, 0.0), 1.5);
        for (max, height) in [(Vec3::new(1.0, 3.0, 1.0), 6.0), (Vec3::Y * 3.0, 0.0)] {
            world.entity_mut(model).insert(SceneBounds {
                bbox: [Vec3::new(0.0, -1.0, 0.0), max],
                radius: 1.0,
            });
            near(ask(&mut world, Some(effect), DRY, 0.0), height);
        }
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
            .spawn(Transform::from_xyz(100.0, 0.0, 0.0))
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

        // Streamed: the subject's feet.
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

    const HUMAN: CameraPivot = CameraPivot {
        height_local: 1.900_27,
        swim_drop_local: 0.4449,
        stand_state_drops_local: [
            0.0, 1.0369, 0.0, 1.6908, 0.6348, 0.5359, 0.3053, 0.1407, 0.7455,
        ],
        mount_drop_local: 0.9798,
        seat_local: None,
        fly_seat_drop_local: 0.0,
    };
    const GNOME: CameraPivot = CameraPivot {
        height_local: 0.876_87,
        swim_drop_local: 0.136,
        stand_state_drops_local: [
            0.0, 0.2729, 0.0, 0.9828, -0.0719, -0.1652, -0.3553, 0.9743, 0.2434,
        ],
        mount_drop_local: 0.2186,
        seat_local: None,
        fly_seat_drop_local: 0.0,
    };

    fn net(kind: EntityKind, scale: f32) -> NetEntity {
        NetEntity {
            kind,
            display_id: None,
            scale,
        }
    }

    fn mount(seat_local: Option<f32>, fly_seat_drop_local: f32) -> CameraPivot {
        CameraPivot {
            seat_local,
            fly_seat_drop_local,
            ..default()
        }
    }

    /// The pivot height of `remote`, or of the driven body.
    fn pivot(
        world: &mut World,
        remote: Option<Entity>,
        swimming: bool,
        stoops: bool,
    ) -> Option<f32> {
        use bevy::ecs::system::RunSystemOnce;
        let view = ViewSubject {
            remote: remote.map(|entity| RemoteView {
                entity,
                feet: Vec3::ZERO,
                facing: 0.0,
            }),
            ..default()
        };
        world
            .run_system_once(move |unit: FollowedUnit| unit.pivot_height(&view, swimming, stoops))
            .unwrap()
    }

    #[track_caller]
    fn near(got: Option<f32>, want: f32) {
        assert!(
            got.is_some_and(|g| (g - want).abs() < 2e-3),
            "{got:?} is not {want}"
        );
    }

    /// A rider's pivot is over the mount's seat (`0x605193`-`0x60527f`), ours or another player's.
    #[test]
    fn a_rider_s_pivot_is_over_the_seat_of_its_mount() {
        let mut world = World::new();
        let store = |flags| {
            let field = benilla_protocol::field::FIELD_UNIT_FLAGS;
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                field, flags,
            )]))
        };
        let child = world.spawn(net(EntityKind::Unit, 1.0)).id();
        for (own, stood, horse, low) in [
            (GNOME, 0.876_87, 2.524, 1.9124),
            (HUMAN, 1.864, 2.786, 2.1745),
        ] {
            // On foot, under the body's own ceiling.
            let height = crate::entities::CollisionHeight(if stood < 1.0 { 1.2144 } else { 2.031 });
            let rider = (net(EntityKind::Player, 1.0), own, height, store(0));
            let me = world.spawn((rider, Embodied)).id();
            near(pivot(&mut world, None, false, false), stood);

            // Mounted, but not until the mount's model is there; the ceiling rides the mount.
            world.entity_mut(child).remove::<CameraPivot>();
            let tall = crate::entities::CollisionHeight(4.0);
            world.entity_mut(me).insert((MountChild(child), tall));
            assert_eq!(pivot(&mut world, None, false, false), None);
            world.entity_mut(child).insert(mount(Some(1.8657), 2.0));
            near(pivot(&mut world, None, false, false), horse);
            // The same in first person, sitting or not, and for another player's rider.
            near(pivot(&mut world, None, false, true), horse);
            world.entity_mut(me).remove::<Embodied>();
            near(pivot(&mut world, Some(me), false, false), horse);
            // A swimmer loses its own swim drop in the place of the rider's.
            world
                .entity_mut(me)
                .insert(UnitMoveModes(move_flags::SWIMMING));
            let swum = own.height_local - own.swim_drop_local + 1.8657;
            near(pivot(&mut world, Some(me), false, false), swum);
            world.entity_mut(me).remove::<UnitMoveModes>();

            // A gryphon's own scale of 0.8, and its body lowered in a taxi flight.
            world
                .entity_mut(child)
                .insert((mount(Some(1.5676), 0.5), net(EntityKind::Unit, 0.8)));
            near(pivot(&mut world, Some(me), false, false), low);
            world
                .entity_mut(me)
                .insert(store(super::super::UNIT_FLAG_TAXI_FLIGHT));
            let flown = low - 0.5 * 0.8;
            near(pivot(&mut world, Some(me), false, false), flown);

            // The unit's scale is over both; a mount without a seat adds nothing.
            world
                .entity_mut(me)
                .insert((store(0), net(EntityKind::Player, 1.2)));
            near(pivot(&mut world, Some(me), false, false), low * 1.2);
            world.entity_mut(child).insert(mount(None, 2.0));
            let bare = (own.height_local - own.mount_drop_local) * 1.2;
            near(
                pivot(&mut world, Some(me), false, false),
                bare.max(5.0 / 6.0),
            );
            world.despawn(me);
            world.entity_mut(child).insert(net(EntityKind::Unit, 1.0));
        }
    }

    /// Sitting, lying, kneeling and dead lower a first-person pivot, by our own state and by
    /// another unit's field.
    #[test]
    fn a_stand_state_lowers_the_pivot_in_first_person() {
        let mut world = World::new();
        let body = (
            net(EntityKind::Player, 1.0),
            crate::entities::CollisionHeight(2.031),
        );
        let me = world
            .spawn((body, HUMAN, Embodied, MovementState::default()))
            .id();
        let field = benilla_protocol::field::FIELD_UNIT_BYTES_1;
        for (state, want) in [
            (0, 1.864),
            (1, 0.8634),
            (3, 0.8333),
            (4, 1.2655),
            (7, 1.7596),
            (8, 1.1548),
        ] {
            world.get_mut::<MovementState>(me).unwrap().stand_state = state;
            near(pivot(&mut world, None, false, true), want);
            near(pivot(&mut world, None, false, false), 1.864);
            // A swimmer's height knows no stand state.
            near(pivot(&mut world, None, true, true), 1.4554);
            let fields = benilla_protocol::ObjectFields::from_pairs(&[(field, u32::from(state))]);
            let other = world.spawn((body, HUMAN, ObjectStore(fields))).id();
            near(pivot(&mut world, Some(other), false, true), want);
        }
        // A chair raises a gnome.
        let small = crate::entities::CollisionHeight(1.2144);
        world.entity_mut(me).insert((GNOME, small));
        world.get_mut::<MovementState>(me).unwrap().stand_state = 4;
        near(pivot(&mut world, None, false, true), 0.9489);
    }

    /// A followed creature that swims takes its swim height, whichever part of ours says so.
    #[test]
    fn a_followed_swimmer_takes_its_swim_height() {
        let mut world = World::new();
        world.spawn((net(EntityKind::Player, 1.0), HUMAN, Embodied));
        let body = (
            net(EntityKind::Unit, 1.0),
            HUMAN,
            crate::entities::CollisionHeight(2.0),
        );
        let other = world.spawn(body).id();
        // Our own body's bit is not the followed unit's.
        near(pivot(&mut world, Some(other), true, false), 1.8333);
        world.entity_mut(other).insert(CreatureSwimming);
        near(pivot(&mut world, Some(other), false, false), 1.4554);
        world.entity_mut(other).remove::<CreatureSwimming>();
        world
            .entity_mut(other)
            .insert(UnitMoveModes(move_flags::SWIMMING));
        near(pivot(&mut world, Some(other), false, false), 1.4554);
        // No model yet: the height holds.
        world.entity_mut(other).remove::<CameraPivot>();
        assert_eq!(pivot(&mut world, Some(other), false, false), None);
    }

    /// Any unit but a player is capped at a man's height (`0x718080`), and our own body by its own
    /// height also as the centre of a vehicle's camera.
    #[test]
    fn each_followed_unit_has_its_own_ceiling() {
        let mut world = World::new();
        let tall = CameraPivot {
            height_local: 12.86,
            ..default()
        };
        let high = crate::entities::CollisionHeight(6.0);
        let me = world.spawn((net(EntityKind::Player, 1.0), tall, high)).id();
        let vehicle = world.spawn((net(EntityKind::Unit, 1.0), tall, high)).id();
        let bare = world.spawn(tall).id();
        near(pivot(&mut world, Some(me), false, false), 6.0 - 1.0 / 6.0);
        near(pivot(&mut world, Some(vehicle), false, false), 1.8611);
        near(pivot(&mut world, Some(bare), false, false), 12.86);
    }

    /// What is no unit is seen from 2 yd over it, a spell effect with a model from the top of the
    /// model's sphere, Far Sight's 4.31 yd up (`0x6052b0`).
    #[test]
    fn an_effect_is_seen_from_the_top_of_its_model() {
        let mut world = World::new();
        let effect = world.spawn(net(EntityKind::DynamicObject, 1.0)).id();
        let chest = world.spawn(net(EntityKind::GameObject, 1.5)).id();
        near(pivot(&mut world, Some(effect), false, false), 2.0);
        near(pivot(&mut world, Some(chest), false, false), 3.0);
        let area = (AreaModel, Transform::default(), ChildOf(effect));
        let model = world.spawn(area).id();
        assert_eq!(pivot(&mut world, Some(effect), false, false), None);
        for (radius, scale, want) in [
            (4.353_712, 1.0, 4.310_175),
            (1.0, 2.0, 3.96),
            (0.01, 1.0, 2.0),
            (0.1, 1.0, 5.0 / 6.0),
            (30.0, 1.0, 15.0),
        ] {
            let bounds = SceneBounds {
                bbox: [Vec3::ZERO; 2],
                radius,
            };
            let at = Transform::from_scale(Vec3::splat(scale));
            world.entity_mut(model).insert((bounds, at));
            near(pivot(&mut world, Some(effect), false, false), want);
        }
    }
}
