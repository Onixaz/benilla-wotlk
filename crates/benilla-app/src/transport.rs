//! Transports, whose cycle the client computes. The server never streams a transport's position,
//! only an anchor: the movement block's `UPDATE_FLAG_TRANSPORT` u32, its path-progress ms at
//! create, re-sent on every re-create.
//!
//! - Type 15 (`MO_TRANSPORT`, boats and zeppelins): a timetable from `TaxiPathNode.dbc` and the
//!   template's `(taxiPathId, moveSpeed, accelRate)` ([`benilla_formats::TransportTimetable`]),
//!   sampled at `(anchor + elapsed) % period`.
//! - Type 11 (`TRANSPORT`, elevators and trams): the `TransportAnimation.dbc` keyframe path keyed
//!   by template entry, at `spawn + R(parent)·lerp(keyframes, (anchor + elapsed) % period)`
//!   ([`benilla_formats::elevator_sample`], `0x70daa0`), turned by its `TransportRotation.dbc`
//!   keys where it has two or more ([`benilla_formats::elevator_rotation`], `0x70dc10`). One with
//!   a non-zero `GAMEOBJECT_LEVEL` does not loop: it runs to a stop its GO state picks and holds
//!   there ([`benilla_formats::LiftStops`], `0x710640`), as the Ring of Valor's elevators do.
//!
//! This module only moves the streamed GameObject; riding keys on [`Transport`], not the drive.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use avian3d::prelude::{Position, RigidBody, Rotation};
use benilla_formats::{
    elevator_period_ms, elevator_rotation, elevator_sample, load_elevator_paths,
    load_rotation_paths, load_taxi_path_nodes, load_transport_physics, ElevatorKeyframe,
    ElevatorPaths, LiftStops, RotationKey, RotationPaths, TaxiPathNodes, TransportPhysics,
    TransportPhysicsTable, TransportSample, TransportTimetable,
};
// The collider AABB and collider-tree refresh, run a second time each frame in the chain below.
use benilla_protocol::{TransportPose, TransportTime};
use benilla_world::collision::refit_changed_collider_aabbs;
use bevy::prelude::*;

use crate::go_templates::GameObjectTemplates;
use crate::net::{Guid, ObjectStore};

mod car_sequence;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_world::ride_frame::RideFrame;
use benilla_world::vis_chain::VisChainOnly;
use benilla_world::world_map::CurrentMap;
pub(crate) use car_sequence::CarSequence;

pub(crate) struct TransportPlugin;

impl Plugin for TransportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Timetables>()
            // After `AssetSet::Open`, whose Commands insert `WorldAssets`; unordered, this finds
            // none and silently does nothing.
            .add_systems(
                Startup,
                setup_taxi_nodes.after(benilla_assets::AssetSet::Open),
            )
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                // In the movement idle ahead of our control, so the deck is posed before the mover
                // reads the world. avian refreshes collider AABBs in `FixedPostUpdate`, before
                // `Update`, so without this second refit the mover's casts see the deck's
                // previous-frame box, above its rider after one long frame. It writes no tick
                // resource, and it visits only the decks: `FixedPostUpdate` keeps every other
                // collider's box current.
                (
                    arm_transports,
                    stamp_transport_hulls,
                    follow_lift_states,
                    reseek_ridden_transport_at_worldport,
                    tick_transports,
                    drive_ship_props,
                    car_sequence::drive_car_sequences,
                    watch_ridden_transport_map,
                    move_world_object_defs,
                    refit_changed_collider_aabbs::<With<Transport>>,
                    compose_riders,
                    compose_deck_passengers,
                    ground_deck_riders,
                )
                    .chain()
                    // The movement idle moves the transports (`0x6f14ae`), ahead of our control.
                    .before(benilla_world::schedule::WorldStage::Input),
            )
            // The ride frame last, after `PlayerControlSet` decides what we stand on; its
            // consumers, the particle and ribbon sims, run in `PostUpdate`.
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                stamp_ride_frames.after(crate::player::PlayerControlSet),
            );
    }
}

/// The create-block anchor: the server's path-progress ms and the local instant it arrived,
/// inserted on every create that carries `UPDATE_FLAG_TRANSPORT`.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct TransportAnchor {
    pub(crate) progress_ms: u32,
    pub(crate) at: Instant,
}

impl TransportAnchor {
    /// The transport's clock now: the anchor plus the ms since it landed, wrapping as the
    /// reference's unsigned ms do (`0x711f20`).
    fn clock_ms(&self) -> u32 {
        self.progress_ms
            .wrapping_add(self.at.elapsed().as_millis() as u32)
    }
}

/// A pending type-11 lift, captured off the create block: its keyframe path is keyed by the
/// template entry, which `OBJECT_FIELD_ENTRY` carries, so no template query is needed.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct ElevatorSeed {
    /// `gameobject_template` entry, `TransportAnimation.dbc`'s `TransportID` key.
    pub(crate) entry: u32,
    /// Spawn position (raw WoW coords), from the movement block: no descriptor field holds it.
    pub(crate) base_pos: [f32; 3],
    /// Spawn facing (WoW radians), the car's heading when it has no rotation of its own.
    pub(crate) yaw: f32,
    /// The movement block's own rotation, the car's orientation under two `TransportRotation`
    /// keys (`0x70dc10`); `None` draws the facing.
    pub(crate) quat: Option<[f32; 4]>,
    /// `GAMEOBJECT_PARENTROTATION`, the basis its keyframe offsets and rotation keys turn by.
    pub(crate) parent: [f32; 4],
}

/// A ticking transport, armed by [`arm_transports`].
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct Transport {
    drive: Drive,
    /// Last frame's `moving`, for the dock and depart log lines.
    was_moving: bool,
}

/// 12340's movement global for the transport block's times (`0x74b330`, `+0x130`..`+0x138`), one
/// kept across worlds. Every movement report is filled from it (`0x987140`).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct TransportClock {
    now: u32,
    previous: u32,
    /// The next report also carries `previous` (`+0x134`).
    second: bool,
    /// The transport of our mover's last report, `0` for none.
    rides: u64,
    /// Each transport's path clock as its last update computed it (`[transport+0x3c]`).
    decks: HashMap<u64, u32>,
}

impl TransportClock {
    /// `0x6e8f70`.
    fn set(&mut self, now: u32) {
        self.previous = std::mem::replace(&mut self.now, now);
    }

    /// The transport `guid` updated to `ms`: the global follows the one our mover rides
    /// (`0x71355a`, `0x71348b`).
    pub(crate) fn transport_updated(&mut self, guid: u64, ms: u32) {
        self.decks.insert(guid, ms);
        if guid == self.rides {
            self.set(ms);
        }
    }

    /// Our mover is on `guid`, `0` for none. Boarding takes that transport's clock (`0x711b3b`),
    /// and only a change from one transport to another asks for the second time, when the two
    /// differ (`0x6ec727`-`0x6ec754`: the test is of the old guid). A vehicle has no path clock,
    /// so the last value stays.
    pub(crate) fn ride(&mut self, guid: u64) {
        if guid == self.rides {
            return;
        }
        if let Some(&ms) = self.decks.get(&guid) {
            self.set(ms);
        }
        if self.rides != 0 && guid != 0 {
            self.second = self.now != self.previous;
        }
        self.rides = guid;
    }

    /// The next mover's transport is taken as it stands, with no second time (`0x6ee870`).
    pub(crate) fn hand_over(&mut self) {
        self.rides = 0;
    }

    /// A report's transport block filled: the first one filled takes the second time.
    pub(crate) fn fill(&mut self, pose: Option<TransportPose>) -> Option<TransportPose> {
        pose.map(|mut pose| {
            let second = std::mem::take(&mut self.second);
            pose.time = TransportTime {
                now: self.now,
                previous: second.then_some(self.previous),
            };
            pose
        })
    }

    /// [`Self::fill`] for a report of our mover, which is on `pose`'s transport.
    pub(crate) fn fill_mover(&mut self, pose: Option<TransportPose>) -> Option<TransportPose> {
        self.ride(pose.map_or(0, |p| p.guid));
        self.fill(pose)
    }
}

/// A transport's hull volume, the root WMO's `MCVP` planes in WoW model axes, stamped once its
/// visual lands: while a passenger's deck-local position is inside it, leaving the deck (a fall, a
/// take-off, a swim) keeps them aboard (`0x6ec7b0` refuses the clear through `0x74b5e0`).
/// `planes: None` is a transport whose hull is not read (an M2 car), which keeps the old rule.
#[derive(Component, Clone, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct TransportHull {
    planes: Option<Arc<[[f32; 4]]>>,
}

impl TransportHull {
    /// A hull of these planes, or an unread one (`None`), for the ride tests.
    #[cfg(test)]
    pub(crate) fn of(planes: Option<Vec<[f32; 4]>>) -> Self {
        Self {
            planes: planes.map(Arc::from),
        }
    }

    /// Whether a deck-local point (WoW model axes) is inside the hull: outside when any plane
    /// gives `n·p + d > 0`, and a WMO with no planes holds everything, as `0x7aea10` reads.
    /// `None` when the hull is unknown.
    pub(crate) fn contains(&self, p: [f32; 3]) -> Option<bool> {
        let planes = self.planes.as_ref()?;
        Some(
            planes
                .iter()
                .all(|n| n[0] * p[0] + n[1] * p[1] + n[2] * p[2] + n[3] <= 0.0),
        )
    }
}

/// Stamp [`TransportHull`] on each armed transport whose visual has landed.
#[allow(clippy::type_complexity)] // one visit-once filter
fn stamp_transport_hulls(
    mut commands: Commands,
    gameobjects: Option<Res<crate::entities::GameObjects>>,
    wmos: Res<Assets<benilla_assets::WmoModel>>,
    pending: Query<
        (Entity, &crate::net::NetEntity),
        (
            With<Transport>,
            With<crate::entities::VisualAttached>,
            Without<TransportHull>,
        ),
    >,
) {
    let Some(gameobjects) = gameobjects else {
        return;
    };
    for (entity, net) in &pending {
        let planes = net
            .display_id
            .and_then(|d| gameobjects.wmo(d, &wmos))
            .map(|w| Arc::from(w.convex_volume.as_slice()));
        commands.entity(entity).insert(TransportHull { planes });
    }
}

/// The two cycle evaluators; consumers key on [`Transport`], never on the drive.
enum Drive {
    /// Type 15: the client-computed taxi-path timetable, rocked by its `TransportPhysics` row.
    Taxi(Arc<TransportTimetable>, Option<TransportPhysics>),
    /// Type 11: the authored `TransportAnimation` keyframe path.
    Lift(Lift),
}

/// No map field: vmangos sends a player the map's whole transport set on entry
/// (`Map::SendInitTransports`, `Map.cpp:1719`), so a lift is always on the viewer's map. At login
/// `CurrentMap` is still the startup seed when lifts arm, so a stamped map would hide them.
struct Lift {
    frames: Arc<Vec<ElevatorKeyframe>>,
    /// Its `TransportRotation` keys; empty for a car without.
    rotations: Arc<Vec<RotationKey>>,
    period_ms: u32,
    base_pos: [f32; 3],
    /// `GAMEOBJECT_PARENTROTATION`.
    parent: [f32; 4],
    /// Its own rotation, drawn under two rotation keys; `None` draws `yaw`.
    own: Option<[f32; 4]>,
    /// The wire orientation (WoW radians).
    yaw: f32,
    /// The stop clock of a car with a non-zero `GAMEOBJECT_LEVEL`; `None` loops the path.
    stops: Option<LiftStops>,
    /// The GO state the car shows, `GAMEOBJECT_BYTES_1` byte 0 as last followed (`[GO+0x204]`'s
    /// role): the old side of the next state edge.
    state: u32,
}

impl Transport {
    /// A lift that never moves, for tests outside this module that need a transport to exist.
    #[cfg(test)]
    pub(crate) fn parked() -> Self {
        Self {
            drive: Drive::Lift(tests::parked_lift()),
            was_moving: false,
        }
    }

    /// A lift on its way up, a yard a second.
    #[cfg(test)]
    pub(crate) fn rising() -> Self {
        Self {
            drive: Drive::Lift(tests::rising_lift()),
            was_moving: false,
        }
    }

    /// Which drive is underneath, for the instruments only (`WOW_LIFT_CENSUS`).
    pub(crate) fn drive_label(&self) -> &'static str {
        match &self.drive {
            Drive::Taxi(..) => "taxi",
            Drive::Lift(_) => "lift",
        }
    }

    pub(crate) fn period_ms(&self) -> u32 {
        match &self.drive {
            Drive::Taxi(t, _) => t.period_ms,
            Drive::Lift(l) => l.period_ms,
        }
    }

    /// The live cycle position for an anchor, shared by the tick and the rider math: the clock
    /// modulo the period, or a stoppable lift's path time under its GO state (`0x710640`).
    pub(crate) fn cycle_ms(&self, anchor: &TransportAnchor) -> u32 {
        if let Drive::Lift(Lift {
            stops: Some(stops),
            state,
            ..
        }) = &self.drive
        {
            return stops.sequence_ms(*state, anchor.clock_ms());
        }
        let progress = u64::from(anchor.progress_ms) + anchor.at.elapsed().as_millis() as u64;
        (progress % u64::from(self.period_ms().max(1))) as u32
    }

    /// [`Self::cycle_ms`] for the frame's pose: a stoppable lift also ends a turn that has run
    /// out (`0x7106d0`).
    fn step_cycle_ms(&mut self, anchor: &TransportAnchor) -> u32 {
        if let Drive::Lift(Lift {
            stops: Some(stops),
            state,
            ..
        }) = &mut self.drive
        {
            return stops.settle(*state, anchor.clock_ms());
        }
        self.cycle_ms(anchor)
    }

    /// The GO state moved: a stoppable lift takes the edge at the clock's now, against the state
    /// it last showed, and only a real change (`0x711050` -> `0x710820`).
    fn follow_state(&mut self, new: u32, anchor: &TransportAnchor) {
        let Drive::Lift(lift) = &mut self.drive else {
            return;
        };
        let old = std::mem::replace(&mut lift.state, new);
        if old == new {
            return;
        }
        if let Some(stops) = &mut lift.stops {
            stops.state_changed(old, new, anchor.clock_ms());
        }
    }

    /// Re-anchor the clock to the head of `map_id`'s leg unless the cycle is already on that map;
    /// returns the sample and the cycle instant it moved to, if it moved (the only sound test, as
    /// `progress_ms` is uptime-scale until a seek). `None` when no leg is on that map.
    pub(crate) fn reseek_to_map(
        &self,
        anchor: &mut TransportAnchor,
        map_id: u32,
    ) -> Option<(TransportSample, Option<u32>)> {
        let Drive::Taxi(t, _) = &self.drive else {
            return None;
        };
        let cycle = self.cycle_ms(anchor);
        // Already there: seeking would rewind to the leg's head and jerk the deck backwards.
        let here = self.sample(cycle, map_id);
        if here.map == map_id {
            return Some((here, None));
        }
        let target = t.first_cycle_on_map(cycle, map_id)?;
        anchor.progress_ms = target;
        anchor.at = Instant::now();
        Some((self.sample(target, map_id), Some(target)))
    }

    /// Whether any leg of the cycle lies on `map_id`, the cross-map worldport's spare predicate. A
    /// lift answers no: the server re-sends the destination's transports on arrival
    /// (`SendInitTransports`), so a lift despawns and streams back like any object.
    pub(crate) fn touches_map(&self, map_id: u32) -> bool {
        match &self.drive {
            Drive::Taxi(t, _) => t.touches_map(map_id),
            Drive::Lift(_) => false,
        }
    }

    /// The sample at `cycle_ms`. `here` is the viewer's map: a taxi ignores it (its timetable
    /// knows each leg's map), a lift reports it, as a type-11 exists only on the viewer's map.
    fn sample(&self, cycle_ms: u32, here: u32) -> TransportSample {
        match &self.drive {
            Drive::Taxi(t, None) => t.sample(cycle_ms),
            Drive::Taxi(t, Some(physics)) => t.sample_rocked(cycle_ms, physics),
            Drive::Lift(l) => {
                let (pos, moving) = elevator_sample(&l.frames, l.base_pos, l.parent, cycle_ms);
                // A stopped car sits on a keyframe span that moves; its clock knows it rests.
                let moving = moving && l.stops.is_none_or(|s| s.moving(cycle_ms));
                let rotation =
                    elevator_rotation(&l.rotations, l.period_ms, l.parent, cycle_ms).or(l.own);
                TransportSample {
                    map: here,
                    pos,
                    heading: l.yaw,
                    rotation,
                    moving,
                    // A lift's props keep their own arm; only a ship path hands one out.
                    sequence: benilla_formats::SHIP_STAND,
                }
            }
        }
    }

    /// The ship state a boat hands its props this frame (`0x7134a0`), `None` for a lift or a boat
    /// on another map's leg, where the reference returns before setting it.
    pub(crate) fn ship_sequence(&self, anchor: &TransportAnchor, here: u32) -> Option<u16> {
        let Drive::Taxi(t, _) = &self.drive else {
            return None;
        };
        let sample = t.sample(self.cycle_ms(anchor));
        (sample.map == here).then_some(sample.sequence)
    }

    /// The sequence a type-11 car's model plays at the cycle's span (`0x70daa0`), `None` for a
    /// boat or a path of one keyframe.
    pub(crate) fn car_sequence(&self, anchor: &TransportAnchor) -> Option<u16> {
        let Drive::Lift(lift) = &self.drive else {
            return None;
        };
        benilla_formats::elevator_sequence(&lift.frames, self.cycle_ms(anchor))
    }

    /// The reference's ship-path leg the cycle is on, for a type 15 (`0x7f82b0`); a lift has none.
    pub(crate) fn ship_leg_at(&self, anchor: &TransportAnchor) -> Option<u32> {
        match &self.drive {
            Drive::Taxi(t, _) => Some(t.ship_leg(self.cycle_ms(anchor))),
            Drive::Lift(_) => None,
        }
    }

    /// The live sample for an anchor, the pose the tick writes this frame; for instruments.
    pub(crate) fn sample_at(&self, anchor: &TransportAnchor, here: u32) -> TransportSample {
        self.sample(self.cycle_ms(anchor), here)
    }
}

/// `TaxiPathNode.dbc` with the timetables built from it, keyed by `(taxiPathId, server period)`
/// (`None` is a failed build, not retried), and the `TransportAnimation.dbc` lift keyframes.
#[derive(Resource, Default)]
struct Timetables {
    nodes: Option<TaxiPathNodes>,
    built: HashMap<(u32, u32), Option<Arc<TransportTimetable>>>,
    elevators: Option<ElevatorPaths>,
    lifts: HashMap<u32, Arc<Vec<ElevatorKeyframe>>>,
    /// `TransportPhysics.dbc`; without it every ship sails level.
    physics: Option<TransportPhysicsTable>,
    /// `TransportRotation.dbc`; without it every car keeps its own rotation.
    rotations: Option<RotationPaths>,
    turns: HashMap<u32, Arc<Vec<RotationKey>>>,
}

fn setup_taxi_nodes(mut timetables: ResMut<Timetables>, world_assets: Option<Res<WorldAssets>>) {
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match load_taxi_path_nodes(&mut chain) {
        Ok(nodes) => {
            info!("taxi path nodes: {} paths", nodes.len());
            timetables.nodes = Some(nodes);
        }
        // Without taxi data boats stay at their create pose.
        Err(e) => warn!("taxi path nodes unavailable, transports stay put: {e:#}"),
    }
    match load_elevator_paths(&mut chain) {
        Ok(paths) => {
            info!("transport animations: {} lift paths", paths.len());
            timetables.elevators = Some(paths);
        }
        // Without keyframes cars stay at their spawn point.
        Err(e) => warn!("TransportAnimation unavailable, lifts stay put: {e:#}"),
    }
    match load_transport_physics(&mut chain) {
        Ok(physics) => {
            info!("transport physics: {} rows", physics.len());
            timetables.physics = Some(physics);
        }
        Err(e) => warn!("TransportPhysics unavailable, ships sail level: {e:#}"),
    }
    match load_rotation_paths(&mut chain) {
        Ok(rotations) => {
            info!("transport rotations: {} turning cars", rotations.len());
            timetables.rotations = Some(rotations);
        }
        Err(e) => warn!("TransportRotation unavailable, cars keep their spawn rotation: {e:#}"),
    }
}

/// Arm anchored GameObjects: a boat once its template's taxi tuple lands, a lift
/// ([`ElevatorSeed`]) once the keyframe catalog is open. The lift arm reads no world state: at
/// login it runs a stage before `player::wire_in` writes `CurrentMap`.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn arm_transports(
    mut commands: Commands,
    mut timetables: ResMut<Timetables>,
    templates: Res<GameObjectTemplates>,
    // A re-created lift is already armed but carries a fresh seed, so it re-enters to consume it.
    pending: Query<
        (
            Entity,
            &Guid,
            &TransportAnchor,
            Option<&ElevatorSeed>,
            Option<&ObjectStore>,
        ),
        Or<(Without<Transport>, With<ElevatorSeed>)>,
    >,
) {
    if pending.is_empty() {
        return;
    }
    for (entity, guid, anchor, seed, store) in &pending {
        // The lift arm.
        if let Some(seed) = seed {
            let Timetables {
                elevators,
                lifts,
                rotations,
                turns,
                ..
            } = &mut *timetables;
            let Some(paths) = elevators.as_ref() else {
                continue; // no client data: stays frozen
            };
            let Some(frames) = paths.entry(seed.entry) else {
                // No authored path: park it at its spawn pose, as the reference does. The anchor
                // goes too, so it leaves this query, and it is unhidden (anchored creates spawn
                // `Hidden` until their first ticked pose).
                warn!(
                    "transport: no TransportAnimation path for entry {} (guid {:#x}) — parked",
                    seed.entry, guid.0
                );
                commands
                    .entity(entity)
                    .remove::<(ElevatorSeed, TransportAnchor)>()
                    .insert(Visibility::default())
                    // Inserting `Visibility` re-adds the sweep row a net root sheds at spawn.
                    .vis_chain_only();
                continue;
            };
            let frames = lifts
                .entry(seed.entry)
                .or_insert_with(|| Arc::new(frames.to_vec()))
                .clone();
            let period_ms = elevator_period_ms(&frames);
            let keys = turns
                .entry(seed.entry)
                .or_insert_with(|| {
                    Arc::new(
                        rotations
                            .as_ref()
                            .and_then(|r| r.entry(seed.entry))
                            .map_or_else(Vec::new, <[RotationKey]>::to_vec),
                    )
                })
                .clone();
            // A non-zero `GAMEOBJECT_LEVEL` is a stop: the car starts on its state's leg, as far
            // through it as `GAMEOBJECT_DYNAMIC`'s high half says, at the create's clock
            // (`0x711f20`). Absent is state 0 and no stop.
            let fields = store.map(|s| &s.0);
            let state = fields.and_then(|f| f.gameobject_state()).unwrap_or(0);
            let stop_ms = fields.map_or(0, |f| f.gameobject_level());
            let stops = (stop_ms != 0).then(|| {
                let progress = fields.map_or(0, |f| f.gameobject_path_progress());
                LiftStops::new(stop_ms, period_ms, state, progress, anchor.progress_ms)
            });
            debug!(
                "transport: lift entry {} armed — period {period_ms} ms, stop {stop_ms} ms, state \
                 {state} (guid {:#x})",
                seed.entry, guid.0
            );
            commands.entity(entity).remove::<ElevatorSeed>().insert((
                Transport {
                    drive: Drive::Lift(Lift {
                        frames,
                        rotations: keys,
                        period_ms,
                        base_pos: seed.base_pos,
                        parent: parent_or_identity(seed.parent),
                        own: seed.quat.filter(|q| is_rotation(*q)),
                        yaw: seed.yaw,
                        stops,
                        state,
                    }),
                    was_moving: false,
                },
                // Kinematic for the same reason as the boats below.
                RigidBody::Kinematic,
            ));
            continue;
        }

        // The boat arm.
        let Some(mo) = templates.get(guid.0).and_then(|t| t.mo_transport) else {
            continue; // template answer not in yet: next frame
        };
        let Timetables {
            nodes,
            built,
            physics,
            ..
        } = &mut *timetables;
        // Property 99 names the rocking row (`0x711b50`); none sails level.
        let physics = physics.as_ref().and_then(|p| p.get(mo.physics_id)).copied();
        let Some(nodes) = nodes.as_ref() else {
            continue; // no client data: stays frozen
        };
        // The cycle is the server's `GAMEOBJECT_LEVEL`, not the period the path builds to
        // (`0x711c97`): the anchor is uptime-scale, so any difference grows every cycle.
        let period_ms = store.map_or(0, |s| s.0.gameobject_level());
        let timetable = built
            .entry((mo.taxi_path_id, period_ms))
            .or_insert_with(|| {
                let t = nodes.path(mo.taxi_path_id).and_then(|path| {
                    let built = TransportTimetable::build(path, mo.move_speed, mo.accel_rate)?;
                    let t = built.with_period(period_ms);
                    info!(
                        "transport: path {} timetable built — period {} ms (path builds {} ms)",
                        mo.taxi_path_id, t.period_ms, built.period_ms
                    );
                    Some(t)
                });
                if t.is_none() {
                    warn!(
                        "transport: path {} timetable build FAILED (guid {:#x})",
                        mo.taxi_path_id, guid.0
                    );
                }
                t.map(Arc::new)
            })
            .clone();
        if let Some(timetable) = timetable {
            // Kinematic, not the GO default of Static: it moves every frame, and avian's static
            // tree is tuned for immobile geometry.
            commands.entity(entity).insert((
                Transport {
                    drive: Drive::Taxi(timetable, physics),
                    was_moving: false,
                },
                RigidBody::Kinematic,
            ));
        }
    }
}

/// Whether `q` can orient a model: an absent field folds to zero, which would normalize to `NaN`.
fn is_rotation(q: [f32; 4]) -> bool {
    q.iter().map(|c| c * c).sum::<f32>() > 0.5
}

/// The parent rotation as sent, or the identity for an absent (all-zero) one, the basis the
/// reference's 3×3 builds from a zero quaternion (`0x4c5100`).
fn parent_or_identity(q: [f32; 4]) -> [f32; 4] {
    if q == [0.0; 4] {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        q
    }
}

/// Hand each lift its GO state edges, in wire order, before the tick samples it: the state is
/// `GAMEOBJECT_BYTES_1` byte 0, and the type, art kit and progress share the word.
fn follow_lift_states(
    mut edges: MessageReader<crate::net::FieldChanged>,
    mut lifts: Query<(&mut Transport, &TransportAnchor)>,
) {
    for e in edges.read() {
        if e.kind != benilla_protocol::messages::ObjectType::GameObject
            || e.index != benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1
        {
            continue;
        }
        let new = benilla_protocol::field::gameobject_state_of(e.new);
        if new == benilla_protocol::field::gameobject_state_of(e.old) {
            continue;
        }
        if let Ok((mut transport, anchor)) = lifts.get_mut(e.entity) {
            transport.follow_state(new, anchor);
        }
    }
}

/// The per-frame tick, the reference's `(progress + anchor) % period` leg walk: sample and write
/// translation and rotation (model scale is baked in by the renderer). An off-map sample, a boat on
/// the other continent's leg, hides the model; a lift never trips it.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn tick_transports(
    current_map: Option<Res<CurrentMap>>,
    mut player: Option<ResMut<crate::player::Player>>,
    mut transports: Query<(
        &Guid,
        &mut Transport,
        &TransportAnchor,
        &mut Transform,
        &mut Visibility,
        Option<&mut Position>,
        Option<&mut Rotation>,
    )>,
) {
    let Some(current_map) = current_map else {
        return;
    };
    for (guid, mut transport, anchor, mut transform, mut visibility, position, rotation) in
        &mut transports
    {
        let cycle = transport.step_cycle_ms(anchor);
        if let Some(player) = player.as_mut() {
            player.transport_clock.transport_updated(guid.0, cycle);
        }
        let sample = transport.sample(cycle, current_map.0);
        if sample.moving != transport.was_moving {
            transport.was_moving = sample.moving;
            debug!(
                "transport {:#x}: {} at cycle {cycle} ms (period {}, map {}) at [{:.1}, {:.1}, {:.1}]",
                guid.0,
                if sample.moving { "departed" } else { "docked" },
                transport.period_ms(),
                sample.map,
                sample.pos[0],
                sample.pos[1],
                sample.pos[2],
            );
        }
        // Write on change only: a docked deck samples the same pose every frame.
        if sample.map != current_map.0 {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        }
        visibility.set_if_neq(Visibility::Inherited);
        write_deck_pose(&sample, &mut transform, position, rotation);
    }
}

/// Move each transport's WMO def to where the tick put it, as the transport's movement update
/// does before the mover runs (`0x7134a0` -> `0x77fdd0` -> `0x7b67b0`), so a body on its deck
/// meets the faces where they are drawn this frame, and hide or show it with the ship
/// (`0x783a60`), so none links to one that is gone.
#[allow(clippy::type_complexity)] // one moved-transport filter
fn move_world_object_defs(
    map: Option<ResMut<benilla_world::terrain_stream::FacetMap>>,
    transports: Query<
        (&Guid, &Transform, &Visibility),
        (
            With<Transport>,
            Or<(Changed<Transform>, Changed<Visibility>)>,
        ),
    >,
) {
    let Some(mut map) = map else { return };
    for (guid, transform, shown) in &transports {
        if map.holds_wmo_object(guid.0) {
            let m = crate::facet_objects::world_object_matrix(transform);
            map.move_wmo_object(guid.0, m, guid.0, *shown == Visibility::Hidden);
        }
    }
}

/// The anim roots of a WMO transport's set-0 props that author a ship sequence, recorded as the
/// props spawn ([`crate::entities`]'s WMO prop lane).
#[derive(Component, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct ShipProps(pub(crate) Vec<Entity>);

/// Hand each boat's ship state to its props: the reference sets it on every set-0 doodad of the
/// world object when the state changes (`0x7134a0` -> `0x7b45f0`), each prop resolving the id
/// through its `AnimationData.dbc` fallback (`0x832ab0` -> `0x826350`), so a prop that lacks the
/// ship sequences plays Stand.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn drive_ship_props(
    current_map: Option<Res<CurrentMap>>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
    transports: Query<(Entity, &Transport, &TransportAnchor, &ShipProps, &Transform)>,
    mut hosts: Query<(
        &benilla_assets::ModelAnimations,
        Option<&mut benilla_world::doodad_anim::HostSequence>,
        Option<&benilla_world::rig_anim::AnimPlayer>,
        Option<&benilla_world::doodad_anim::DoodadAnimHost>,
    )>,
    time: Res<Time>,
    mut next_sample: Local<f32>,
    mut commands: Commands,
) {
    let Some(current_map) = current_map else {
        return;
    };
    let tracing = benilla_assets::trace::enabled_for("ship");
    // Once a second, each prop's playing clips, for the instrument.
    let sampling = tracing && time.elapsed_secs() >= *next_sample;
    if sampling {
        *next_sample = time.elapsed_secs() + 1.0;
    }
    for (boat, transport, anchor, props, boat_tf) in &transports {
        let Some(sequence) = transport.ship_sequence(anchor, current_map.0) else {
            continue;
        };
        for &root in &props.0 {
            // Absent until the prop's spawn commands apply: next frame.
            let Ok((anims, current, player, host)) = hosts.get_mut(root) else {
                continue;
            };
            let id = match anim_data.as_deref() {
                Some(data) => anims.resolve(sequence, &data.0).id,
                None if anims.find(sequence).is_some() => sequence,
                None => benilla_formats::SHIP_STAND,
            };
            let want = benilla_world::doodad_anim::HostSequence(id);
            let changed = match current {
                Some(mut c) => c.set_if_neq(want),
                None => {
                    commands.entity(root).insert(want);
                    true
                }
            };
            if tracing && changed {
                benilla_assets::trace::line(
                    "ship",
                    &format!(
                        "boat {boat} cycle={} state={sequence} prop {root} plays {id}",
                        transport.cycle_ms(anchor)
                    ),
                );
            }
            if sampling {
                let at = benilla_assets::coords::bevy_to_wow(boat_tf.translation);
                let now_ms = (time.elapsed_secs_f64() * 1000.0).round() as i64;
                let clips: Vec<String> = player
                    .and_then(|p| p.bone(0))
                    .map(|b| {
                        let w_out = b.raw_blend_weight(now_ms);
                        let mut v = Vec::new();
                        if let Some(c) = b.current.clip {
                            v.push(format!(
                                "{c}:w{:.2}:t{:.2}",
                                1.0 - w_out,
                                b.current.sample_time_secs(now_ms)
                            ));
                        }
                        if let Some(c) = b.outgoing.clip.filter(|_| w_out > 0.0) {
                            v.push(format!(
                                "{c}:w{w_out:.2}:t{:.2}",
                                b.outgoing.sample_outgoing_ms(now_ms) as f32 / 1000.0
                            ));
                        }
                        v
                    })
                    .unwrap_or_default();
                benilla_assets::trace::line(
                    "ship",
                    &format!(
                        "sample boat {boat} at=[{:.0},{:.0},{:.0}] state={sequence} prop {root} \
                         plays {id} drawn={} clips=[{}]",
                        at[0],
                        at[1],
                        at[2],
                        host.is_some_and(|h| h.drawn),
                        clips.join(" ")
                    ),
                );
            }
        }
    }
}

/// Write a sampled pose into the transform and avian's `Position`/`Rotation`: avian syncs
/// `Transform` before `Update`, so without the mirror this frame's casts see last frame's deck.
/// Takes `&mut Mut<Transform>` so the change flag is set only on a real change; a plain
/// `&mut Transform` would re-dirty the deck's whole subtree every frame.
fn write_deck_pose(
    sample: &TransportSample,
    transform: &mut Mut<Transform>,
    position: Option<Mut<Position>>,
    rotation: Option<Mut<Rotation>>,
) {
    let translation = benilla_assets::coords::wow_to_bevy(sample.pos);
    let heading = sample.rotation.map_or_else(
        || Quat::from_rotation_y(sample.heading),
        benilla_assets::coords::wow_rotation_to_bevy,
    );
    // Read through `Deref` (no flag), write through `DerefMut` (flag), only on a change.
    if transform.translation != translation || transform.rotation != heading {
        transform.translation = translation;
        transform.rotation = heading;
    }
    if let Some(mut p) = position {
        if p.0 != transform.translation {
            p.0 = transform.translation;
        }
    }
    if let Some(mut r) = rotation {
        if r.0 != transform.rotation {
            r.0 = transform.rotation;
        }
    }
}

/// Put the ridden transport on the destination map in the worldport frame, so `wire_in` composes
/// the rider's pose through the destination continent's coordinates rather than off its grid.
///
/// The reference keeps nothing across `SMSG_NEW_WORLD`: it destroys every object, builds a manager
/// on the destination map and rebuilds rider and transport from the post-ack creates. We spare the
/// ridden transport instead; the server's create for it (`Map.cpp:1698-1702`, which is why
/// `SendInitTransports` skips it at `Map.cpp:1726`) re-anchors it a round trip later, and this
/// fills that window.
///
/// It writes the pose itself because `CurrentMap` still names the source map this frame, so
/// [`tick_transports`] would hide the deck. Order: before it, and before `WorldStage::Input`.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn reseek_ridden_transport_at_worldport(
    mut worldports: MessageReader<crate::net::WorldportMessage>,
    player: Res<crate::player::Player>,
    mut transports: Query<(
        &Guid,
        &Transport,
        &mut TransportAnchor,
        &mut Transform,
        &mut Visibility,
        Option<&mut Position>,
        Option<&mut Rotation>,
    )>,
) {
    for w in worldports.read() {
        // Only a transport transfer while still riding, `wire_in`'s riding predicate.
        if w.transport_entry.is_none() {
            continue;
        }
        let Some(deck) = player.ride_entity() else {
            continue;
        };
        let Ok((guid, transport, mut anchor, mut transform, mut visibility, position, rotation)) =
            transports.get_mut(deck)
        else {
            continue;
        };
        let before = transport.cycle_ms(&anchor);
        let Some((sample, moved_to)) = transport.reseek_to_map(&mut anchor, w.map_id) else {
            warn!(
                "transport {:#x}: rode a transfer to map {} its own path never visits — cannot \
                 re-anchor; the rider's pose will be composed through a stale one",
                guid.0, w.map_id
            );
            continue;
        };
        // When the clock moved, log how far behind the server's our path clock was, measured
        // forward around the cycle: a crossing is often the cycle wrap (path 241's Kalimdor legs
        // come first), where a plain `after - before` goes negative.
        if let Some(after) = moved_to {
            let period = transport.period_ms().max(1);
            let behind =
                (u64::from(after) + u64::from(period) - u64::from(before)) % u64::from(period);
            info!(
                "transport {:#x}: re-anchored across the seam to map {} — our path clock was \
                 {behind} ms behind the server's (cycle {before} → {after} ms of {period} ms). \
                 Deck now at [{:.1}, {:.1}, {:.1}].",
                guid.0, w.map_id, sample.pos[0], sample.pos[1], sample.pos[2],
            );
        }
        visibility.set_if_neq(Visibility::Inherited);
        write_deck_pose(&sample, &mut transform, position, rotation);
    }
}

/// Frames the ridden transport's map may disagree with [`CurrentMap`] before it is logged; one
/// frame of it is normal at every crossing.
const DISAGREEMENT_GRACE_FRAMES: u32 = 3;

/// Tripwire: the transport we ride samples another map. Its frozen off-map pose is what
/// [`crate::player::wire_in`] composes our body through at a worldport, which lands it off the
/// destination's grid; it arises when our path clock and the server's disagree about the
/// crossing. One frame is normal: `CurrentMap` is written by a command insert, a frame after
/// [`reseek_ridden_transport_at_worldport`], so only a persisting state logs, once per entry.
fn watch_ridden_transport_map(
    current_map: Option<Res<CurrentMap>>,
    player: Res<crate::player::Player>,
    transports: Query<(&Guid, &Transport, &TransportAnchor)>,
    mut reported: Local<Option<u64>>,
    mut streak: Local<u32>,
) {
    let Some(current_map) = current_map else {
        return;
    };
    let Some((guid, transport, anchor)) = player
        .ride_entity()
        .and_then(|deck| transports.get(deck).ok())
    else {
        *reported = None;
        *streak = 0;
        return;
    };
    let cycle = transport.cycle_ms(anchor);
    let sample = transport.sample(cycle, current_map.0);
    if sample.map == current_map.0 {
        *reported = None;
        *streak = 0;
        return;
    }
    *streak += 1;
    if *streak < DISAGREEMENT_GRACE_FRAMES {
        return;
    }
    if reported.replace(guid.0) == Some(guid.0) {
        return;
    }
    warn!(
        "transport {:#x}: RIDDEN but its own timetable says map {} while we are on map {} — \
         cycle {cycle} ms of {} ms, sampled pose [{:.1}, {:.1}, {:.1}]. Its transform is frozen \
         at that off-map pose, so anything composed through it (our own body at a worldport) \
         lands in the wrong continent's coordinates.",
        guid.0,
        sample.map,
        current_map.0,
        transport.period_ms(),
        sample.pos[0],
        sample.pos[1],
        sample.pos[2],
    );
}

/// An observed mover's pose in a transport's frame, the `MOVEFLAG_ONTRANSPORT` tail of its
/// `LIVING` create block or `MSG_MOVE_*` relay. [`compose_riders`] carries it every frame; the
/// local pose changes only per packet, with no extrapolation in the deck frame.
#[derive(Component, Clone, Copy)]
pub(crate) struct TransportRider {
    pub(crate) transport_guid: u64,
    /// Position in the transport's frame, raw WoW coords.
    pub(crate) local_pos: [f32; 3],
    /// Facing in the transport's frame (WoW radians); world facing is `local + transport yaw`.
    pub(crate) local_orientation: f32,
    /// The vehicle seat it rides, `-1` on a boat or with no seat (`0x6ea1d0` reads it with the
    /// guid).
    pub(crate) seat: i8,
}

/// Compose each observed rider's world pose through its transport's this-frame pose, after
/// [`tick_transports`], and refresh [`RemoteMotion`]'s WoW pose to match. A rider whose transport
/// is not streamed keeps its last world pose; the server despawns the pair together. A rider the
/// facing pump governs shows its deck-local display facing, else the wire's (`0x7362e3`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn compose_riders(
    guid_index: Res<crate::net::GuidIndex>,
    boats: Query<&Transform, (With<Transport>, Without<TransportRider>)>,
    mut riders: Query<
        (
            Entity,
            &TransportRider,
            &mut Transform,
            Option<&mut crate::net::RemoteMotion>,
            Option<&crate::net::DisplayFacing>,
        ),
        Without<Transport>,
    >,
    mut named: Local<std::collections::HashSet<Entity>>,
) {
    let tracing = benilla_assets::trace::enabled_for("rider");
    for (entity, rider, mut transform, motion, facing) in &mut riders {
        // One line per rider, joining the anim trace's entity to its deck.
        if tracing && named.insert(entity) {
            benilla_assets::trace::line(
                "rider",
                &format!(
                    "{entity} on {:#x} local={:?}",
                    rider.transport_guid, rider.local_pos
                ),
            );
        }
        let Some(&boat_entity) = guid_index.0.get(&rider.transport_guid) else {
            continue;
        };
        let Ok(boat) = boats.get(boat_entity) else {
            continue;
        };
        let local = benilla_assets::coords::wow_to_bevy(rider.local_pos);
        let world = boat.translation + boat.rotation * local;
        let local_yaw = facing
            .and_then(crate::net::DisplayFacing::deck)
            .unwrap_or(rider.local_orientation);
        let yaw = local_yaw + boat.rotation.to_euler(EulerRot::YXZ).0;
        transform.translation = world;
        transform.rotation = Quat::from_rotation_y(yaw);
        if let Some(mut rm) = motion {
            rm.wow_pos = benilla_assets::coords::bevy_to_wow(world);
            rm.orientation = yaw;
        }
    }
}

/// A GameObject, corpse or dynamic object created on a transport: its `POSITION` block's transport
/// guid and local position (`0x714250`, `0x706430`, `0x7053a0`), and its rotation in the deck's
/// frame, the facing the reference adds the transport's to (`0x4f42a0`).
#[derive(Component, Clone, Copy)]
pub(crate) struct DeckPassenger {
    pub(crate) transport_guid: u64,
    /// Position in the transport's frame, raw WoW coords.
    pub(crate) local_pos: [f32; 3],
    pub(crate) local_rotation: Quat,
}

/// Compose each deck passenger's world pose through its transport's this-frame pose, as
/// [`compose_riders`] does a unit's; one whose transport is not streamed keeps its create pose, as
/// the reference's attach falls back to it (`0x4f4230`). Then each riding point effect
/// ([`place_deck_effects`]): one system, as both only follow a deck's this-frame pose.
#[allow(clippy::type_complexity)]
fn compose_deck_passengers(
    mut commands: Commands,
    guid_index: Res<crate::net::GuidIndex>,
    mut sets: ParamSet<(
        (
            Query<&Transform, (With<Transport>, Without<DeckPassenger>)>,
            Query<(&DeckPassenger, &mut Transform), Without<Transport>>,
        ),
        (
            Query<(Entity, &DeckEffect, &mut Transform)>,
            Query<&Transform, Without<DeckEffect>>,
            Query<()>,
        ),
    )>,
) {
    {
        let (boats, mut passengers) = sets.p0();
        place_deck_passengers(&guid_index, &boats, &mut passengers);
    }
    let (mut effects, decks, units) = sets.p1();
    place_deck_effects(&mut commands, &mut effects, &decks, &units);
}

#[allow(clippy::type_complexity)]
fn place_deck_passengers(
    guid_index: &crate::net::GuidIndex,
    boats: &Query<&Transform, (With<Transport>, Without<DeckPassenger>)>,
    passengers: &mut Query<(&DeckPassenger, &mut Transform), Without<Transport>>,
) {
    let tracing = benilla_assets::trace::enabled_for("deck");
    for (p, mut transform) in passengers.iter_mut() {
        let Some(boat) = guid_index
            .0
            .get(&p.transport_guid)
            .and_then(|&e| boats.get(e).ok())
        else {
            continue;
        };
        let local = benilla_assets::coords::wow_to_bevy(p.local_pos);
        transform.translation = boat.translation + boat.rotation * local;
        transform.rotation = boat.rotation * p.local_rotation;
        if tracing {
            let (w, b) = (
                benilla_assets::coords::bevy_to_wow(transform.translation),
                benilla_assets::coords::bevy_to_wow(boat.translation),
            );
            benilla_assets::trace::line(
                "deck",
                &format!(
                    "on {:#x} local=[{:.2},{:.2},{:.2}] world=[{:.2},{:.2},{:.2}] ship=[{:.2},{:.2},{:.2}]",
                    p.transport_guid,
                    p.local_pos[0],
                    p.local_pos[1],
                    p.local_pos[2],
                    w[0],
                    w[1],
                    w[2],
                    b[0],
                    b[1],
                    b[2],
                ),
            );
        }
    }
}

/// Re-ground a rider on a grounded deck spline onto the deck. The reference treats a grounded
/// `SMSG_MONSTER_MOVE_TRANSPORT` spline as a plain one: the transport guid is in neither its
/// grounded-spline predicate nor its dispatch, the Z delta is zeroed, and the WALK resolver
/// re-derives Z from a world trace at the composed position, whose class mask has the `0x100000`
/// bit that admits GameObject meshes, the deck among them.
///
/// It runs after the riders compose, because only after [`compose_riders`] and the deck's own collider refit are the rider's position and
/// the deck's box this frame's. The height goes to the `Transform`, not `local_pos`, which
/// [`compose_riders`] recomposes from every frame.
///
/// Not modelled: the reference's anti-warp guard takes the wire Z verbatim, skipping the re-ground,
/// when the horizontal step exceeds 3 yd (9.0, squared) or 60 yd/s, the common first substep on a
/// deck; ours re-grounds that frame, and both settle the same the next.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn ground_deck_riders(
    world: benilla_world::collision::WorldCollision,
    mut riders: Query<
        (
            &mut Transform,
            Option<&mut crate::net::RemoteMotion>,
            &crate::net::Spline,
        ),
        (With<TransportRider>, Without<Transport>),
    >,
) {
    /// The probe's reach above and below the seat: short of a deck one storey up.
    const UP: f32 = 2.5;
    const DOWN: f32 = 4.0;
    for (mut transform, motion, spline) in &mut riders {
        // Only a grounded deck path: a flying one (the `0x200` bit) owns its altitude, and a
        // world-frame path is the movement body's.
        if spline.deck.is_none() || !spline.grounded {
            continue;
        }
        let origin = transform.translation + Vec3::Y * UP;
        let Some(hit) = world.ray_body(origin, Dir3::NEG_Y, UP + DOWN) else {
            continue; // nothing under the rider: keep the composed pose
        };
        let y = origin.y - hit.distance;
        if y == transform.translation.y {
            continue;
        }
        transform.translation.y = y;
        if let Some(mut rm) = motion {
            rm.wow_pos = benilla_assets::coords::bevy_to_wow(transform.translation);
        }
    }
}

/// A point a unit's kit plays at on a transport: the transport, the point in its frame and the
/// unit, through which the reference re-places the effect (`0x6fa0b6`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeckRide {
    pub(crate) deck: Entity,
    /// Bevy coords, in the deck's frame.
    pub(crate) local: Vec3,
    pub(crate) source: Entity,
}

/// A point effect riding its transport, at its point through the deck plus `shift`, its
/// attach row's offset.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
#[require(benilla_world::rig_anim::SceneMover)]
pub(crate) struct DeckEffect {
    pub(crate) ride: DeckRide,
    pub(crate) shift: Vec3,
}

/// Re-place each [`DeckEffect`] through its transport's this-frame pose, while its playing unit
/// exists (`0x6fa0d0`-`0x6fa0f0`). With the transport gone it keeps its last world place and
/// rides no more (`0x6f77a5`); with the unit gone it is never re-placed again.
fn place_deck_effects(
    commands: &mut Commands,
    effects: &mut Query<(Entity, &DeckEffect, &mut Transform)>,
    decks: &Query<&Transform, Without<DeckEffect>>,
    units: &Query<()>,
) {
    for (entity, fx, mut transform) in effects.iter_mut() {
        let deck = decks
            .get(fx.ride.deck)
            .ok()
            .filter(|_| units.contains(fx.ride.source));
        let Some(deck) = deck else {
            commands.entity(entity).remove::<DeckEffect>();
            continue;
        };
        let at = deck.translation + deck.rotation * fx.ride.local + fx.shift;
        if benilla_assets::trace::enabled_for("dfx") {
            let (w, d) = (
                benilla_assets::coords::bevy_to_wow(at),
                benilla_assets::coords::bevy_to_wow(deck.translation),
            );
            benilla_assets::trace::line(
                "dfx",
                &format!(
                    "{entity} at=[{:.2},{:.2},{:.2}] deck=[{:.2},{:.2},{:.2}] moved={:.3}",
                    w[0],
                    w[1],
                    w[2],
                    d[0],
                    d[1],
                    d[2],
                    transform.translation.distance(at)
                ),
            );
        }
        if transform.translation != at {
            transform.translation = at;
        }
    }
}

/// Publish the ride frame onto every model standing on a transport, the reference's move-base
/// install (`[model+0x17c]`), the frame a rider's world-space effects are stored in
/// ([`benilla_world::ride_frame`]). The body we steer takes the mover's platform attach, an
/// observed rider its [`TransportRider`] tail; attached models inherit it through `ParentModel`, as
/// the reference propagates `[model+0x17c]` to children every frame.
fn stamp_ride_frames(
    mut commands: Commands,
    player: Res<crate::player::Player>,
    guid_index: Res<crate::net::GuidIndex>,
    body: Query<Entity, With<crate::net::Embodied>>,
    riders: Query<(Entity, &TransportRider)>,
    passengers: Query<(Entity, &DeckPassenger)>,
    stamped: Query<(Entity, &RideFrame)>,
) {
    let mut want: HashMap<Entity, Entity> = HashMap::new();
    if let (Ok(me), Some(deck)) = (body.single(), player.ride_entity()) {
        want.insert(me, deck);
    }
    let aboard = riders
        .iter()
        .map(|(e, r)| (e, r.transport_guid))
        .chain(passengers.iter().map(|(e, p)| (e, p.transport_guid)));
    for (rider, transport) in aboard {
        // A rider whose transport is not streamed in keeps no frame.
        if let Some(&deck) = guid_index.0.get(&transport) {
            want.insert(rider, deck);
        }
    }
    // Reconcile rather than re-stamp, so an unchanged rider's component is never touched.
    for (model, current) in &stamped {
        match want.remove(&model) {
            Some(deck) if deck == current.0 => {}
            Some(deck) => {
                commands.entity(model).insert(RideFrame(deck));
            }
            None => {
                commands.entity(model).remove::<RideFrame>();
            }
        }
    }
    for (model, deck) in want {
        commands.entity(model).insert(RideFrame(deck));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::ElevatorKeyframe;
    use std::f32::consts::FRAC_PI_2;

    /// A point effect follows its moving transport each frame, plus its attach offset; with the
    /// transport gone it keeps its last place and rides no more; with its unit gone it is never
    /// re-placed; an effect on no transport is never touched (`0x6fa0b6`, `0x6f77a5`).
    #[test]
    fn a_point_effect_rides_its_transport_while_it_and_its_unit_last() {
        let mut app = App::new();
        app.init_resource::<crate::net::GuidIndex>()
            .add_systems(Update, compose_deck_passengers);
        let world = app.world_mut();
        let deck = world.spawn(Transform::from_xyz(10.0, 0.0, 0.0)).id();
        let other = world.spawn(Transform::from_xyz(-10.0, 0.0, 0.0)).id();
        let caster = world.spawn_empty().id();
        let local = Vec3::new(1.0, 0.0, 0.0);
        let shift = Vec3::new(0.0, 2.0, 0.0);
        let effect = |deck| DeckEffect {
            ride: DeckRide {
                deck,
                local,
                source: caster,
            },
            shift,
        };
        let riding = world
            .spawn((effect(deck), Transform::from_xyz(11.0, 2.0, 0.0)))
            .id();
        let orphan = world
            .spawn((effect(other), Transform::from_xyz(-9.0, 2.0, 0.0)))
            .id();
        let still = world.spawn(Transform::from_xyz(5.0, 5.0, 5.0)).id();
        app.update();
        let at = |app: &App, e| app.world().get::<Transform>(e).unwrap().translation;
        // The deck turns a quarter and moves on: the point turns with it.
        *app.world_mut().get_mut::<Transform>(deck).unwrap() =
            Transform::from_xyz(20.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(FRAC_PI_2));
        app.world_mut().despawn(other);
        app.update();
        let want = Vec3::new(20.0, 0.0, 0.0) + Quat::from_rotation_y(FRAC_PI_2) * local + shift;
        assert!(
            at(&app, riding).distance(want) < 1e-5,
            "{}",
            at(&app, riding)
        );
        assert_eq!(
            at(&app, orphan),
            Vec3::new(-9.0, 2.0, 0.0),
            "last place kept"
        );
        assert!(app.world().get::<DeckEffect>(orphan).is_none());
        assert_eq!(at(&app, still), Vec3::splat(5.0));
        app.world_mut().despawn(caster);
        *app.world_mut().get_mut::<Transform>(deck).unwrap() = Transform::from_xyz(40.0, 0.0, 0.0);
        app.update();
        assert!(
            at(&app, riding).distance(want) < 1e-5,
            "frozen with its unit gone"
        );
        assert!(app.world().get::<DeckEffect>(riding).is_none());
    }

    /// A deck rider with a target turns toward it in the deck's frame (`0x7362e3`), and the
    /// compose keeps that turn: it holds its bearing on the target while the deck turns under it.
    #[test]
    fn a_deck_rider_keeps_facing_its_target_as_the_deck_turns() {
        use benilla_protocol::{EntityKind, ObjectFields};
        const DECK: u64 = 0x1fc0_0000_0000_0006;
        const VICTIM: u64 = 7;
        let mut app = App::new();
        app.init_resource::<crate::net::GuidIndex>().add_systems(
            Update,
            (crate::net::drive_display_facing, compose_riders).chain(),
        );
        let deck = app
            .world_mut()
            .spawn((
                Transport {
                    drive: Drive::Lift(parked_lift()),
                    was_moving: false,
                },
                Transform::default(),
            ))
            .id();
        // Off the deck, a quarter turn left of the rider in the world.
        let victim = app
            .world_mut()
            .spawn((
                crate::net::NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_translation(benilla_assets::coords::wow_to_bevy([0.0, 5.0, 0.0])),
            ))
            .id();
        // UNIT_FIELD_TARGET, a guid pair.
        let crew = app
            .world_mut()
            .spawn((
                crate::net::NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                crate::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_TARGET, VICTIM as u32),
                    (benilla_protocol::field::FIELD_UNIT_TARGET + 1, 0),
                ])),
                Transform::default(),
                TransportRider {
                    transport_guid: DECK,
                    local_pos: [0.0; 3],
                    local_orientation: 0.0,
                    seat: -1,
                },
            ))
            .id();
        let mut index = app.world_mut().resource_mut::<crate::net::GuidIndex>();
        index.0.insert(DECK, deck);
        index.0.insert(VICTIM, victim);
        let yaw = |app: &App| {
            let rotation = app.world().get::<Transform>(crew).unwrap().rotation;
            rotation.to_euler(EulerRot::YXZ).0
        };
        for k in 0..=6 {
            let deck_yaw = 0.4 * k as f32;
            app.world_mut().get_mut::<Transform>(deck).unwrap().rotation =
                Quat::from_rotation_y(deck_yaw);
            for _ in 0..16 {
                app.update();
            }
            let off = crate::creature_anim::wrap_pi(yaw(&app) - FRAC_PI_2);
            assert!(
                off.abs() <= 0.01,
                "deck at {deck_yaw}: the rider turned off its target by {off}"
            );
        }
        // The turn lives in the deck's frame: the target's bearing less the deck's yaw.
        let local = app
            .world()
            .get::<crate::net::DisplayFacing>(crew)
            .and_then(crate::net::DisplayFacing::deck)
            .expect("a governed rider keeps its deck-local facing");
        let want = (FRAC_PI_2 - 2.4).rem_euclid(std::f32::consts::TAU);
        assert!((local - want).abs() <= 0.01, "{local} vs {want}");
    }

    /// The Ratchet–Booty Bay ferry's real timetable (taxi path 241): the builder can truncate a
    /// short synthetic cycle so the far continent's legs are never reached.
    fn ferry_241(chain: &mut benilla_formats::Chain) -> Transport {
        let cat = benilla_formats::load_taxi_path_nodes(chain).expect("TaxiPathNode.dbc");
        let nodes = cat.path(241).expect("taxi path 241 (Ratchet–Booty Bay)");
        let tt = TransportTimetable::build(nodes, 30.0, 1.0).expect("path 241 builds");
        Transport {
            drive: Drive::Taxi(Arc::new(tt), None),
            was_moving: false,
        }
    }

    /// A ship under a unit that stands still: the floor it gives the unit leaves in the frame the
    /// ship hides or sails (`0x783a60`, `0x7134a0` -> `0x7b67b0`), ahead of our mover, comes back in
    /// the frame it shows, and a ship at its dock publishes nothing.
    ///
    /// The frame is the client's own as far as the ship goes: the loop with its idle walk
    /// ([`crate::game_loop::GameLoopPlugin`]), all of [`TransportPlugin`] in the movement idle, and
    /// [`publish_facet_objects`](crate::facet_objects) ahead of the stream stage. Two systems stand
    /// in where the client's need a GPU or streamed files, each in the sets of the one it stands for:
    /// a feed that hands a changed list to `FacetMap::set_wmo_objects` as the map's own does, with
    /// a level deck for the ship's model, and `mover`, which asks for the floor, for our control.
    #[test]
    fn a_ship_gives_a_standing_unit_its_floor_in_the_frame_it_shows_hides_or_moves() {
        use crate::char_select::{ClientState, InWorldGated};
        use crate::game_loop::{IdleHandler, IdleWork};
        use crate::sound::footsteps::{tests::hull, Footsteps};
        use benilla_world::schedule::WorldStage;
        use benilla_world::terrain_stream::{FacetMap, FacetWmoObjects};
        use benilla_world::world_point::{Subject, WorldPoint};
        const SHIP: u64 = 0x1fc0_0000_0000_0014;
        // Transport_Pirate_ship.wmo.
        const DISPLAY: u32 = 7570;
        const WOOD: u32 = 4;
        /// Where the unit stands, and the floor's type there: as our mover finds it, and once the
        /// frame is over.
        #[derive(Resource, Default)]
        struct Stand {
            at: Vec3,
            mover: Option<u32>,
            after: Option<u32>,
        }
        #[derive(Resource, Default)]
        struct Published(u32);
        #[derive(Component)]
        struct Standing;
        fn floor(world: &WorldPoint, steps: &Footsteps, unit: Entity, at: Vec3) -> Option<u32> {
            let at = GlobalTransform::from_translation(at);
            world.terrain_type(&steps.0, Subject::Unit(unit), &at)
        }
        fn mover(
            world: WorldPoint,
            steps: Res<Footsteps>,
            unit: Single<Entity, With<Standing>>,
            mut stand: ResMut<Stand>,
        ) {
            stand.mover = floor(&world, &steps, *unit, stand.at);
        }
        fn end(
            world: WorldPoint,
            steps: Res<Footsteps>,
            unit: Single<Entity, With<Standing>>,
            list: Res<FacetWmoObjects>,
            mut stand: ResMut<Stand>,
            mut published: ResMut<Published>,
        ) {
            stand.after = floor(&world, &steps, *unit, stand.at);
            published.0 += u32::from(list.is_changed());
        }
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let ferry = ferry_241(&mut chain);
        // Moments of its cycle: at the dock, a while on its way from it, and on the other continent.
        let period = ferry.period_ms();
        let find = |want: &dyn Fn(&TransportSample) -> bool| {
            (0..period)
                .step_by(500)
                .find(|&ms| want(&ferry.sample(ms, 0)))
                .expect("the ferry has the moment")
        };
        let docked = find(&|s| s.map == 0 && !s.moving) + 1000;
        let dock = Vec3::from(ferry.sample(docked, 0).pos);
        let away = find(&|s| s.map == 0 && Vec3::from(s.pos).distance(dock) > 300.0);
        let elsewhere = find(&|s| s.map == 1);

        let displays = benilla_formats::load_gameobject_catalog(&mut chain).expect("displays");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footsteps");
        let hull = hull(WOOD);
        let mut app = App::new();
        app.add_plugins((
            bevy::state::app::StatesPlugin,
            crate::game_loop::GameLoopPlugin,
            TransportPlugin,
            crate::facet_objects::FacetObjectsPlugin,
        ))
        .insert_state(ClientState::InWorld)
        .insert_resource(CurrentMap(0))
        .insert_resource(crate::entities::GameObjects::of(displays))
        .insert_resource(Footsteps(steps))
        .init_resource::<Time>()
        .init_resource::<GameObjectTemplates>()
        .init_resource::<crate::player::Player>()
        .init_resource::<crate::net::GuidIndex>()
        // What the colliders' refit and the riders' ground cast read, with no collider in the world.
        .init_resource::<avian3d::prelude::NarrowPhaseConfig>()
        .init_resource::<avian3d::prelude::PhysicsLengthUnit>()
        .init_resource::<avian3d::collider_tree::ColliderTrees>()
        .init_resource::<avian3d::collider_tree::MovedProxies>()
        .init_resource::<benilla_world::collision::MoverTraceExclusions>()
        .init_resource::<Stand>()
        .init_resource::<Published>()
        .add_message::<crate::net::FieldChanged>()
        .add_message::<crate::net::WorldportMessage>()
        .add_systems(
            Update,
            (move |mut map: ResMut<FacetMap>, list: Res<FacetWmoObjects>| {
                if list.is_changed() {
                    map.set_wmo_objects(&list.0, &hull);
                }
            })
            .in_set(WorldStage::Stream),
        )
        .add_systems(
            IdleWork(IdleHandler::Movement),
            mover
                .in_set(crate::player::PlayerControlSet)
                .in_set(WorldStage::Input)
                .in_set(InWorldGated),
        )
        .add_systems(Last, end);
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        crate::game_loop::register_idle(app.world_mut(), IdleHandler::Movement);
        let anchor = |progress_ms| TransportAnchor {
            progress_ms,
            at: Instant::now(),
        };
        let bytes = [(
            benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
            15 << 8, // MO_TRANSPORT
        )];
        let ship = app
            .world_mut()
            .spawn((
                Guid(SHIP),
                crate::net::NetEntity {
                    kind: benilla_protocol::EntityKind::GameObject,
                    display_id: Some(DISPLAY),
                    scale: 1.0,
                },
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&bytes)),
                Transform::default(),
                Visibility::Hidden,
                crate::facet_objects::WirePosition::next([0.0; 3], 0.0),
                ferry,
                anchor(docked),
            ))
            .id();
        app.world_mut()
            .spawn((Standing, GlobalTransform::default()));

        // One frame with the ship at `ms` of its cycle: the floor the mover found and the one the
        // frame left, and how often the list was published.
        let frame = |app: &mut App, ms: u32| {
            app.world_mut().entity_mut(ship).insert(anchor(ms));
            app.world_mut().resource_mut::<Published>().0 = 0;
            app.update();
            let world = app.world();
            let stand = world.resource::<Stand>();
            ([stand.mover, stand.after], world.resource::<Published>().0)
        };
        let pose = |app: &App| *app.world().get::<Transform>(ship).unwrap();
        frame(&mut app, docked);
        // On its deck, a hand over the floor.
        let deck = Vec3::Y * 0.05;
        let stands = pose(&app) * deck;
        app.world_mut().resource_mut::<Stand>().at = stands;
        let (wood, none) = ([Some(WOOD); 2], [None; 2]);
        assert_eq!(frame(&mut app, docked).0, wood, "at its dock");
        assert_eq!(frame(&mut app, docked), (wood, 0), "published once");

        assert_eq!(frame(&mut app, elsewhere), (none, 1), "hidden");
        let hidden = app.world().get::<Visibility>(ship);
        assert_eq!(hidden, Some(&Visibility::Hidden));
        assert_eq!(frame(&mut app, docked), (wood, 1), "shown again");

        // Hidden and shown with no move at all.
        for (shown, floor) in [(Visibility::Hidden, none), (Visibility::Inherited, wood)] {
            // The step writes what the ship's cycle says, so the ship is off its cycle here.
            let taken = app.world_mut().entity_mut(ship).take::<TransportAnchor>();
            let at = pose(&app);
            *app.world_mut().get_mut::<Visibility>(ship).unwrap() = shown;
            app.update();
            assert_eq!(pose(&app), at);
            let stand = app.world().resource::<Stand>();
            assert_eq!([stand.mover, stand.after], floor, "{shown:?}, no move");
            app.world_mut().entity_mut(ship).insert(taken.unwrap());
        }

        assert_eq!(frame(&mut app, away), (none, 1), "sailed from under it");
        app.world_mut().resource_mut::<Stand>().at = pose(&app) * deck;
        assert_eq!(frame(&mut app, away).0, wood, "and its deck with it");
    }

    /// Path 241's Kalimdor legs are the first frames of the cycle, so crossing to Kalimdor is the
    /// cycle wrap, not an interior map change.
    #[test]
    fn the_seam_reanchor_lands_on_the_new_map_and_leaves_an_agreeing_clock_alone() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let transport = ferry_241(&mut chain);
        let period = transport.period_ms();

        // Where each continent's legs fall in the built timetable.
        let on = |map: u32| {
            (0..period)
                .step_by(500)
                .find(|&ms| transport.sample(ms, 0).map == map)
                .unwrap_or_else(|| panic!("path 241 has an instant on map {map}"))
        };
        let (on_azeroth, on_kalimdor) = (on(0), on(1));

        // On Azeroth's leg, told Kalimdor: the stored anchor moves onto Kalimdor.
        let mut anchor = TransportAnchor {
            progress_ms: on_azeroth,
            at: Instant::now(),
        };
        let (sample, moved_to) = transport
            .reseek_to_map(&mut anchor, 1)
            .expect("path 241 visits Kalimdor");
        assert_eq!(sample.map, 1, "the re-anchored sample must be on Kalimdor");
        assert!(
            moved_to.is_some(),
            "a clock on Azeroth's leg told it is on Kalimdor must report that it moved"
        );
        assert_eq!(
            transport.sample(anchor.progress_ms, 0).map,
            1,
            "the stored anchor must itself sit on Kalimdor, not just the returned sample"
        );

        // Already on Kalimdor: the clock is left alone.
        let mut anchor = TransportAnchor {
            progress_ms: on_kalimdor,
            at: Instant::now(),
        };
        let (sample, moved_to) = transport
            .reseek_to_map(&mut anchor, 1)
            .expect("path 241 visits Kalimdor");
        assert_eq!(sample.map, 1);
        assert_eq!(
            anchor.progress_ms, on_kalimdor,
            "an agreeing clock must not be touched"
        );
        assert_eq!(
            moved_to, None,
            "a no-op seek must report that it did not move the clock"
        );

        // A map the path never visits has no answer.
        let mut anchor = TransportAnchor {
            progress_ms: on_azeroth,
            at: Instant::now(),
        };
        assert!(transport.reseek_to_map(&mut anchor, 4242).is_none());
        assert_eq!(
            anchor.progress_ms, on_azeroth,
            "a failed seek must not move the clock"
        );
    }

    #[test]
    fn a_lift_has_no_seam_to_reanchor() {
        let lift = Transport {
            drive: Drive::Lift(parked_lift()),
            was_moving: false,
        };
        let mut anchor = TransportAnchor {
            progress_ms: 0,
            at: Instant::now(),
        };
        assert!(lift.reseek_to_map(&mut anchor, 1).is_none());
    }

    /// A car's path offset turns by its parent rotation, not its own: the Deeprun Tram's cars
    /// face 90° but their path runs along the parent's 180° (`0x70daa0`). Its own rotation orients
    /// it while it has no rotation keys; with keys, the slerped key times the parent does.
    #[test]
    fn a_lift_moves_by_its_parent_rotation_and_turns_by_its_keys() {
        let quarter = std::f32::consts::FRAC_PI_4.sin_cos();
        let own = [0.0, 0.0, quarter.0, quarter.1];
        let half_turn = [0.0, 0.0, 1.0, 0.0];
        let mut lift = parked_lift();
        lift.frames = Arc::new(vec![
            ElevatorKeyframe {
                time_ms: 0,
                pos: [0.0; 3],
                sequence: 0,
            },
            ElevatorKeyframe {
                time_ms: 1000,
                pos: [0.0, -100.0, 0.0],
                sequence: 0,
            },
        ]);
        lift.parent = half_turn;
        lift.own = Some(own);
        let transport = Transport {
            drive: Drive::Lift(lift),
            was_moving: false,
        };
        let s = transport.sample(500, 0);
        let want = [10.0, 70.0, 30.0];
        assert!(
            s.pos.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3),
            "along the parent's +y: {:?}",
            s.pos
        );
        assert_eq!(s.rotation, Some(own), "no keys: its own rotation");

        let Drive::Lift(mut lift) = transport.drive else {
            unreachable!()
        };
        lift.rotations = Arc::new(vec![
            RotationKey {
                time_ms: 0,
                rotation: [0.0, 0.0, 0.0, 1.0],
            },
            RotationKey {
                time_ms: 1000,
                rotation: [0.0, 0.0, 0.0, 1.0],
            },
        ]);
        let transport = Transport {
            drive: Drive::Lift(lift),
            was_moving: false,
        };
        let r = transport.sample(500, 0).rotation.expect("keyed");
        assert!(
            r.iter().zip(half_turn).all(|(a, b)| (a - b).abs() < 1e-5),
            "the key times the parent: {r:?}"
        );
    }

    /// A two-frame pause path at `base_pos`.
    pub(super) fn parked_lift() -> Lift {
        Lift {
            frames: Arc::new(vec![
                ElevatorKeyframe {
                    time_ms: 0,
                    pos: [0.0; 3],
                    sequence: 0,
                },
                ElevatorKeyframe {
                    time_ms: 1000,
                    pos: [0.0; 3],
                    sequence: 0,
                },
            ]),
            rotations: Arc::new(Vec::new()),
            period_ms: 1000,
            base_pos: [10.0, 20.0, 30.0],
            parent: [0.0, 0.0, 0.0, 1.0],
            own: None,
            yaw: 0.5,
            stops: None,
            state: 0,
        }
    }

    /// A path that climbs a yard a second for a day.
    pub(super) fn rising_lift() -> Lift {
        let frame = |time_ms: u32| ElevatorKeyframe {
            time_ms,
            pos: [0.0, 0.0, time_ms as f32 / 1000.0],
            sequence: 0,
        };
        Lift {
            frames: Arc::new(vec![frame(0), frame(86_400_000)]),
            period_ms: 86_400_000,
            ..parked_lift()
        }
    }

    /// The Ring of Valor's shape at `base_pos`: 20 yd up by the stop at 20 s, down again by 40 s,
    /// streamed in at rest in `state`.
    fn stopping_lift(state: u32) -> Lift {
        let frame = |time_ms, z| ElevatorKeyframe {
            time_ms,
            pos: [0.0, 0.0, z],
            sequence: 0,
        };
        Lift {
            frames: Arc::new(vec![frame(0, 0.0), frame(20_000, 20.0), frame(40_000, 0.0)]),
            period_ms: 40_000,
            stops: Some(LiftStops::new(20_000, 40_000, state, 0xffff, 0)),
            state,
            ..parked_lift()
        }
    }

    /// A lift whose `GAMEOBJECT_LEVEL` names a stop waits at the foot of its path while ready,
    /// however long, climbs to the stop when its state goes active and holds there (`0x710640`);
    /// a looping car would be 15 yd up 15 s in and back down at 40 s.
    #[test]
    fn a_stoppable_lift_waits_for_its_state_then_runs_to_the_stop() {
        use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
        use benilla_protocol::messages::ObjectType;
        const CAR: u64 = 0xF110_0000_0000_0003;
        let mut app = App::new();
        app.insert_resource(CurrentMap(618))
            .add_message::<crate::net::FieldChanged>()
            .add_systems(Update, (follow_lift_states, tick_transports).chain());
        let lift = app
            .world_mut()
            .spawn((
                Guid(CAR),
                Transport {
                    drive: Drive::Lift(stopping_lift(1)),
                    was_moving: false,
                },
                TransportAnchor {
                    progress_ms: 0,
                    at: Instant::now(),
                },
                Transform::default(),
                Visibility::Hidden,
            ))
            .id();
        // Age the clock: the anchor landed that much longer ago.
        let pass = |app: &mut App, ms: u64| {
            let mut anchor = app.world_mut().get_mut::<TransportAnchor>(lift).unwrap();
            anchor.at = anchor
                .at
                .checked_sub(std::time::Duration::from_millis(ms))
                .expect("a clock old enough to rewind");
            app.update();
        };
        let height = |app: &App| {
            let at = app.world().get::<Transform>(lift).unwrap().translation;
            benilla_assets::coords::bevy_to_wow(at)[2] - 30.0
        };
        // The state byte under the type byte (11).
        let word = |state: u32| 11 << 8 | state;
        let edge = |app: &mut App, old: u32, new: u32| {
            app.world_mut().write_message(crate::net::FieldChanged {
                entity: lift,
                guid: CAR,
                kind: ObjectType::GameObject,
                index: FIELD_GAMEOBJECT_BYTES_1,
                old: word(old),
                new: word(new),
            });
        };

        for ms in [0, 15_000, 40_000, 100_000] {
            pass(&mut app, ms);
            assert_eq!(height(&app), 0.0, "ready, {ms} ms on");
        }
        assert_eq!(
            app.world().get::<Visibility>(lift),
            Some(&Visibility::Inherited)
        );

        // The gates open: active.
        edge(&mut app, 1, 0);
        pass(&mut app, 0);
        assert!(height(&app) < 0.5, "just leaving: {}", height(&app));
        pass(&mut app, 10_000);
        assert!((height(&app) - 10.0).abs() < 0.5, "{}", height(&app));
        pass(&mut app, 10_000);
        assert!((height(&app) - 20.0).abs() < 1e-3, "{}", height(&app));
        pass(&mut app, 60_000);
        assert!((height(&app) - 20.0).abs() < 1e-3, "held at the stop");

        // An edge of another byte of the word is no state change.
        app.world_mut().write_message(crate::net::FieldChanged {
            entity: lift,
            guid: CAR,
            kind: ObjectType::GameObject,
            index: FIELD_GAMEOBJECT_BYTES_1,
            old: word(0),
            new: word(0) | 0xff00_0000,
        });
        pass(&mut app, 5_000);
        assert!((height(&app) - 20.0).abs() < 1e-3, "{}", height(&app));

        // Ready again: down the far leg, then at rest at the foot.
        edge(&mut app, 0, 1);
        pass(&mut app, 0);
        pass(&mut app, 10_000);
        assert!((height(&app) - 10.0).abs() < 0.5, "{}", height(&app));
        pass(&mut app, 30_000);
        assert_eq!(height(&app), 0.0);
    }

    /// A lift with no stop loops its path whatever its state: the edge is not its clock's.
    #[test]
    fn a_looping_lift_ignores_its_state() {
        let mut transport = Transport {
            drive: Drive::Lift(Lift {
                stops: None,
                ..stopping_lift(1)
            }),
            was_moving: false,
        };
        let anchor = TransportAnchor {
            progress_ms: 55_000,
            at: Instant::now(),
        };
        transport.follow_state(0, &anchor);
        let cycle = transport.step_cycle_ms(&anchor);
        assert!((15_000..15_500).contains(&cycle), "{cycle}");
    }

    /// A pause path samples the same pose forever, so after the arming write nothing changes.
    #[test]
    fn a_docked_lift_stops_dirtying_its_transform_and_visibility() {
        #[derive(Resource, Default)]
        struct Dirty {
            transforms: usize,
            visibilities: usize,
        }
        fn spy(
            t: Query<Entity, (Changed<Transform>, With<Transport>)>,
            v: Query<Entity, (Changed<Visibility>, With<Transport>)>,
            mut out: ResMut<Dirty>,
        ) {
            out.transforms = t.iter().count();
            out.visibilities = v.iter().count();
        }
        let mut app = App::new();
        app.insert_resource(CurrentMap(0))
            .init_resource::<Dirty>()
            .add_systems(Update, (tick_transports, spy).chain());
        app.world_mut().spawn((
            Guid(0xF110_0000_0000_0001),
            Transport {
                drive: Drive::Lift(parked_lift()),
                was_moving: false,
            },
            TransportAnchor {
                progress_ms: 0,
                at: Instant::now(),
            },
            Transform::default(),
            Visibility::default(),
        ));
        app.update(); // arming frame: the first pose write lands (and spawn reads as Changed)
        for _ in 0..3 {
            app.update();
        }
        let dirty = app.world().resource::<Dirty>();
        assert_eq!(
            (dirty.transforms, dirty.visibilities),
            (0, 0),
            "a docked lift must stop dirtying its transform and visibility"
        );
    }

    /// At login lifts arm before `CurrentMap` is written, so the off-map hide must never judge a
    /// lift against a map.
    #[test]
    fn a_lift_is_visible_on_whatever_map_the_viewer_is_on() {
        let mut app = App::new();
        // Alterac Valley, a map with no type-11 GameObject: the value must not matter.
        app.insert_resource(CurrentMap(30))
            .add_systems(Update, tick_transports);
        let lift = app
            .world_mut()
            .spawn((
                Guid(0xF110_0000_0000_0002),
                Transport {
                    drive: Drive::Lift(parked_lift()),
                    was_moving: false,
                },
                TransportAnchor {
                    progress_ms: 0,
                    at: Instant::now(),
                },
                Transform::default(),
                // Anchored transports spawn hidden until their first ticked pose.
                Visibility::Hidden,
            ))
            .id();
        app.update();
        assert_eq!(
            app.world().get::<Visibility>(lift),
            Some(&Visibility::Inherited),
            "the tick must unhide a lift on the viewer's map, not judge it against a stamped one"
        );
        // The pose is the base plus its zero offset, in Bevy axes.
        assert_eq!(
            app.world().get::<Transform>(lift).map(|t| t.translation),
            Some(benilla_assets::coords::wow_to_bevy([10.0, 20.0, 30.0])),
        );
    }

    fn deck_pose(guid: u64) -> Option<TransportPose> {
        Some(TransportPose {
            guid,
            pos: benilla_protocol::wire::Vector3d {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            orientation: 0.0,
            seat: -1,
            time: TransportTime::default(),
        })
    }

    fn filled(clock: &mut TransportClock, on: u64) -> (u32, Option<u32>) {
        let t = clock.fill_mover(deck_pose(on)).expect("a block").time;
        (t.now, t.previous)
    }

    /// Only a change from one transport to another carries the previous value, once
    /// (`0x6ec727`-`0x6ec754`, `0x9871a2`-`0x9871c3`).
    #[test]
    fn the_second_time_follows_a_change_of_transport_once() {
        let (a, b, vehicle) = (0x10, 0x20, 0x30);
        let mut clock = TransportClock::default();
        clock.transport_updated(a, 1_000);
        clock.transport_updated(b, 7_000);
        assert_eq!(
            filled(&mut clock, a),
            (1_000, None),
            "boarded from the ground"
        );
        clock.transport_updated(a, 1_016);
        clock.transport_updated(b, 7_016);
        assert_eq!(filled(&mut clock, a), (1_016, None), "the ridden one's");
        assert_eq!(filled(&mut clock, b), (7_016, Some(1_016)), "deck to deck");
        assert_eq!(filled(&mut clock, b), (7_016, None));
        // A seat has no path clock: the last value, and the value before it after a deck.
        clock.transport_updated(b, 7_032);
        assert_eq!(filled(&mut clock, vehicle), (7_032, Some(7_016)));
        assert_eq!(filled(&mut clock, vehicle), (7_032, None));
        // Off it all and back aboard: no second time.
        assert_eq!(clock.fill_mover(None), None);
        assert_eq!(filled(&mut clock, a), (1_016, None));
    }

    #[test]
    fn a_report_off_a_transport_leaves_the_second_time_owed() {
        let mut clock = TransportClock::default();
        clock.transport_updated(0x10, 1_000);
        clock.transport_updated(0x20, 7_000);
        clock.ride(0x10);
        clock.ride(0x20);
        clock.ride(0);
        assert_eq!(clock.fill(None), None);
        let t = clock.fill(deck_pose(0x20)).expect("a block").time;
        assert_eq!((t.now, t.previous), (7_000, Some(1_000)));
    }

    #[test]
    fn the_tick_gives_the_clock_the_ridden_decks_cycle_time() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(CurrentMap(0));
        world.insert_resource(crate::player::Player::default());
        let deck = world
            .spawn((
                Guid(0x1F),
                Transport::rising(),
                TransportAnchor {
                    progress_ms: 400,
                    at: Instant::now(),
                },
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        let cycle = |world: &World| {
            let anchor = world.get::<TransportAnchor>(deck).unwrap();
            world.get::<Transport>(deck).unwrap().cycle_ms(anchor)
        };
        let before = cycle(&world);
        world.run_system_once(tick_transports).expect("ticks");
        let after = cycle(&world);
        let mut player = world.resource_mut::<crate::player::Player>();
        let (now, previous) = filled(&mut player.transport_clock, 0x1F);
        assert!(
            (before..=after).contains(&now),
            "{before} <= {now} <= {after}"
        );
        assert_eq!(previous, None);
    }
}
