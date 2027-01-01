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
use crate::game_world::transport::TransportRider;
use crate::net::{CreatureSwimming, RemoteMotion, UnitMoveModes};
use crate::units::creature_anim::move_flags::{self, MoveFlags};
use crate::units::creature_anim::MovementState;
use crate::units::entities::dest_fx::AreaModel;
use crate::units::entities::mount::MountChild;
use crate::units::vehicle::{
    is_vehicle_transport, Passenger, SeatChange, SeatChanges, Vehicle, VehicleTables, SEATED,
};
use benilla_formats::VehicleSeatRec;
use benilla_protocol::EntityKind;
use benilla_session::net::{Embodied, GuidIndex, NetEntity, ObjectStore, SelfPlayer};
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
    /// The unit or object `remote` shows by far sight, not by a vehicle seat.
    pub(crate) far_sight: Option<Entity>,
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
    Option<&'static crate::units::entities::CollisionHeight>,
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
    changes: Query<'w, 's, (Entity, &'static SeatChange)>,
    changed: Option<Res<'w, SeatChanges>>,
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
    liquids: crate::units::unit_liquid::UnitLiquids<'w, 's>,
    cinematic: Option<Res<'w, crate::game_world::cinematic::Cinematic>>,
    /// Objects created since the last frame.
    fresh: Query<'w, 's, (), Added<NetEntity>>,
    releases: Option<Res<'w, crate::player::far_sight::Releases>>,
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
    /// object in the world keeps its own in 12340 (`0x77f1e0`), renewed as it moves (`0x7a1bc0`), and
    /// one that flies or stands over the water has none (`0x7a093d`).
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
        let unit = other.or_else(|| self.driven.single().ok())?;
        let liquid = self.liquids.of_at(self.world.as_ref()?, who, unit, at)?;
        Some((liquid.surface, height))
    }

    /// Whether the camera keeps its view when the water moves the eye: the unit may fly (`0x60760e`)
    /// or the camera holds a transport for it (`[cam+0xa0]`, `0x6075d7`). `held` is that transport
    /// and the vehicle cameras it is taken from, renewed here once a frame, `dt` seconds on.
    pub(super) fn keeps_view(
        &self,
        view: &ViewSubject,
        player: &super::Player,
        held: &mut HeldTransport,
        target: Target,
        dt: f32,
    ) -> bool {
        held.now += f64::from(dt.max(0.0));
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
        let me = self.me.iter().next();
        let look = Look {
            me,
            followed,
            driven,
            player,
        };
        self.hold_transport(held, look, target, view.far_sight);
        flags.intersects(move_flags::CAN_FLY) || held.guid != 0
    }

    /// One frame of `[cam+0xa0]`, in 12340's order: what was released since the last frame clears
    /// it (`0x744d20`, `0x75774a`, `0x71003a`, `0x7104f3`), a target set anew takes the
    /// unit's answer (`0x606871`), the server's changes of seat reach the vehicle cameras
    /// (`0x74cf30`), the unit's change of transport tells the camera (`0x6ec78c` -> `0x74b380`), and
    /// the camera's own vehicle camera steps and answers (`0x600970`). An answer outlasts the camera
    /// it came from.
    fn hold_transport(
        &self,
        held: &mut HeldTransport,
        look: Look,
        target: Target,
        far_sight: Option<Entity>,
    ) {
        let followed = look.followed;
        // Releases since the last frame: of the object held (`0x744d20`), and of the transport or
        // vehicle that carried the unit followed, or the vehicle's disable (`0x71003a`,
        // `0x7104f3`, `0x75774a`). Each writes 0.
        if let Some(seen) = held.seen.take() {
            let gone = |(guid, vehicle): (u64, Option<Entity>)| {
                guid != 0
                    && (!self.resolves(guid) || vehicle.is_some_and(|v| !self.vehicles.contains(v)))
            };
            let carried = seen.unit == followed && seen.carriers.into_iter().any(gone);
            if (seen.held && !self.resolves(held.guid)) || carried {
                held.guid = 0;
            }
        }
        // A target set anew: the unit's answer, if it names an object held; none for what is no
        // unit (`0x606852`-`0x6068c5`). A unit created this frame was followed as no object until
        // now, and its create tells the camera its transport as a change does (`0x73fd4d` ->
        // `0x74b380`). A target set while the camera followed nothing ends with its vehicle
        // camera's answer (`0x60695b` -> `0x604b90`).
        let anew = held.target != Some(target) || target.moved;
        let first = held.target.is_none_or(|t| t.unit.is_none());
        held.target = Some(target);
        if anew {
            let unit = followed.filter(|&e| self.is_unit(e));
            held.guid = match unit {
                Some(u) if Some(u) != look.driven && self.fresh.contains(u) => {
                    let raw = self.transport_of(u, look);
                    if is_vehicle_transport(raw) {
                        0
                    } else {
                        raw
                    }
                }
                Some(u) => {
                    // A passenger's change is told ahead of the store of its new transport
                    // (`0x6ec50c`), so the unit still answers by the one it had.
                    let answer = match (held.cam(u), held.transport) {
                        (None, Some((was, guid))) if was == u => guid,
                        _ => self.answer_of(held, u, look),
                    };
                    if self.resolves(answer) {
                        answer
                    } else {
                        0
                    }
                }
                None => 0,
            };
            if first {
                self.tell(held, look);
            }
        }
        // Far sight sets the target to its subject, and its end to our unit (`0x5186af`); that makes
        // the vehicle camera where the unit has none (`0x4f6f7b`), and so does a target set after
        // none (`0x4fa781`). A passenger's own steps set the target too, but make none (`0x748f2e`).
        if first || held.far_sight != far_sight {
            held.far_sight = far_sight;
            let unit = far_sight.or(look.me);
            if let Some((unit, change)) = unit.and_then(|u| Some((u, self.change_now(u, look)?))) {
                self.make(held, unit, &change, look);
            }
        }
        // Far sight's end by the field (`0x6e503b`) or by `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE`
        // (`0x6e38e3`) takes the vehicle camera anew (`0x6e2b1e`), past the target and the make.
        // Its end by the toggle alone (`0x803274`, `0x4fa76c`) doesn't.
        let releases = self.releases.as_ref().map_or(0, |r| r.0);
        if releases != held.releases {
            held.releases = releases;
            self.tell(held, look);
        }
        // A unit released loses its camera (`0x735027`).
        let gone = |c: &&SeatCam| !self.units.contains(c.unit);
        while let Some(unit) = held.cams.iter().find(gone).map(|c| c.unit) {
            self.drop_cam(held, unit, look);
        }
        // The server's changes since the last frame, in the order they came: a unit's camera takes
        // its change (`0x74d034`), and one without a camera gets it (`0x74d058`). Nothing else
        // reaches a vehicle camera but its own time.
        let turn = self.changed.as_ref().map_or(0, |c| c.0);
        if turn != held.turn {
            let since = held.turn;
            held.turn = turn;
            let mut changes: Vec<_> = self
                .changes
                .iter()
                .filter(|(_, c)| c.turn > since)
                .collect();
            changes.sort_unstable_by_key(|(_, c)| c.turn);
            for (unit, change) in changes {
                if held.cam(unit).is_some() {
                    self.take(held, unit, change, look);
                } else {
                    self.make(held, unit, change, look);
                }
            }
        }
        // The followed unit's own transport changed: the camera is told the unit's answer, unless
        // that names a vehicle or a player (`0x74b380`).
        match followed {
            Some(unit) => {
                let transport = self.transport_of(unit, look);
                let before = held.transport.replace((unit, transport));
                if before.is_some_and(|(was, guid)| was == unit && guid != transport) {
                    let answer = self.answer_of(held, unit, look);
                    if !is_vehicle_transport(answer) {
                        held.guid = answer;
                    }
                }
            }
            None => held.transport = None,
        }
        self.step(held, look);
        if let Some(i) = held.pick.and_then(|u| held.cam(u)) {
            let answer = self.cam_answer(held, i, look);
            if answer == 0 || self.resolves(answer) {
                held.guid = answer;
            }
        }
        // What a release next frame is measured by.
        let carriers = followed.map_or([(0, None); 2], |unit| {
            let seen = |guid: u64| match self.held(guid) {
                Some(e) => (guid, self.vehicles.contains(e).then_some(e)),
                None => (0, None),
            };
            [
                seen(self.transport_of(unit, look)),
                seen(self.passenger(unit).map_or(0, |p| p.vehicle)),
            ]
        });
        held.seen = Some(Seen {
            held: self.resolves(held.guid),
            unit: followed,
            carriers,
        });
    }

    /// The camera's vehicle camera steps, and the cameras of its anchors before it
    /// (`0x75afd3`-`0x75b008`); no other camera does. One whose exit time is up ends (`0x75b10a`):
    /// its target and anchor go to none, which takes the camera's vehicle camera anew if the anchor
    /// was one (`0x75b11f`), no camera has it as its anchor any more (`0x759a60`), and it is dropped
    /// (`0x75b12e`). It is not made again but by an event.
    fn step(&self, held: &mut HeldTransport, look: Look) {
        let mut chain = [None; 8];
        chain[0] = held.pick;
        for k in 1..chain.len() {
            let Some(i) = chain[k - 1].and_then(|u| held.cam(u)) else {
                break;
            };
            let anchor = self.held(held.cams[i].anchor);
            if anchor.is_none() || chain[..k].contains(&anchor) {
                break;
            }
            chain[k] = anchor;
        }
        for unit in chain.into_iter().rev().flatten() {
            let over = |i: &usize| held.cams[*i].ends.is_some_and(|end| held.now >= end);
            let Some(i) = held.cam(unit).filter(over) else {
                continue;
            };
            held.cams[i].says = Says::Nobody;
            let was = std::mem::take(&mut held.cams[i].anchor);
            if was != 0 {
                held.changing.push(unit);
                self.tell(held, look);
                self.release(held, was, look);
                held.changing.pop();
            }
            for cam in &mut held.cams {
                if self.held(cam.anchor) == Some(unit) {
                    cam.anchor = 0;
                }
            }
            self.drop_cam(held, unit, look);
        }
    }

    /// The camera takes its vehicle camera anew (`0x604b90`, `[cam+0x31c]`), which it keeps until
    /// the next time, whatever it follows meanwhile: none without our player or a unit followed;
    /// else ours while it answers by that unit, else the unit's own. That one's answer is written
    /// as it is, an object held or not (`0x604c38`-`0x604c41`). The one it had before is then
    /// dropped (`0x604c46`-`0x604c58`), but not where there is no player or unit (`0x604c5d`).
    fn tell(&self, held: &mut HeldTransport, look: Look) {
        let was = held.pick.take();
        if look.me.is_none() || !look.followed.is_some_and(|e| self.is_unit(e)) {
            return;
        }
        let pick = self.camera_cam(held, look);
        held.pick = pick.map(|i| held.cams[i].unit);
        if let Some(i) = pick {
            held.guid = self.cam_answer(held, i, look);
        }
        if let Some(was) = was.filter(|_| was != held.pick) {
            self.release_cam(held, was, look);
        }
    }

    /// `unit`'s vehicle camera ends (`0x74cd60`): if it was the camera's, that takes its vehicle
    /// camera anew (`0x74cdb3`-`0x74cdbd` -> `0x604c70`), and its anchor's is dropped after it
    /// (`0x74cdcb`).
    fn drop_cam(&self, held: &mut HeldTransport, unit: Entity, look: Look) {
        let Some(i) = held.cam(unit) else {
            return;
        };
        let cam = held.cams.remove(i);
        if held.pick == Some(unit) {
            held.pick = None;
            self.tell(held, look);
        }
        self.release(held, cam.anchor, look);
    }

    /// Drops the vehicle camera of the anchor `guid` as [`Self::release_cam`] does, if it is held.
    fn release(&self, held: &mut HeldTransport, guid: u64, look: Look) {
        if let Some(unit) = self.held(guid) {
            self.release_cam(held, unit, look);
        }
    }

    /// Drops the vehicle camera of `unit` (`0x74c4e0`), but not the camera's own nor one that steps
    /// with it, and not one whose anchor is being changed (`[vcam+0x8] & 0x80`).
    fn release_cam(&self, held: &mut HeldTransport, unit: Entity, look: Look) {
        let steps = held.pick == Some(unit)
            || held
                .pick
                .is_some_and(|pick| self.anchored(held, pick, unit));
        if !steps && !held.changing.contains(&unit) {
            self.drop_cam(held, unit, look);
        }
    }

    /// The server's change reaches the unit's camera (`0x75aac0`): its answer and its life are new,
    /// and so is its anchor where the change names another (`0x75a7d0`). One that the change ends is
    /// dropped (`0x74d03f`).
    fn take(&self, held: &mut HeldTransport, unit: Entity, change: &SeatChange, look: Look) {
        let Some(i) = held.cam(unit) else {
            return;
        };
        let now = held.now;
        let life = self.set_cam(&mut held.cams[i], now, change, look);
        // The same candidate leaves the anchor as it was, and tells nothing (`0x75a827`). Another
        // tells once it is stored, and the camera of the anchor before is dropped (`0x75a90e`).
        let was = held.cams[i].anchor;
        if anchor_of(change) != was {
            held.changing.push(unit);
            let (anchor, made) = self.anchor(held, unit, change, look);
            if let Some(i) = held.cam(unit) {
                held.cams[i].anchor = anchor;
            }
            if !made {
                self.tell(held, look);
            }
            self.release(held, was, look);
            held.changing.pop();
        }
        if life == CamLife::Gone {
            self.drop_cam(held, unit, look);
        }
    }

    /// A passenger without a camera gets one (`0x74ce40`), if it is ours, the unit followed, or a
    /// vehicle that carries us or the unit whose vehicle camera is the camera's. One that is then
    /// neither the camera's own nor steps with it is dropped again (`0x74cf03`-`0x74cf16`).
    fn make(&self, held: &mut HeldTransport, unit: Entity, change: &SeatChange, look: Look) {
        let wanted = [look.me, look.followed].contains(&Some(unit))
            || [look.me, held.pick]
                .into_iter()
                .flatten()
                .any(|rider| self.carries(unit, rider));
        if !wanted || held.cam(unit).is_some() || self.passenger(unit).is_none() {
            return;
        }
        self.build(held, unit, change, look);
        if held.pick != Some(unit) && !self.link(held, unit) {
            self.drop_cam(held, unit, look);
        }
    }

    /// A camera for `unit` (`0x74cdf0`), whose answer the camera is told, held or not
    /// (`0x74ce30`). Its first anchor takes the camera's vehicle camera anew already, while `unit`
    /// has none yet (`0x75b39c`, stored at `0x74ce07`).
    fn build(&self, held: &mut HeldTransport, unit: Entity, change: &SeatChange, look: Look) {
        let mut cam = SeatCam {
            unit,
            says: Says::Nobody,
            anchor: 0,
            ends: None,
        };
        self.set_cam(&mut cam, held.now, change, look);
        if anchor_of(change) != 0 {
            let (anchor, made) = self.anchor(held, unit, change, look);
            cam.anchor = anchor;
            if !made {
                self.tell(held, look);
            }
        }
        held.cams.push(cam);
        self.tell(held, look);
    }

    /// The anchor of `unit`'s camera after `change` (`0x75a839`-`0x75a8ce`): the change's while that
    /// is a passenger itself, with a camera made for it if it has none (`0x75a888`), and none for any
    /// other or one that would close a ring (`0x759ae0`). Whether it made that camera, which told
    /// the camera already.
    fn anchor(
        &self,
        held: &mut HeldTransport,
        unit: Entity,
        change: &SeatChange,
        look: Look,
    ) -> (u64, bool) {
        let guid = anchor_of(change);
        let up = self.held(guid).filter(|&v| self.passenger(v).is_some());
        let missing = up.filter(|&v| held.cam(v).is_none());
        let theirs = missing.and_then(|v| Some((v, self.change_now(v, look)?)));
        if let Some((vehicle, change)) = &theirs {
            self.build(held, *vehicle, change, look);
        }
        let up = up.filter(|&v| !self.anchored(held, v, unit));
        (up.map_or(0, |_| guid), theirs.is_some())
    }

    /// Hangs `unit`'s new camera on the last of the cameras that step with the camera's own, if that
    /// one's passenger sits in `unit` (`0x75a720`). It tells nothing.
    fn link(&self, held: &mut HeldTransport, unit: Entity) -> bool {
        let mut last = held.pick.and_then(|u| held.cam(u));
        for _ in 0..8 {
            let Some(i) = last else {
                return false;
            };
            let (rider, anchor) = (held.cams[i].unit, held.cams[i].anchor);
            if anchor == 0 {
                let seat = self.passenger(rider).filter(|p| p.state <= SEATED);
                let on = seat.filter(|p| self.held(p.vehicle) == Some(unit));
                if let Some(p) = on.filter(|_| !self.anchored(held, unit, rider)) {
                    held.cams[i].anchor = p.vehicle;
                    return true;
                }
                return false;
            }
            last = self.held(anchor).and_then(|v| held.cam(v));
        }
        false
    }

    /// Whether the anchors of `from`'s camera lead to `to` (`0x759ae0`).
    fn anchored(&self, held: &HeldTransport, from: Entity, to: Entity) -> bool {
        let mut unit = from;
        for _ in 0..8 {
            let up = held.cam(unit).and_then(|i| self.held(held.cams[i].anchor));
            match up {
                Some(up) if up == to => return true,
                Some(up) => unit = up,
                None => return false,
            }
        }
        true
    }

    /// Whether `rider` sits in `unit`, or in one that does, and so on (`0x74cc40`).
    fn carries(&self, unit: Entity, rider: Entity) -> bool {
        let mut at = rider;
        // Vehicles nest a few deep; the bound ends a cycle the wire could describe.
        for _ in 0..8 {
            let seat = self.passenger(at).filter(|p| p.state <= SEATED);
            match seat.and_then(|p| self.held(p.vehicle)) {
                Some(up) if up == unit => return true,
                Some(up) => at = up,
                None => return false,
            }
        }
        false
    }

    /// A passenger's change as a camera made later reads it: by the state its own steps have
    /// brought it to, on the transport it has by now (`0x748ac0`), and without the server move's
    /// cue. `None` for a unit that is no passenger.
    fn change_now(&self, unit: Entity, look: Look) -> Option<SeatChange> {
        let state = self.passenger(unit)?.state;
        let (_, &last) = self.changes.get(unit).ok()?;
        let transport = self.transport_of(unit, look);
        let (from, to) = match state {
            4 => (last.from, last.to),
            _ if state == last.state => (transport, last.to),
            _ => (transport, transport),
        };
        Some(SeatChange {
            state,
            allowed: false,
            from,
            to,
            ..last
        })
    }

    /// What a camera answers by after `change` (`0x75a930`), and its life from `now` on
    /// (`0x75aac0`).
    fn set_cam(&self, cam: &mut SeatCam, now: f64, change: &SeatChange, look: Look) -> CamLife {
        let row = change
            .row
            .and_then(|(id, slot)| self.tables.as_deref()?.seat(id, usize::from(slot)));
        let exiting = !matches!(change.state, 1..=SEATED);
        let allowed =
            change.allowed || (exiting && row.is_some_and(|r| r.flags_b & 0x100_0000 != 0));
        let life = cam_life(row, change.state, allowed);
        cam.ends = match life {
            CamLife::Ends(after) => Some(now + after),
            CamLife::Lives | CamLife::Gone => None,
        };
        cam.says = match (self.held(change.vehicle), row) {
            // A control seat's camera answers by the vehicle (`0x75a959`-`0x75a980`).
            (Some(v), Some(r)) if !exiting && r.flags & 0x800 != 0 => Says::Vehicle(v),
            // No vehicle: the transport it still has, which is stored after (`0x75aa31`).
            (None, _) => Says::Stored(change.from),
            // The vehicle itself (`0x75a9f1`), but under `flagsB & 0x80001` or on the way out what
            // the root of the vehicles is on (`0x75aa07`).
            (Some(_), r) if !exiting && r.is_none_or(|r| r.flags_b & 0x8_0001 == 0) => {
                Says::Stored(change.vehicle)
            }
            (Some(v), _) => Says::Stored(self.transport_of(self.root_of(v), look)),
        };
        life
    }

    /// The vehicle camera the camera takes when it takes one anew (`0x604bf0`-`0x604c28`): ours
    /// while it answers by the unit the camera follows, else that unit's own.
    fn camera_cam(&self, held: &HeldTransport, look: Look) -> Option<usize> {
        let followed = look.followed.filter(|&e| self.is_unit(e))?;
        let ours = look.me.and_then(|me| held.cam(me)).filter(|&i| {
            let c = &held.cams[i];
            let by = match c.says {
                Says::Vehicle(v) => Some(v),
                Says::Stored(_) => Some(c.unit),
                Says::Nobody => None,
            };
            by == Some(followed)
        });
        ours.or_else(|| held.cam(followed))
    }

    /// A vehicle camera's answer (`0x7599d0`): what it stored, or the vehicle's, by that vehicle's
    /// own camera while it has one.
    fn cam_answer(&self, held: &HeldTransport, i: usize, look: Look) -> u64 {
        let mut cam = &held.cams[i];
        for _ in 0..8 {
            match cam.says {
                Says::Stored(guid) => return guid,
                // A target not held answers none (`0x7599d0`).
                Says::Nobody => return 0,
                Says::Vehicle(v) => match held.cams.iter().find(|c| c.unit == v) {
                    Some(next) => cam = next,
                    None => return self.transport_of(v, look),
                },
            }
        }
        0
    }

    /// A unit's answer (`0x71c4d0`): its vehicle camera's while it has one, else its transport.
    fn answer_of(&self, held: &HeldTransport, unit: Entity, look: Look) -> u64 {
        match held.cam(unit) {
            Some(i) => self.cam_answer(held, i, look),
            None => self.transport_of(unit, look),
        }
    }

    /// The seat `unit` boards, holds or leaves.
    fn passenger(&self, unit: Entity) -> Option<&Passenger> {
        self.seats.get(unit).ok().filter(|p| p.state != 0)
    }

    /// The vehicle at the root of `vehicle`'s rides (`0x74c650`), `vehicle` itself where one above
    /// is not held (`0x75aa2b`).
    fn root_of(&self, vehicle: Entity) -> Entity {
        let mut root = vehicle;
        for _ in 0..8 {
            let Some(under) = self.vehicle_under(root) else {
                return root;
            };
            let Some(up) = self.held(under) else {
                return vehicle;
            };
            root = up;
        }
        vehicle
    }

    /// The guid of `unit`'s transport (`[unit+0x790]`), 0 for none. The mover keeps a deck's frame
    /// itself, and our seat's.
    fn transport_of(&self, unit: Entity, look: Look) -> u64 {
        let rider = self
            .units
            .get(unit)
            .ok()
            .and_then(|(rider, ..)| rider.map(|r| r.transport_guid));
        if Some(unit) != look.driven {
            return rider.unwrap_or(0);
        }
        rider
            .or(look.player.seat.map(|s| s.pose.guid))
            .or(look.player.riding())
            .unwrap_or(look.player.driven.block.transport)
    }

    /// Whether `guid` names an object held (`0x4d4db0`).
    fn resolves(&self, guid: u64) -> bool {
        self.held(guid).is_some()
    }

    /// Whether the camera follows a unit in `entity`: a unit or player, or what carries no kind.
    fn is_unit(&self, entity: Entity) -> bool {
        let body = self.bodies.get(entity).ok();
        body.is_none_or(|(net, ..)| matches!(net.kind, EntityKind::Unit | EntityKind::Player))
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

/// Whom one frame of the hold is about.
#[derive(Clone, Copy)]
struct Look<'a> {
    /// Our player's unit.
    me: Option<Entity>,
    /// The unit the camera follows.
    followed: Option<Entity>,
    /// The body we drive, and its state.
    driven: Option<Entity>,
    player: &'a super::Player,
}

/// What a change compares with the anchor its unit's camera stored (`0x75a9a4`, `0x75a9b4`): the
/// vehicle of an enter or a change of seat. Of an exit, `[record+0x40]`: the transport it leaves in
/// a pre-delay (`0x748ad3`), else the one it goes to (`0x748ac0`), none for the ground.
fn anchor_of(change: &SeatChange) -> u64 {
    match change.state {
        1..=SEATED => change.vehicle,
        4 => change.from,
        _ => change.to,
    }
}

/// What the camera holds as the transport of the unit it follows (`[cam+0xa0]`), which the turn
/// back at a waterline tests (`0x6075d7`), and the vehicle cameras it takes that from.
#[derive(Default)]
pub(super) struct HeldTransport {
    /// The guid held, 0 for none.
    guid: u64,
    /// The target last seen; `None` before the first frame.
    target: Option<Target>,
    /// The followed unit and its own transport, as last seen.
    transport: Option<(Entity, u64)>,
    /// The vehicle cameras (`[unit+0xf64]`).
    cams: Vec<SeatCam>,
    /// Seconds since the first frame, by the camera's own steps.
    now: f64,
    /// The unit whose vehicle camera is the camera's (`[cam+0x31c]`).
    pick: Option<Entity>,
    /// What stood at the end of the last frame, for the releases since.
    seen: Option<Seen>,
    /// The units whose camera's anchor is being changed (`[vcam+0x8] & 0x80`).
    changing: Vec<Entity>,
    /// How often far sight was released, as last seen ([`crate::player::far_sight::Releases`]).
    releases: u64,
    /// The far-sight subject last seen.
    far_sight: Option<Entity>,
    /// The number of the last change of seat taken ([`SeatChanges`]).
    turn: u64,
}

impl HeldTransport {
    /// `unit`'s vehicle camera.
    fn cam(&self, unit: Entity) -> Option<usize> {
        self.cams.iter().position(|c| c.unit == unit)
    }
}

/// What a release can clear the hold by, as it stood at the end of a frame.
#[derive(Clone, Copy)]
struct Seen {
    /// The guid held named an object held.
    held: bool,
    /// The unit followed.
    unit: Option<Entity>,
    /// Its transport and the vehicle of its seat, each while held (0 otherwise), with the
    /// vehicle's entity while it was one.
    carriers: [(u64, Option<Entity>); 2],
}

/// A vehicle camera, as far as what it says the transport is (`0x75a930`, `0x7599d0`) and how long
/// it lives (`0x75aac0`, `0x75af40`).
#[derive(Clone, Debug)]
struct SeatCam {
    unit: Entity,
    /// By whom it answers (`[vcam+0xb0]`).
    says: Says,
    /// The vehicle it steps with, one that was a passenger itself when it was stored
    /// (`[vcam+0xb8]`); 0 for none.
    anchor: u64,
    /// When the exit's camera is over and ends it (`0x75b10a`); `None` while it lives on.
    ends: Option<f64>,
}

/// By whom a vehicle camera answers.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Says {
    /// The unit itself, by the guid stored at the change (`[vcam+0xc0]`, `0x75a930`).
    Stored(u64),
    /// The vehicle it controls, which answers for itself (`0x759a0a`).
    Vehicle(Entity),
    /// No one: an exit's camera at its end (`0x75b11f`).
    Nobody,
}

/// How long a vehicle camera lives after the server's change of its passenger.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CamLife {
    /// Until the next change.
    Lives,
    /// Until so many seconds from now.
    Ends(f64),
    /// It ends with the change (`0x74d03f`).
    Gone,
}

/// The life of a vehicle camera after the server's change of its passenger to `state` on the seat
/// `row` (`0x75aac0`). `allowed` is `0x74b840`'s answer: the change came with a server move, or it is an
/// exit from a seat with `flagsB & 0x1000000`.
///
/// An enter lives on. An exit with a delay before its camera moves lives on too: its camera then
/// goes into the enter's motion (`0x75b054`) and stays seated (`0x75b0f4`), whatever steps the
/// passenger takes, until the server's next change. The delay is the
/// pre-delay's for state 4 (`0x75ab18`), the seat's camera delay under `flagsB & 0x80`. Else the
/// exit's camera runs for the seat's camera time under `0x80`, the seat's longest exit held to 0.5
/// to 3 s without it, 0.5 s without a row, and no time at all where `allowed` is not. The change to
/// the ground ends it at once, but for a seat's own camera time (`0x75acec`-`0x75ad0e`).
fn cam_life(row: Option<&VehicleSeatRec>, state: u8, allowed: bool) -> CamLife {
    if matches!(state, 1..=SEATED) {
        return CamLife::Lives;
    }
    let mut delay = match (state, row) {
        (4, Some(r)) => r.exit_pre_delay,
        _ => 0.0,
    };
    let ms = |s: f32| (s * 1000.0).round() as i32;
    let (time, own) = match row {
        _ if !allowed => (0, true),
        None => (500, false),
        Some(r) if r.flags_b & 0x80 != 0 => {
            delay = r.camera_exiting_delay;
            (ms(r.camera_exiting_duration), true)
        }
        Some(r) => (ms(r.exit_max_duration.clamp(0.5, 3.0)), false),
    };
    if delay > 0.0 {
        CamLife::Lives
    } else if state == 0 && (time == 0 || !own) {
        CamLife::Gone
    } else {
        CamLife::Ends(f64::from(time.max(0)) / 1000.0)
    }
}

/// `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` (`0x6e2b00`): far sight ends at once through the toggle's
/// release ([`crate::player::far_sight::release_if_engaged`]), though the field still names the
/// subject. The field's value at the clear stays ignored until the field moves, whose watcher then
/// finds far sight already off. Only handlers write it, so every reader sees it in wire order.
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
    ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
) {
    if let benilla_protocol::SessionEvent::ClearFarSight = ev {
        clear.held = self_store
            .iter()
            .next()
            .and_then(|store| store.0.player_farsight());
        // The handler's leg: our player held, the immediate clear (`0x6e38d4`-`0x6e38e3`).
        if let Some(mut ui) = ui {
            ui.world(crate::player::far_sight::release_if_engaged);
        }
    }
}

/// Our own create, or a values update moving our `PLAYER_FARSIGHT` off the held value, ends a
/// clear's hold.
pub(crate) fn on_far_sight_field(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut clear: ResMut<FarSightClear>,
    self_guid: Res<benilla_session::net::SelfGuid>,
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
    subject.far_sight = resolved_anchor.map(|v| v.entity);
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
    /// A vehicle no test holds, whose guid a change of transport does not tell (`0x74b387`).
    const ELSEWHERE: u64 = 0xf150_0000_0000_0007;

    fn on(transport_guid: u64) -> TransportRider {
        TransportRider {
            transport_guid,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat: -1,
        }
    }

    /// The guid of the deck our body stands on in these tests (`Player::board_for_tests`), a game
    /// object transport's.
    const DECK: u64 = 0x1fc0_0000_0000_0006;

    /// An object held under `guid`, as a transport must be for the camera to take it.
    fn hold(world: &mut World, guid: u64) -> Entity {
        if let Some(&e) = world.resource::<GuidIndex>().0.get(&guid) {
            return e;
        }
        let e = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(guid, e);
        e
    }

    /// Our player, on the deck for `ON_TRANSPORT`.
    fn player(world: &mut World, flags: MoveFlags) -> super::super::Player {
        let mut player = super::super::Player {
            move_flags: flags,
            ..default()
        };
        if flags.intersects(move_flags::ON_TRANSPORT) {
            player.board_for_tests(hold(world, DECK));
        }
        player
    }

    /// Whether the camera keeps its view on the first frame it follows `remote`, or our body.
    fn keeps(world: &mut World, remote: Option<Entity>, flags: MoveFlags) -> bool {
        use bevy::ecs::system::RunSystemOnce;
        let player = player(world, flags);
        let view = ViewSubject {
            remote: remote.map(|entity| RemoteView {
                entity,
                feet: Vec3::ZERO,
                facing: 0.0,
            }),
            far_sight: remote,
            ..default()
        };
        world
            .run_system_once(move |unit: FollowedUnit| {
                let target = unit.target(&view, false);
                unit.keeps_view(&view, &player, &mut HeldTransport::default(), target, 0.0)
            })
            .unwrap()
    }

    /// The camera's hold kept from frame to frame.
    #[derive(Resource, Default)]
    struct Held(HeldTransport);

    /// One frame of the camera on our body, `dt` seconds after the last; `moved` puts the body
    /// somewhere else.
    fn frame(world: &mut World, flags: MoveFlags, moved: bool, dt: f32) -> bool {
        frame_on(world, None, flags, moved, dt)
    }

    /// One frame of the camera on `remote`, or our body.
    fn frame_on(
        world: &mut World,
        remote: Option<Entity>,
        flags: MoveFlags,
        moved: bool,
        dt: f32,
    ) -> bool {
        use bevy::ecs::system::RunSystemOnce;
        world.get_resource_or_init::<Held>();
        let player = player(world, flags);
        world
            .run_system_once(move |unit: FollowedUnit, mut held: ResMut<Held>| {
                let view = ViewSubject {
                    remote: remote.map(|entity| RemoteView {
                        entity,
                        feet: Vec3::ZERO,
                        facing: 0.0,
                    }),
                    far_sight: remote,
                    ..default()
                };
                let target = unit.target(&view, moved);
                unit.keeps_view(&view, &player, &mut held.0, target, dt)
            })
            .unwrap()
    }

    /// A change of the followed unit's transport tells the camera, but not one to a vehicle or a
    /// player (`0x74b380`); a target set anew takes either (`0x606871`).
    #[test]
    fn a_change_of_transport_tells_the_camera_but_of_no_vehicle() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.spawn((Embodied, SelfPlayer));
        let other = world.spawn_empty().id();
        for guid in [SHIP, VEHICLE] {
            hold(&mut world, guid);
        }
        let none = MoveFlags::empty();
        let look = |world: &mut World| frame_on(world, Some(other), none, false, 0.1);
        assert!(!look(&mut world));
        world.entity_mut(other).insert(on(SHIP));
        assert!(look(&mut world), "on a ship");
        world.entity_mut(other).remove::<TransportRider>();
        assert!(!look(&mut world), "off it");
        world.entity_mut(other).insert(on(VEHICLE));
        assert!(!look(&mut world), "a vehicle is not told");
        assert!(!frame_on(&mut world, None, none, false, 0.1), "our body");
        assert!(look(&mut world), "looked through again");
    }

    /// A target set anew takes only an object held (`0x606893`): a unit looked through on a lift
    /// not held gives nothing.
    #[test]
    fn a_target_set_anew_takes_no_transport_not_held() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.spawn((Embodied, SelfPlayer));
        let other = world.spawn(on(LIFT)).id();
        let none = MoveFlags::empty();
        assert!(!frame_on(&mut world, Some(other), none, false, 0.1));
        hold(&mut world, LIFT);
        assert!(!frame_on(&mut world, None, none, false, 0.1), "our body");
        assert!(frame_on(&mut world, Some(other), none, false, 0.1), "held");
    }

    /// The camera takes the answer of a vehicle camera made at a change as it is (`0x74ce30` ->
    /// `0x604b90` -> `0x604a70`): the carrier the vehicle is on counts, though it names no object
    /// held, and the camera's own target, set anew ahead of the change (`0x748eb6`), took the
    /// ground the body had.
    #[test]
    fn a_vehicle_camera_made_tells_its_answer_held_or_not() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        world.entity_mut(vehicle).insert(on(CARRIER));
        assert!(!frame(&mut world, none, false, 0.0), "on the ground");
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "made");
        assert!(frame(&mut world, none, false, 0.1), "kept");
    }

    /// Each frame the camera's vehicle camera answers only by none or an object held
    /// (`0x6009a2`-`0x6009be`): a lift not held is not taken, so the ship's release then leaves
    /// nothing (`0x744d20`).
    #[test]
    fn each_frame_the_camera_takes_no_answer_not_held() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(11, 0x800, 0, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0), "on a ship");
        world.entity_mut(vehicle).insert(on(LIFT));
        assert!(frame(&mut world, none, false, 0.1), "the ship kept");
        world.resource_mut::<GuidIndex>().0.remove(&SHIP);
        assert!(!frame(&mut world, none, false, 0.1), "the lift not taken");
        world.entity_mut(vehicle).remove::<TransportRider>();
        assert!(!frame(&mut world, none, false, 0.1), "none");
    }

    /// A control seat's camera answers by the vehicle (`0x75a959`-`0x75a980`), so each frame by
    /// what the vehicle is on as it is then (`0x7599d0` -> `0x6009a2`); a plain seat's has the
    /// vehicle itself stored at the change (`0x75a9f1`).
    #[test]
    fn a_control_seat_s_camera_answers_by_the_vehicle_as_it_is() {
        let none = MoveFlags::empty();
        for (slot, control) in [(0, true), (1, false)] {
            let (mut world, body, vehicle) = seat_world(&[(11, 0x800, 0, 0.0), (14, 0, 0, 0.0)]);
            hold(&mut world, SHIP);
            change(&mut world, body, slot, SEATED, true);
            assert_eq!(
                frame(&mut world, none, false, 0.0),
                !control,
                "slot {slot}, the vehicle on the ground"
            );
            world.entity_mut(vehicle).insert(on(SHIP));
            assert!(
                frame(&mut world, none, false, 0.1),
                "slot {slot}, the vehicle on a ship"
            );
            world.entity_mut(vehicle).remove::<TransportRider>();
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                !control,
                "slot {slot}, off the ship"
            );
        }
    }

    /// The release of the object the camera holds writes none (`0x744d20`); one of that guid again
    /// is not held until the camera is told, once no vehicle camera answers it any more.
    #[test]
    fn a_release_of_what_the_camera_holds_clears_it() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0));
        change(&mut world, body, 0, 5, true);
        assert!(frame(&mut world, none, false, 0.1));
        step(&mut world, body, (VEHICLE, 0), 0);
        assert!(frame(&mut world, none, false, 0.1), "held after the exit");
        assert!(frame(&mut world, none, false, 2.0), "and its camera's end");
        world.resource_mut::<GuidIndex>().0.remove(&SHIP);
        assert!(!frame(&mut world, none, false, 0.1), "released");
        hold(&mut world, SHIP);
        assert!(!frame(&mut world, none, false, 0.1), "streamed again");
    }

    /// A vehicle's disable writes none while the camera follows one of its passengers
    /// (`0x75774a`), which a change to another vehicle does not undo (`0x74b380`).
    #[test]
    fn a_disable_of_the_followed_unit_s_vehicle_clears_the_hold() {
        let none = MoveFlags::empty();
        let (mut world, _, vehicle) = seat_world(&[]);
        let other = world.spawn(on(VEHICLE)).id();
        assert!(
            frame_on(&mut world, Some(other), none, false, 0.1),
            "on a vehicle"
        );
        world.entity_mut(vehicle).remove::<Vehicle>();
        world.entity_mut(other).insert(on(CARRIER));
        assert!(
            !frame_on(&mut world, Some(other), none, false, 0.1),
            "disabled"
        );
    }

    /// A unit the camera follows tells it its transport at its create, as a change does
    /// (`0x73fd4d` -> `0x74b380`): held or not, but for a vehicle. One there before gives only
    /// what is held (`0x606893`).
    #[test]
    fn a_followed_unit_s_create_tells_its_transport() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.spawn((Embodied, SelfPlayer));
        hold(&mut world, VEHICLE);
        let look = world.register_system(
            |In(remote): In<Entity>, unit: FollowedUnit, mut held: Local<HeldTransport>| {
                let view = ViewSubject {
                    remote: Some(RemoteView {
                        entity: remote,
                        feet: Vec3::ZERO,
                        facing: 0.0,
                    }),
                    far_sight: Some(remote),
                    ..default()
                };
                let target = unit.target(&view, false);
                let player = super::super::Player::default();
                unit.keeps_view(&view, &player, &mut held, target, 0.1)
            },
        );
        let net = || NetEntity {
            kind: EntityKind::Unit,
            display_id: None,
            scale: 1.0,
        };
        let made = world.spawn((net(), on(SHIP))).id();
        assert!(world.run_system_with(look, made).unwrap(), "made on a ship");
        let carried = world.spawn((net(), on(VEHICLE))).id();
        assert!(
            !world.run_system_with(look, carried).unwrap(),
            "made on a vehicle"
        );
        let before = world.spawn((net(), on(LIFT))).id();
        world.run_system_with(look, made).unwrap();
        assert!(
            !world.run_system_with(look, before).unwrap(),
            "there before"
        );
    }

    /// Whether the units with a vehicle camera are `units`, in any order.
    fn cams_are(world: &World, units: &[Entity]) -> bool {
        let cams = &world.resource::<Held>().0.cams;
        cams.len() == units.len() && units.iter().all(|&u| cams.iter().any(|c| c.unit == u))
    }

    /// Far sight ends by the field or `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` (`0x6e2b00`).
    fn release(world: &mut World) {
        world
            .get_resource_or_init::<crate::player::far_sight::Releases>()
            .0 += 1;
    }

    /// The camera keeps the vehicle camera it took (`[cam+0x31c]`) while it follows another unit:
    /// here after far sight's end by the toggle alone (`0x803274`), which takes none anew. Ours made
    /// drops it (`0x604c58`). Our own exit to the ground with our transport drops our camera and
    /// takes none (`0x6ec50c` -> `0x74cf30`), and then tells our answer, none (`0x6ec783` ->
    /// `0x74b380`). Far sight on the unit again makes its camera anew, which says what its vehicle
    /// is on by then.
    #[test]
    fn the_camera_keeps_the_vehicle_camera_it_took() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        let other = world.spawn_empty().id();
        let look = |world: &mut World, dt| frame_on(world, Some(other), none, false, dt);
        change(&mut world, other, 0, SEATED, true);
        assert!(look(&mut world, 0.0), "its seat");
        change(&mut world, other, 0, 5, true);
        assert!(look(&mut world, 0.1), "its exit, 2 s");
        assert!(
            frame(&mut world, none, false, 0.1),
            "our body, by the vehicle camera kept"
        );
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "ours, taken");
        assert!(cams_are(&world, &[body]), "the other's dropped");
        change(&mut world, body, 0, 0, false);
        assert!(!frame(&mut world, none, false, 0.1), "ours ended");
        for _ in 0..3 {
            assert!(!frame(&mut world, none, false, 1.0), "none to step");
        }
        world.entity_mut(vehicle).remove::<TransportRider>();
        assert!(!look(&mut world, 0.1), "its camera, made anew");
    }

    /// Far sight's ordinary end takes the vehicle camera anew (`0x6e2b1e`): we are no passenger, so
    /// that is none, and the other unit's is dropped. The toggle alone (`0x803274`, `0x4fa76c`)
    /// leaves the other's to answer while the camera follows us.
    #[test]
    fn far_sight_s_end_lets_go_of_the_other_s_vehicle_camera() {
        let none = MoveFlags::empty();
        for released in [true, false] {
            let (mut world, _, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
            hold(&mut world, SHIP);
            world.entity_mut(vehicle).insert(on(SHIP));
            let other = world.spawn_empty().id();
            change(&mut world, other, 0, SEATED, true);
            assert!(frame_on(&mut world, Some(other), none, false, 0.0));
            assert!(cams_are(&world, &[other]));
            if released {
                release(&mut world);
            }
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                !released,
                "released {released}"
            );
            let left: &[Entity] = if released { &[] } else { &[other] };
            assert!(cams_are(&world, left), "released {released}");
        }
    }

    /// Only the camera's own vehicle camera and those of its anchors step (`0x75afd3`-`0x75b008`).
    /// Our change of seat under far sight takes the camera's anew, which is the other unit's, none;
    /// ours is spared, since it is the one that changes (`0x74c4ed`). Our exit's camera then lives on
    /// past its time and answers for us when the camera is back (`0x71c4d0`), though the vehicle has
    /// left the ship.
    #[test]
    fn a_vehicle_camera_aside_does_not_step() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        let other = world.spawn_empty().id();
        let look = |world: &mut World, dt| frame_on(world, Some(other), none, false, dt);
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0), "seated");
        assert!(look(&mut world, 0.1), "far sight, by ours");
        change(&mut world, body, 1, SEATED, true);
        assert!(look(&mut world, 0.1), "the answer kept");
        assert!(cams_are(&world, &[body]));
        assert_eq!(world.resource::<Held>().0.pick, None, "ours aside");
        change(&mut world, body, 1, 5, true);
        step(&mut world, body, (VEHICLE, 1), 0);
        assert!(look(&mut world, 0.1), "out, 2 s");
        world.entity_mut(vehicle).remove::<TransportRider>();
        assert!(look(&mut world, 3.0), "past its time");
        assert!(frame(&mut world, none, false, 0.1), "back, by our own");
    }

    /// A vehicle camera left takes those of its anchors with it (`0x74cdcb`), and one made drops the
    /// camera's while its unit has none yet (`0x75b39c` -> `0x75a8e1`), its own anchor's too.
    #[test]
    fn a_vehicle_camera_dropped_takes_its_anchor_s_with_it() {
        let none = MoveFlags::empty();
        let (mut world, _, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        carrier(&mut world);
        let other = world.spawn_empty().id();
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, other, 0, SEATED, true);
        frame_on(&mut world, Some(vehicle), none, false, 0.0);
        assert!(cams_are(&world, &[vehicle]), "the vehicle looked through");
        frame_on(&mut world, Some(other), none, false, 0.1);
        assert!(cams_are(&world, &[other]), "its passenger");
        release(&mut world);
        frame(&mut world, none, false, 0.1);
        assert!(cams_are(&world, &[]), "our body");
        frame_on(&mut world, Some(other), none, false, 0.1);
        assert!(cams_are(&world, &[vehicle, other]), "both made");
        release(&mut world);
        frame(&mut world, none, false, 0.1);
        assert!(cams_are(&world, &[]), "both dropped");
    }

    /// A change of anchor drops the camera of the one before (`0x75a90e`), but not one that still
    /// steps with the camera's (`0x74c506`-`0x74c544`).
    #[test]
    fn a_changed_anchor_s_camera_is_dropped_unless_it_still_steps() {
        const DEEP: u64 = 0xf150_0000_0000_0008;
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        let carrier = carrier(&mut world);
        let [between, _] = [ELSEWHERE, DEEP].map(|guid| {
            let e = hold(&mut world, guid);
            let vehicle = Vehicle {
                id: 5,
                raw_facing: 0.0,
            };
            world.entity_mut(e).insert(vehicle);
            e
        });
        serve(&mut world, carrier, (DEEP, 0), SEATED, 0, true);
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, body, 0, SEATED, true);
        frame(&mut world, none, false, 0.0);
        assert!(cams_are(&world, &[body, vehicle, carrier]));
        serve(&mut world, between, (CARRIER, 1), SEATED, 0, true);
        frame(&mut world, none, false, 0.1);
        assert!(cams_are(&world, &[body, vehicle, carrier]));
        // Through the one between, the carrier is an anchor still.
        serve(&mut world, vehicle, (ELSEWHERE, 0), SEATED, 0, true);
        frame(&mut world, none, false, 0.1);
        assert!(cams_are(&world, &[body, vehicle, between, carrier]));
        // Straight into the deepest, which is no passenger: none of theirs steps any more.
        serve(&mut world, vehicle, (DEEP, 1), SEATED, 0, true);
        frame(&mut world, none, false, 0.1);
        assert!(cams_are(&world, &[body, vehicle]));
    }

    /// A target set while the camera followed nothing takes the vehicle camera anew (`0x60695b`),
    /// and so does far sight's end by the field or `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` (`0x6e2b1e`): our
    /// seat's carrier counts, though it names no object held. Far sight's end by the toggle alone
    /// doesn't.
    #[test]
    fn a_first_target_and_far_sight_s_end_take_the_vehicle_camera() {
        enum End {
            Nothing,
            Release,
            Toggle,
        }
        let none = MoveFlags::empty();
        for (end, want) in [
            (End::Nothing, true),
            (End::Release, true),
            (End::Toggle, false),
        ] {
            let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
            world.entity_mut(vehicle).insert(on(CARRIER));
            let other = world.spawn_empty().id();
            change(&mut world, body, 0, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0), "seated");
            if let End::Nothing = end {
                world.entity_mut(body).remove::<Embodied>();
                assert!(!frame(&mut world, none, false, 0.1), "nothing followed");
                world.entity_mut(body).insert(Embodied);
            } else {
                assert!(!frame_on(&mut world, Some(other), none, false, 0.1));
            }
            if let End::Release = end {
                release(&mut world);
            }
            assert_eq!(frame(&mut world, none, false, 0.1), want);
            assert_eq!(frame(&mut world, none, false, 0.1), want, "kept");
        }
    }

    /// A change whose candidate is the anchor stored does not take the camera's vehicle camera anew
    /// (`0x75a813`-`0x75a825`), and keeps that anchor: the vehicle we sit in leaves the carrier, and
    /// our change of seat does not tell what it is on, a lift not held. An exit to the ground has
    /// none for its candidate (`0x748ac0`), so it tells at once, and the end of its camera, with no
    /// anchor left, tells nothing (`0x75b11f`): the ship stays held.
    #[test]
    fn a_moved_anchor_takes_the_vehicle_camera_anew() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        let carrier = carrier(&mut world);
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, body, 0, SEATED, true);
        assert!(
            !frame(&mut world, none, false, 0.0),
            "the carrier on the ground"
        );
        // The vehicle's own exit tells first, by our camera's answer from our last change.
        serve(&mut world, vehicle, (CARRIER, 0), 0, LIFT, true);
        assert!(!frame(&mut world, none, false, 0.1), "the carrier left");
        change(&mut world, body, 1, SEATED, true);
        assert!(!frame(&mut world, none, false, 0.1), "the lift, not told");
        // Carried again, on a ship: the exit's camera ends after the seat's longest exit, 2 s.
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        world.entity_mut(carrier).insert(on(SHIP));
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "the ship");
        change(&mut world, body, 0, 5, true);
        assert!(frame(&mut world, none, false, 0.1), "leaving");
        assert!(frame(&mut world, none, false, 1.0), "leaving");
        assert!(frame(&mut world, none, false, 1.5), "its end");
        step(&mut world, body, (VEHICLE, 0), 0);
        assert!(!frame(&mut world, none, false, 0.1), "out");
    }

    /// In a vehicle that is no passenger the anchor stored is none. An exit with a pre-delay has the
    /// vehicle for its candidate (`0x748ad3`), so it takes the camera's vehicle camera anew
    /// (`0x75a8e1`); one straight to its motion has the ground, none (`0x748ac0`), and does not. The
    /// vehicle is on another not held, which only that tell takes, and which outlasts the ship.
    #[test]
    fn an_exit_from_a_vehicle_that_is_no_passenger_tells_by_its_pre_delay() {
        let none = MoveFlags::empty();
        for (state, told) in [(4, true), (5, false)] {
            let (mut world, body, vehicle) = seat_world(&[(20, 0, 0x1, 0.0)]);
            hold(&mut world, SHIP);
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, 0, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0), "on a ship");
            world.entity_mut(vehicle).insert(on(ELSEWHERE));
            assert!(frame(&mut world, none, false, 0.1), "the ship kept");
            change(&mut world, body, 0, state, true);
            assert!(frame(&mut world, none, false, 0.1), "state {state}");
            world.resource_mut::<GuidIndex>().0.remove(&SHIP);
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                told,
                "state {state}, the ship released"
            );
        }
    }

    /// An exit to the ground in a vehicle that was a passenger tells at the change itself: the anchor
    /// stored is that vehicle, kept though it has left the carrier (`0x75a827`), and the ground is
    /// none (`0x748ac0`). So the camera holds what the vehicle is on, another not held, and the end
    /// of the exit's camera, whose anchor is none by then, tells nothing (`0x75b11f`).
    #[test]
    fn an_exit_in_a_carried_vehicle_tells_at_once() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        carrier(&mut world);
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, body, 0, SEATED, true);
        assert!(!frame(&mut world, none, false, 0.0), "carried, on land");
        serve(&mut world, vehicle, (CARRIER, 0), 0, 0, true);
        world.entity_mut(vehicle).insert(on(ELSEWHERE));
        assert!(!frame(&mut world, none, false, 0.1), "the carrier left");
        change(&mut world, body, 0, 5, true);
        assert!(frame(&mut world, none, false, 0.1), "leaving");
        assert!(frame(&mut world, none, false, 2.5), "its end");
    }

    /// An exit with a pre-delay keeps the seat's camera on (`0x75b13c`: state 4 runs on as an enter):
    /// the passenger's own steps to the motion and to the ground don't reach it (`0x74b038`,
    /// `0x74b07a`), so it answers the ship it took at the exit each frame, until the server's next
    /// change.
    #[test]
    fn an_exit_with_a_pre_delay_keeps_the_camera_until_the_next_change() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(20, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0), "seated");
        change(&mut world, body, 0, 4, true);
        assert!(frame(&mut world, none, false, 0.1), "the pre-delay");
        world.entity_mut(vehicle).remove::<TransportRider>();
        for state in [5, 0] {
            step(&mut world, body, (VEHICLE, 0), state);
            assert!(frame(&mut world, none, false, 0.5), "state {state}");
        }
        assert!(frame(&mut world, none, false, 5.0), "long out");
        world.resource_mut::<GuidIndex>().0.remove(&SHIP);
        assert!(!frame(&mut world, none, false, 0.1), "released");
        hold(&mut world, SHIP);
        assert!(frame(&mut world, none, false, 0.1), "still answered");
        change(&mut world, body, 0, SEATED, true);
        assert!(!frame(&mut world, none, false, 0.1), "the next change");
    }

    /// An exit's camera that is over is not made again while the motion still runs, however many
    /// frames that takes: 12340 makes one only at an event (`0x74ce40`'s callers). With a camera time
    /// of 0.3 s, the ship is held to the motion's end, but no longer answered.
    #[test]
    fn a_camera_that_ended_is_not_made_again() {
        let none = MoveFlags::empty();
        for released in [false, true] {
            let (mut world, body, vehicle) = seat_world(&[(13, 0, 0x81, 0.3)]);
            hold(&mut world, SHIP);
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, 0, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0), "seated");
            change(&mut world, body, 0, 5, true);
            for i in 0..20 {
                assert!(frame(&mut world, none, false, 0.05), "frame {i}");
            }
            if released {
                world.resource_mut::<GuidIndex>().0.remove(&SHIP);
                assert!(!frame(&mut world, none, false, 0.05), "released");
                hold(&mut world, SHIP);
                assert!(!frame(&mut world, none, false, 0.05), "not answered");
            }
            step(&mut world, body, (VEHICLE, 0), 0);
            assert!(!frame(&mut world, none, false, 0.05), "out");
        }
    }

    /// The end of a camera whose anchor is still stored takes the camera's vehicle camera anew, which
    /// is itself and answers none by then (`0x75b10a`-`0x75b11f`): an exit with a pre-delay in a
    /// carried vehicle, from a seat with a camera time of its own.
    #[test]
    fn a_camera_s_end_tells_none_while_its_anchor_is_stored() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(21, 0, 0x81, 0.3)]);
        hold(&mut world, SHIP);
        let carrier = carrier(&mut world);
        world.entity_mut(carrier).insert(on(SHIP));
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0), "carried on a ship");
        change(&mut world, body, 0, 4, true);
        assert!(frame(&mut world, none, false, 0.1), "leaving");
        assert!(!frame(&mut world, none, false, 0.5), "its end");
    }

    /// An exit onto a boat has no seat row (`0x74b266`), so it ends the seat's camera at the change,
    /// where one onto the ground runs for the seat's own camera time (`0x75acec`-`0x75ad0e`).
    #[test]
    fn an_exit_onto_a_boat_ends_the_camera_at_once() {
        let none = MoveFlags::empty();
        for (to, lives) in [(0, true), (LIFT, false)] {
            let (mut world, body, vehicle) = seat_world(&[(14, 0, 0x81, 1.5)]);
            hold(&mut world, SHIP);
            hold(&mut world, LIFT);
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, 0, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0), "seated");
            serve(&mut world, body, (VEHICLE, 0), 0, to, true);
            assert!(frame(&mut world, none, false, 0.1), "out, to {to:#x}");
            world.entity_mut(body).remove::<TransportRider>();
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                lives,
                "on the ground, by {to:#x}"
            );
        }
    }

    /// The root's transport is not looked up again when the passenger's own steps take it from the
    /// enter's pre-delay to its seat (`0x74afc4`, `0x74b002`): the vehicle boarding a ship meanwhile
    /// counts from the server's next change.
    #[test]
    fn sitting_down_does_not_look_the_root_s_transport_up_again() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        change(&mut world, body, 0, 1, true);
        assert!(!frame(&mut world, none, false, 0.0), "boarding, on land");
        world.entity_mut(vehicle).insert(on(SHIP));
        for state in [2, SEATED] {
            step(&mut world, body, (VEHICLE, 0), state);
            assert!(!frame(&mut world, none, false, 0.5), "state {state}");
        }
        change(&mut world, body, 1, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "the next change");
    }

    /// Far sight on a passenger makes its vehicle camera (`0x4f6f7b`), which answers by the root of
    /// its vehicle: on land, none, where its own transport is the vehicle.
    #[test]
    fn far_sight_on_a_passenger_makes_its_camera() {
        let none = MoveFlags::empty();
        let (mut world, _, _) = seat_world(&[(12, 0, 0x1, 0.0)]);
        let other = world.spawn_empty().id();
        change(&mut world, other, 0, SEATED, true);
        assert!(!frame(&mut world, none, false, 0.0), "our body");
        assert!(!frame_on(&mut world, Some(other), none, false, 0.1));
    }

    /// Our vehicle camera made while far sight is on another unit is neither the camera's own nor
    /// steps with it, so it is dropped (`0x74cf0b`-`0x74cf16`), and made anew when far sight ends
    /// (`0x5186db` -> `0x4f6f7b`), by the ship our vehicle has boarded since.
    #[test]
    fn a_camera_made_under_far_sight_is_made_anew_at_its_end() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        let other = world.spawn_empty().id();
        assert!(!frame_on(&mut world, Some(other), none, false, 0.0));
        change(&mut world, body, 0, SEATED, true);
        assert!(!frame_on(&mut world, Some(other), none, false, 0.1));
        world.entity_mut(vehicle).insert(on(SHIP));
        assert!(frame(&mut world, none, false, 0.1), "back, on a ship");
    }

    /// A target set after none makes our vehicle camera (`0x4fa781`): one made while nothing was
    /// followed was not the camera's own, so it was dropped. The ground our vehicle is on counts,
    /// not the vehicle, which is our own transport.
    #[test]
    fn a_target_after_none_makes_our_camera() {
        let none = MoveFlags::empty();
        let (mut world, body, _) = seat_world(&[(12, 0, 0x1, 0.0)]);
        world.entity_mut(body).remove::<Embodied>();
        change(&mut world, body, 0, SEATED, true);
        assert!(!frame(&mut world, none, false, 0.0), "nothing followed");
        world.entity_mut(body).insert(Embodied);
        assert!(!frame(&mut world, none, false, 0.1), "our body");
    }

    /// Our vehicle becoming a passenger itself hangs its camera on ours without a tell (`0x75a720`):
    /// our next change has the anchor stored already and does not tell the lift its carrier is on,
    /// not held. Once its exit's camera is over, no camera has it as its anchor any more
    /// (`0x759a60`), and our change tells again.
    #[test]
    fn a_vehicle_boarding_another_becomes_our_camera_s_anchor() {
        let none = MoveFlags::empty();
        for left in [false, true] {
            let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
            hold(&mut world, SHIP);
            let carrier = carrier(&mut world);
            world.entity_mut(carrier).insert(on(LIFT));
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, 0, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0), "on a ship");
            serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
            assert!(frame(&mut world, none, false, 0.1), "the ship kept");
            if left {
                serve(&mut world, vehicle, (CARRIER, 0), 5, 0, true);
                assert!(frame(&mut world, none, false, 0.1), "it leaves");
                step(&mut world, vehicle, (CARRIER, 0), 0);
                assert!(frame(&mut world, none, false, 2.5), "its end");
                world.entity_mut(vehicle).insert(on(LIFT));
            }
            change(&mut world, body, 1, SEATED, true);
            assert!(frame(&mut world, none, false, 0.1), "our change");
            world.resource_mut::<GuidIndex>().0.remove(&SHIP);
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                left,
                "the ship released, left {left}"
            );
        }
    }

    /// A change tells its vehicle camera's answer as it is (`0x75a8e1` -> `0x604b90` ->
    /// `0x604a70`), where each frame takes only an object held (`0x6009a2`): the vehicle we sit in
    /// moves onto a lift not held, our change of seat holds the lift, and the release of the ship
    /// it was on then clears nothing (`0x744d20`).
    #[test]
    fn a_change_tells_an_answer_not_held() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        world.entity_mut(vehicle).insert(on(SHIP));
        change(&mut world, body, 0, SEATED, true);
        assert!(frame(&mut world, none, false, 0.0), "on a ship");
        world.entity_mut(vehicle).insert(on(LIFT));
        assert!(frame(&mut world, none, false, 0.1), "the ship kept");
        change(&mut world, body, 1, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "the lift, told");
        world.resource_mut::<GuidIndex>().0.remove(&SHIP);
        assert!(
            frame(&mut world, none, false, 0.1),
            "the ship's release clears nothing"
        );
    }

    /// The camera keeps its view for a flyer and on any transport, a vehicle included, by the unit
    /// it follows (`0x606871`, `0x71b810`).
    #[test]
    fn a_followed_unit_keeps_the_view_when_it_flies_or_rides_a_transport() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.spawn((Embodied, SelfPlayer));
        let other = world.spawn_empty().id();
        for guid in [SHIP, LIFT, VEHICLE] {
            hold(&mut world, guid);
        }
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
        world.insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test());
        for remote in [None, Some(me)] {
            assert!(ask(&mut world, remote, false).moved);
        }
    }

    /// The height and the water over it are the followed unit's own, ours and one looked through
    /// alike, and not those of a seat's camera point. An object that is no unit has its model's height
    /// at its scale (`0x604a2c`), and no collision height.
    #[test]
    fn a_followed_unit_brings_its_own_height_and_water() {
        use crate::units::entities::CollisionHeight;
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
        // On a pier over the lake, or flying there, the unit is in no liquid: it counts to 0.01 yd
        // under the feet (`0x7a093d`), for our own body and for another's.
        for (feet, wet) in [(5.005, true), (5.02, false), (25.0, false)] {
            let mut place = world.get_mut::<Transform>(other).unwrap();
            place.translation.y = feet;
            let got = world
                .run_system_once(move |unit: FollowedUnit| {
                    let theirs = ViewSubject {
                        remote: Some(RemoteView {
                            entity: other,
                            feet: Vec3::ZERO,
                            facing: 0.0,
                        }),
                        ..default()
                    };
                    let ours = unit.water(&ViewSubject::default(), Vec3::Y * feet);
                    [ours, unit.water(&theirs, Vec3::ZERO)].map(|w| w.is_some())
                })
                .unwrap();
            assert_eq!(got, [wet; 2], "feet at {feet}");
        }
        world.get_mut::<Transform>(other).unwrap().translation.y = 2.0;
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
    /// passenger, ours or one under far sight: with the vehicle on the ground, on a ship, in the seat
    /// of a vehicle on the ground and in that of one on a ship.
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
        hold(&mut world, SHIP);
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
                // The unit's own transport is the vehicle until the exit begins.
                world.entity_mut(unit).insert(on(VEHICLE));
                change(&mut world, unit, seat, state, false);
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
                // Whichever of them the camera follows, and wherever the exit leads. Looking
                // through the vehicle itself, by what that is on: our camera answers by us, or by
                // the vehicle we control, which is on what it is on (`0x604bf0`-`0x604c2e`).
                for followed in [None, Some(body), Some(vehicle), Some(other)] {
                    let want = if followed == Some(vehicle) {
                        under.is_some()
                    } else {
                        want
                    };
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
        change(&mut world, body, CONTROL, SEATED, false);
        for (seat, on_ship, want) in [
            (ROOT[0], false, false),
            (ROOT[0], true, true),
            (PLAIN, false, true),
        ] {
            serve(&mut world, vehicle, (CARRIER, seat), SEATED, 0, false);
            let mut under = world.entity_mut(carrier);
            if on_ship {
                under.insert(on(SHIP));
            } else {
                under.remove::<TransportRider>();
            }
            assert_eq!(keeps(&mut world, None, none), want, "{seat}, {on_ship}");
        }
        // Once the exit is over, our own transport.
        world
            .entity_mut(body)
            .remove::<(Passenger, TransportRider)>();
        assert!(!keeps(&mut world, None, none));
        assert!(keeps(&mut world, None, aboard));
    }

    /// A catalog of one vehicle, id 5, with the seats `(id, flags, flagsB, camera exit time)` in
    /// its slots, whose longest exit is 2 s, after a pre-delay for the ids from 20 on; and a world
    /// with it, our body and `VEHICLE` held.
    fn seat_world(seats: &[(u32, u32, u32, f32)]) -> (World, Entity, Entity) {
        use benilla_formats::{VehicleCatalog, VehicleRec};
        let mut catalog = VehicleCatalog::default();
        let mut seat_ids = [0; 8];
        for (slot, &(id, flags, flags_b, camera_exit)) in seats.iter().enumerate() {
            let seat = VehicleSeatRec {
                id,
                flags,
                flags_b,
                exit_pre_delay: if id >= 20 { 0.4 } else { 0.0 },
                exit_max_duration: 2.0,
                camera_exiting_duration: camera_exit,
                ..default()
            };
            catalog.seats.insert(id, seat);
            seat_ids[slot] = id;
        }
        catalog.vehicles.insert(
            5,
            VehicleRec {
                seat_ids,
                ..default()
            },
        );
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
        world.resource_mut::<GuidIndex>().0.insert(VEHICLE, vehicle);
        (world, body, vehicle)
    }

    /// The server's change of `unit`'s seat: to `state` on `VEHICLE`'s `slot`, off to the ground for
    /// an exit, with the server move's cue or without.
    fn change(world: &mut World, unit: Entity, slot: u8, state: u8, cue: bool) {
        serve(world, unit, (VEHICLE, slot), state, 0, cue);
    }

    /// The server's change of `unit`'s seat on any vehicle, whose exit leads `to` a transport or, for
    /// 0, the ground. The new transport is stored after it (`0x6ec50c`).
    fn serve(
        world: &mut World,
        unit: Entity,
        (vehicle, slot): (u64, u8),
        state: u8,
        to: u64,
        cue: bool,
    ) {
        let from = world.get::<TransportRider>(unit);
        let from = from.map_or(0, |r| r.transport_guid);
        let to = if matches!(state, 1..=SEATED) {
            vehicle
        } else {
            to
        };
        let change = SeatChange {
            turn: 0,
            state,
            vehicle,
            // An exit onto a boat has no seat row (`0x74b266`).
            row: (to == 0 || to == vehicle).then_some((5, slot)),
            allowed: cue,
            from,
            to,
        };
        change.put(world, unit);
        step(world, unit, (vehicle, slot), state);
        let mut e = world.entity_mut(unit);
        if to == 0 {
            e.remove::<TransportRider>();
        } else {
            e.insert(on(to));
        }
    }

    /// The passenger's own step to `state`, by its frame update.
    fn step(world: &mut World, unit: Entity, (vehicle, seat): (u64, u8), state: u8) {
        let mut e = world.entity_mut(unit);
        if state == 0 {
            e.remove::<Passenger>();
        } else {
            e.insert(Passenger {
                vehicle,
                seat,
                state,
            });
        }
    }

    /// `CARRIER`, a vehicle held.
    fn carrier(world: &mut World) -> Entity {
        let carrier = hold(world, CARRIER);
        world.entity_mut(carrier).insert(Vehicle {
            id: 5,
            raw_facing: 0.0,
        });
        carrier
    }

    /// Once the exit is over, the camera holds the last answer of the seat's camera, until it is
    /// told again: here by the body put somewhere else (`0x741625`), or by its own change of
    /// transport (`0x6ec78c`). The seat is one whose vehicle's ship counts (`flagsB & 0x1`).
    #[test]
    fn after_an_exit_the_camera_holds_its_last_answer_until_it_is_told() {
        let none = MoveFlags::empty();
        for teleport in [true, false] {
            let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0)]);
            hold(&mut world, SHIP);
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, 0, SEATED, true);
            assert!(
                frame(&mut world, none, false, 0.0),
                "seated, the vehicle on a ship"
            );
            // The exit's motion, under the server's cue: the seat's camera runs for its longest
            // exit, 2 s, longer than the motion.
            change(&mut world, body, 0, 5, true);
            assert!(frame(&mut world, none, false, 0.1), "leaving");
            assert!(frame(&mut world, none, false, 0.9), "leaving");
            // On the ground, its frame update ends the motion; the seat's camera runs on to its end.
            step(&mut world, body, (VEHICLE, 0), 0);
            for _ in 0..3 {
                assert!(frame(&mut world, none, false, 0.5), "the last answer, held");
            }
            if teleport {
                assert!(!frame(&mut world, none, true, 0.1), "put somewhere else");
            } else {
                // The ship gone, the deck alone keeps it.
                world.resource_mut::<GuidIndex>().0.remove(&SHIP);
                assert!(
                    frame(&mut world, move_flags::ON_TRANSPORT, false, 0.1),
                    "a deck"
                );
                assert!(!frame(&mut world, none, false, 0.1), "off the deck");
            }
            assert!(!frame(&mut world, none, false, 0.1));
        }
    }

    /// A seat's own camera time for the exit (`flagsB & 0x80`) is the seat camera's life: one that
    /// ends before the motion leaves the camera nothing to hold when the passenger is out, where
    /// one that outlasts it does, like the seat's longest exit.
    #[test]
    fn a_seat_s_own_camera_exit_time_decides_what_the_camera_holds() {
        let none = MoveFlags::empty();
        let seats = [(12, 0, 0x1, 0.0), (13, 0, 0x81, 0.3), (14, 0, 0x81, 1.5)];
        for (slot, want) in [(0, true), (1, false), (2, true)] {
            let (mut world, body, vehicle) = seat_world(&seats);
            hold(&mut world, SHIP);
            world.entity_mut(vehicle).insert(on(SHIP));
            change(&mut world, body, slot, SEATED, true);
            assert!(frame(&mut world, none, false, 0.0));
            change(&mut world, body, slot, 5, true);
            assert!(frame(&mut world, none, false, 0.5), "slot {slot}, leaving");
            assert!(frame(&mut world, none, false, 0.5), "slot {slot}, leaving");
            step(&mut world, body, (VEHICLE, slot), 0);
            assert_eq!(
                frame(&mut world, none, false, 0.1),
                want,
                "slot {slot}, out"
            );
            assert_eq!(
                frame(&mut world, none, false, 1.0),
                want,
                "slot {slot}, later"
            );
        }
    }

    /// Where the root of the vehicles counts, its transport is taken at the passenger's change and
    /// kept (`0x75a930` -> `[vcam+0xc0]`): the carrier boarding a ship later changes nothing until
    /// the next change.
    #[test]
    fn the_root_s_transport_is_taken_at_the_change() {
        let none = MoveFlags::empty();
        let (mut world, body, vehicle) = seat_world(&[(12, 0, 0x1, 0.0), (13, 0, 0x1, 0.0)]);
        hold(&mut world, SHIP);
        let carrier = carrier(&mut world);
        serve(&mut world, vehicle, (CARRIER, 0), SEATED, 0, true);
        change(&mut world, body, 0, SEATED, true);
        assert!(
            !frame(&mut world, none, false, 0.0),
            "the carrier on the ground"
        );
        world.entity_mut(carrier).insert(on(SHIP));
        assert!(!frame(&mut world, none, false, 0.1), "taken at the change");
        change(&mut world, body, 1, SEATED, true);
        assert!(frame(&mut world, none, false, 0.1), "the next change");
    }

    /// The life of a seat's camera after its passenger's change (`0x75aac0`).
    #[test]
    fn a_seat_camera_lives_by_its_change() {
        let row = |flags_b, pre_delay, longest, camera: (f32, f32)| VehicleSeatRec {
            flags_b,
            exit_pre_delay: pre_delay,
            exit_max_duration: longest,
            camera_exiting_delay: camera.0,
            camera_exiting_duration: camera.1,
            ..default()
        };
        let plain = row(0, 0.0, 2.0, (0.0, 0.0));
        let own = row(0x80, 0.0, 2.0, (0.0, 0.3));
        for (seat, state, allowed, want) in [
            (Some(&plain), 1, false, CamLife::Lives),
            (Some(&plain), SEATED, true, CamLife::Lives),
            // The motion under the server's cue, for the longest exit held to 0.5 to 3 s.
            (Some(&plain), 5, true, CamLife::Ends(2.0)),
            (
                Some(&row(0, 0.0, 9.0, (0.0, 0.0))),
                5,
                true,
                CamLife::Ends(3.0),
            ),
            (
                Some(&row(0, 0.0, 0.1, (0.0, 0.0))),
                5,
                true,
                CamLife::Ends(0.5),
            ),
            (None, 5, true, CamLife::Ends(0.5)),
            // Without it, over at once; a pre-delay keeps it.
            (Some(&plain), 5, false, CamLife::Ends(0.0)),
            (
                Some(&row(0, 0.4, 2.0, (0.0, 0.0))),
                4,
                false,
                CamLife::Lives,
            ),
            (Some(&row(0, 0.4, 2.0, (0.0, 0.0))), 4, true, CamLife::Lives),
            // To the ground it ends with the change, but for a seat's own camera time.
            (Some(&plain), 0, true, CamLife::Gone),
            (Some(&plain), 0, false, CamLife::Gone),
            (Some(&own), 5, true, CamLife::Ends(0.3)),
            (Some(&own), 0, true, CamLife::Ends(0.3)),
            (Some(&own), 0, false, CamLife::Gone),
            (
                Some(&row(0x80, 0.0, 2.0, (0.0, 0.0))),
                0,
                true,
                CamLife::Gone,
            ),
            (
                Some(&row(0x80, 0.0, 2.0, (0.2, 0.3))),
                5,
                true,
                CamLife::Lives,
            ),
            (
                Some(&row(0x80, 0.4, 2.0, (0.0, 0.3))),
                4,
                true,
                CamLife::Ends(0.3),
            ),
        ] {
            assert_eq!(
                cam_life(seat, state, allowed),
                want,
                "{seat:?} {state} {allowed}"
            );
        }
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
        let me = world.spawn(SelfPlayer).id();
        change(&mut world, me, 0, SEATED, false);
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
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)))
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
            let height =
                crate::units::entities::CollisionHeight(if stood < 1.0 { 1.2144 } else { 2.031 });
            let rider = (net(EntityKind::Player, 1.0), own, height, store(0));
            let me = world.spawn((rider, Embodied)).id();
            near(pivot(&mut world, None, false, false), stood);

            // Mounted, but not until the mount's model is there; the ceiling rides the mount.
            world.entity_mut(child).remove::<CameraPivot>();
            let tall = crate::units::entities::CollisionHeight(4.0);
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
            crate::units::entities::CollisionHeight(2.031),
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
        let small = crate::units::entities::CollisionHeight(1.2144);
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
            crate::units::entities::CollisionHeight(2.0),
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
        let high = crate::units::entities::CollisionHeight(6.0);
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
