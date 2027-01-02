//! The player's body on 12340's movement layer ([`benilla_movement`]): the movement block the
//! input verbs drive, the frame's update over the streamed world's facet query (`0x7a5f20`), and
//! the unit's side of a move ([`PlayerUnit`]), which records what the move asks of the rest of the
//! client for the controller to carry out after it.

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::block::MoveBlock;
use benilla_movement::flags as mf;
use benilla_movement::gather::Gather;
use benilla_movement::lists::FacetLists;
use benilla_movement::math::{Bounds, Matrix, Vec2 as MVec2, Vec3 as MVec3};
use benilla_movement::matrix::{affine_inverse, transform};
use benilla_movement::query::Mover;
use benilla_movement::resolve::{Executed, Resolve, StepEvents, Unit};
use benilla_movement::verbs::Speed;
use benilla_movement::world::FacetSource;
use bevy::prelude::*;

use crate::units::creature_anim::move_event::Repicks;
use crate::units::creature_anim::FallStart;

/// Every movement send sets the heartbeat's deadline this far past its own time (`0x6e9b95`).
pub(super) const HEARTBEAT_MS: u32 = 500;

/// The body's movement state across frames: the block, the facet lists its gathers cache, the
/// clock of its last update, the heartbeat's deadline and the input it last turned into verbs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Driven {
    pub(crate) block: MoveBlock,
    pub(super) lists: FacetLists,
    /// The client time the last update ran to, ms; `None` before the first.
    pub(crate) last_ms: Option<u32>,
    /// When the next heartbeat is due, ms (`[globals+0x13c]`).
    pub(super) deadline: u32,
    /// The position and facing the block last wrote to `Player`, to tell a write from elsewhere.
    pub(super) wrote: Option<(Vec3, f32)>,
    /// The server's path on the body (`+0xbc`), `None` once it ends: the unit we drive drops it
    /// with its end (`0x6eae70` -> `0x98b730`).
    pub(crate) path: Option<benilla_movement::spline::Path>,
    /// The move events the input's calls queued (`[movement+0x13c]`, `0x6ec090`).
    pub(crate) queue: super::move_queue::MoveQueue,
    /// The move events since the body's last write that re-pick its base (`0x73ac30`).
    pub(super) repick: Repicks,
    /// The last update took the body off the movers list (`0x6f0b78` -> `0x6eaf50` ->
    /// `0x79f820`): nothing kept it moving. It is listed again by a queued event, a path, the
    /// create or the hand-over's activation (`0x7b5020` at each), and a new body starts listed.
    pub(crate) unlisted: bool,
    /// The last frame's walk over the movers list (`0x6f13e0`) passed the body over, unlisted,
    /// so no update of it ran and no swim decision or flight status check ended one (`0x6f147f`
    /// -> `0x6f0bba` -> `0x73ab20`).
    pub(crate) passed_over: bool,
}

/// One transport the body may ride: its guid, its matrix in world space, and its collision box in
/// its own frame.
#[derive(Clone, Debug)]
pub(super) struct Deck {
    pub(super) guid: u64,
    pub(super) entity: Entity,
    /// Its yaw as the deck carry reads it.
    pub(super) yaw: f32,
    pub(super) matrix: Matrix,
    /// Its hull, deck-local, which `0x74b5e0` tests; `None` for one whose model is not read.
    pub(super) hull: Option<crate::game_world::transport::TransportHull>,
}

/// The transports in the world this frame: the objects flagged one (`0x712f20`).
pub(super) fn decks(transports: &super::TransportQuery) -> Vec<Deck> {
    transports
        .iter()
        .filter(|(.., store)| super::is_transport(store))
        .map(|(t, guid, hull, entity, _)| Deck {
            guid: guid.0,
            entity,
            yaw: t.rotation.to_euler(EulerRot::YXZ).0,
            matrix: deck_matrix(t),
            hull: hull.cloned(),
        })
        .collect()
}

/// A transport's matrix, the frame its riders move in: its turn, pitch and roll, then its position,
/// as its faces' (`0x74b4c0` -> `0x712ee0`, filled at `0x713608` and `0x713616`).
pub(crate) fn deck_matrix(t: &Transform) -> Matrix {
    crate::game_world::facet_objects::world_object_matrix(t)
}

/// What a move asked of the unit, in the order it asked.
#[derive(Clone, Debug, Default)]
pub(super) struct Asked {
    /// Ms given up: the frame cap's and a failed gather's (`0x6e9b20`).
    pub(super) skipped: u32,
    /// A fall ended on the ground: reset the server's fall (`0x6e9270`).
    pub(super) fall_reset: bool,
    /// The transport changed, to this guid (zero for none).
    pub(super) transport: Option<u64>,
    /// The landing's drop from the fall's highest point and whether it is soft.
    pub(super) landing: Option<(f64, bool)>,
    /// What started the fall under way, from the last frame's on: a jump or a knockback sets it, a
    /// landing ends it.
    pub(super) fall: Option<FallStart>,
    /// The landing goes out as `MSG_MOVE_FALL_LAND` in place of the step's move message.
    pub(super) fall_land: bool,
    /// A step started a fall or its far latch (`0x6eb311`).
    pub(super) fell: bool,
    /// The path ran out and was dropped: its id, owed back in `CMSG_MOVE_SPLINE_DONE` with the
    /// block it left (`0x6eae70` -> `0x71f210`).
    pub(super) spline_done: Option<(u32, MoveBlock)>,
    /// The update's messages in their order: each heartbeat (`0x6f0b4d`) and each the move
    /// sender sent for a queued event (`0x6ef860` -> `0x7413f0`), with the status it carried.
    pub(super) ran: Vec<super::movement_net::Outgoing>,
    /// The executor stopped behind a flight report or an ack that syncs the mover at this time,
    /// for the mover sync it runs (`0x5fbbc0` at `0x741659`, `0x74167a`, `0x7415ce`) before it
    /// goes on.
    pub(super) sync_at: Option<u32>,
    /// The sync is a teleport ack's, which clears the input's halted bits first (`0x5f95e0` at
    /// `0x7415bf`).
    pub(super) sync_halts: bool,
    /// A knockback launched the body (`0x6e9ff0`), which takes `CAN_FLY` with it.
    pub(super) launched: bool,
    /// Messages of [`Self::ran`] already sent ahead of a mover sync, and whether a jump was one.
    pub(super) sent_early: bool,
    pub(super) jumped_early: bool,
    /// The mover's pitches at each pitch stop's input-control callback (`0x5fb510` at `0x6f0039`),
    /// in execution order: each clears the stored target and raises `VEHICLE_ANGLE_UPDATE`.
    pub(super) angle_reports: Vec<f32>,
    /// The update ended by taking the body off the movers list (`0x6f0b78`).
    pub(super) unlisted: bool,
}

/// The unit's side of the player's move.
pub(super) struct PlayerUnit<'a> {
    pub(super) asked: &'a mut Asked,
    pub(super) deadline: &'a mut u32,
    pub(super) decks: &'a [Deck],
    /// The events that re-pick the unit's base ([`Driven::repick`]).
    pub(super) repick: &'a mut Repicks,
    /// The server's path on the body.
    pub(super) path: &'a mut Option<benilla_movement::spline::Path>,
    /// Where a final facing's target stands.
    pub(super) target: &'a dyn Fn(u64) -> Option<MVec3>,
    /// Whether liquid stands at a world point, the unit's object's query (`0x77f1e0`).
    pub(super) liquid: &'a dyn Fn(Vec3) -> bool,
    /// Whether an object of any kind holds a guid (`0x4d4db0` with mask 1, `0x71c61b`).
    pub(super) present: &'a dyn Fn(u64) -> bool,
    /// The mover's queued events, which run in this update (`0x6ef860`); `None` while a path
    /// holds the mover, whose update skips its time and leaves them queued (`0x6f1421`).
    pub(super) events: Option<&'a mut super::move_queue::MoveQueue>,
    /// The unit's passenger record waits on its vehicle's transition anim (`0x200`, set at
    /// `0x748073`): the executor stops at a due event and runs none (`0x6ef8a0`-`0x6ef8bc`).
    pub(super) waiting: bool,
    /// The executor stopped on that wait (`0x6f081c`, its 2).
    pub(super) waited: bool,
    /// The packet clock less the movement clock, ms, which puts a message's time on it.
    pub(super) packet_offset: u32,
    /// The move sender's memory between its messages.
    pub(super) send: super::movement_net::SendMemory<'a>,
    /// The mover's second word, which every status carries (`0x987153`).
    pub(super) flags2: u16,
    /// A vehicle seat, whose transport tail every status carries in place of a deck's.
    pub(super) seat: Option<super::state::SeatHold>,
    /// The unit is the mover (`[0xca1238]`), which none is out of control.
    pub(super) mover: bool,
}

impl PlayerUnit<'_> {
    /// Path `id`, stopped: the mover's is dropped with its done owed, any other's stays, marked
    /// `0x400` (`0x6eaecb`).
    fn owe_done(&mut self, b: &mut MoveBlock, id: u32) {
        if self.mover {
            *self.path = None;
            self.asked.spline_done = Some((id, drop_path(b)));
        }
    }

    fn deck(&self, guid: u64) -> Option<&Deck> {
        self.decks.iter().find(|d| d.guid == guid)
    }

    /// The status a message sent at `time` carries from block `b` (`0x71f0c0`).
    fn status(&self, b: &MoveBlock, time: u32) -> super::movement_net::WireStatus {
        use std::f32::consts::TAU;
        let deck = self.deck(b.transport);
        let deck_facing = deck.map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]));
        let flags =
            super::movement_net::outbound_flags(b.flags, b.transport != 0 || self.seat.is_some());
        let facing = b.facing + deck_facing;
        let transport = self.seat.map(|s| s.tail(facing)).or_else(|| {
            deck.map(|d| benilla_protocol::TransportPose {
                guid: d.guid,
                pos: benilla_protocol::wire::Vector3d {
                    x: b.position.x,
                    y: b.position.y,
                    z: b.position.z,
                },
                orientation: (facing - d.yaw).rem_euclid(TAU),
                seat: -1,
                time: Default::default(),
            })
        });
        super::movement_net::WireStatus {
            flags,
            pos: bevy_to_wow(world_of(b, self.decks)),
            facing: facing.rem_euclid(TAU),
            pitch: if super::movement_net::pitches(flags, self.flags2) {
                b.pitch
            } else {
                0.0
            },
            fall_time: b.fall_time_ms,
            jump: (b.flags & mf::FALLING != 0).then_some(benilla_protocol::JumpInfo {
                zspeed: b.fall_velocity,
                cos_angle: b.move_dir_2d.x,
                sin_angle: b.move_dir_2d.y,
                xy_speed: b.current_speed,
            }),
            transport,
            time: Some(time.wrapping_add(self.packet_offset)),
        }
    }

    /// `0x6eba60` on our body as its gravity changes: off, its fall stops and lands (`0x6ebafc`),
    /// with no landing report (`0x73d3d0`); on, a fall is tried.
    fn gravity_changed(&mut self, b: &mut MoveBlock) {
        let (old, jumped) = (b.flags, b.falls_with_speed());
        crate::net::gravity_state_changed(b);
        // The word without its gravity bit (`0x6ebacd`).
        self.repick.stepped(old & !mf::DISABLE_GRAVITY, b, jumped);
        if old & mf::FALLING != 0 && b.flags & mf::FALLING == 0 {
            self.asked.fall = None;
            self.asked.landing = Some((benilla_movement::fall::drop_below_apex(b), b.lands_soft()));
        }
    }

    /// A path of the flags `path` is over, a parabolic one's arc with it.
    fn arc_over(&mut self, path: u32) {
        if path & benilla_movement::spline::PARABOLIC != 0 {
            self.asked.fall = None;
        }
    }

    /// The executor over the events due at `time` (`0x6ef860`), in queue order: a movement event
    /// under the block's hold, a root or a pending root is dropped unsent (`0x6ef927`,
    /// `0x6ef967`, `0x6ef98f`); any other runs its verb on the block, and one whose verb ran goes
    /// to the move sender (`0x7413f0`) with the status it left, a message sent setting the
    /// heartbeat's deadline from its time (`0x6e9b70` at `0x71f1d7`). The ascent's, its stop's,
    /// the jump's and the flight start's sends wait on their verbs (`0x6efbce`, `0x6efc3f`,
    /// `0x6efcd6`, `0x6f03e2`). An event that sends nothing but starts the body moving sets the
    /// deadline itself (`0x6f07b0`). A server's event is applied to the block and acked from the
    /// status it left ([`Self::run_server`]). A flight report, a root's or unroot's ack and a
    /// teleport's stop the executor for the mover sync they run (`0x741659`, `0x74167a`,
    /// `0x7415ce`), which [`Asked::sync_at`] hands the caller.
    pub(super) fn run_events(&mut self, b: &mut MoveBlock, time: u32) {
        use super::move_queue::MoveEvent as E;
        /// The flags of a body moving, falling or climbing (`0x6f079b`).
        const MOVES: u32 = 0x00c0_100f;
        loop {
            // `0x6ef894`-`0x6ef89a`: the head must be due; then a waiting passenger leaves the
            // whole queue for a later update (`0x6ef8a0`-`0x6ef8bc` -> `0x6f081c`).
            if self.waiting && self.events.as_deref().is_some_and(|q| q.due(time)) {
                self.waited = true;
                return;
            }
            // A teleport whose tail names a transport not in view waits the same way, the queue
            // whole (`0x6ef8c2`-`0x6ef8d3`, `0x71c600`).
            let head = self.events.as_deref().and_then(|q| q.due_head(time));
            if let Some(super::move_queue::Queued {
                event: E::Server(super::movement_net::OwedAck::Teleport(t)),
                ..
            }) = head
            {
                if t.transport.is_some_and(|(g, ..)| !(self.present)(g)) {
                    self.waited = true;
                    return;
                }
            }
            let Some(e) = self.events.as_deref_mut().and_then(|q| q.pop_due(time)) else {
                return;
            };
            let held = b.flags & 0x200 != 0;
            let rooted = b.flags & (mf::ROOT | mf::PENDING_ROOT) != 0;
            if e.event.is_movement() && (held || rooted) {
                continue;
            }
            if let E::Server(ack) = e.event {
                // A knockback is dropped under the hold with the movement events (`0x6ef927`).
                if matches!(ack, super::movement_net::OwedAck::Knock(_)) && held {
                    continue;
                }
                // A time sync under the hold first lets it go: the bit cleared, a fall tried, the
                // unroot's unsent ack whose mover sync runs (`0x6f05d2`-`0x6f061c`, `0x74167a`), the
                // heartbeat re-armed (`0x6f0629`); the answer goes once the sync has run.
                if matches!(ack, super::movement_net::OwedAck::TimeSync { .. }) && held {
                    b.flags &= !0x200;
                    b.start_falling_unless_free();
                    *self.deadline = time.wrapping_add(HEARTBEAT_MS);
                    if let Some(q) = self.events.as_deref_mut() {
                        q.push_front(e);
                    }
                    self.asked.sync_at = Some(time);
                    return;
                }
                if self.run_server(b, ack, time) {
                    return;
                }
                continue;
            }
            // `0x6ef860`'s pitch-to-angle case (`0x36`): the stop at the angle is queued or
            // re-timed first (`0x6ef7a0`), then the pitch starts upward or downward and sends
            // its start message.
            if let E::PitchToAngle(target) = e.event {
                let (stop_time, up) = b.pitch_to_angle_stop(time, target);
                if let Some(q) = self.events.as_deref_mut() {
                    if !q.requeue_stop_pitch_at_angle(stop_time) {
                        q.enqueue(super::move_queue::Queued {
                            time: stop_time,
                            event: E::StopPitchAtAngle,
                        });
                    }
                }
                b.start_pitch(up);
                let st = self.status(b, time);
                let sent = self.send.send_queued_event(
                    &mut self.asked.ran,
                    self.flags2,
                    E::StartPitch { up },
                    st,
                    time,
                );
                if sent {
                    *self.deadline = time.wrapping_add(HEARTBEAT_MS);
                }
                continue;
            }
            let before = b.flags;
            let mut sent = false;
            let decks = self.decks;
            let liquid = self.liquid;
            // The leave halts first, its stops told ahead of it (`0x6f06ab`, `0x6f06d2`).
            if matches!(e.event, E::LeaveVehicle { .. }) {
                self.repick.halted(before, b.move_speed(false) as f32);
            }
            let ran = match run_case(b, e.event, |b| liquid(world_of(b, decks))) {
                Case::Ran => true,
                Case::Not => false,
                Case::Sank => {
                    self.heartbeat(b, time);
                    sent = true;
                    false
                }
            };
            if ran {
                self.repick.event(e.event.repicks(b.flags));
                if e.event == E::Jump {
                    self.asked.fall = Some(FallStart::Jump(time));
                }
                let st = self.status(b, time);
                sent = self.send.send_queued_event(
                    &mut self.asked.ran,
                    self.flags2,
                    e.event,
                    st,
                    time,
                );
                if sent {
                    *self.deadline = time.wrapping_add(HEARTBEAT_MS);
                }
            }
            if !sent && b.flags & MOVES != 0 && before & MOVES == 0 {
                *self.deadline = time.wrapping_add(HEARTBEAT_MS);
            }
            // `0x6f0001`-`0x6f0039`: a pitch stop, wherever it came from, runs the input
            // control's stop callback (`0x5fb510`) once the message went.
            if matches!(e.event, E::StopPitch | E::StopPitchAtAngle) {
                self.asked.angle_reports.push(b.pitch);
            }
            if ran && matches!(e.event, E::Fly { .. }) {
                self.asked.sync_at = Some(time);
                return;
            }
        }
    }
}

/// What an input event's case did to the block ([`run_case`]).
pub(super) enum Case {
    /// Its verb ran: the event goes to the move sender.
    Ran,
    /// It changed nothing to send.
    Not,
    /// A fall started where the event sends none of its own: a pitch set sank a still water
    /// walker into liquid, or the activation's fall began; a heartbeat goes in its place.
    Sank,
}

/// One input event's case as the executor runs it on its unit's block (`0x6ef860`), the send left
/// to the caller. `liquid` answers whether the block stands in liquid. `0x6e9380`: a set that
/// sinks a still water walker (`0x989bc0`'s return) sends no set; with liquid at the body
/// (`0x77f1e0` at `0x6e93eb`) and a fall started (`0x98b710` at `0x6e93f9`), a heartbeat goes in
/// its place (`0x71f0c0` at `0x6e9422`).
pub(super) fn run_case(
    b: &mut MoveBlock,
    event: super::move_queue::MoveEvent,
    liquid: impl FnOnce(&MoveBlock) -> bool,
) -> Case {
    use super::move_queue::MoveEvent as E;
    let ran = match event {
        E::Start { forward } => {
            b.start_move(forward, false);
            true
        }
        E::Stop => {
            b.stop_move();
            true
        }
        E::StartStrafe { left } => {
            b.start_strafe(left);
            true
        }
        E::StopStrafe => {
            b.stop_strafe();
            true
        }
        E::StartTurn { left } => {
            b.start_turn(left);
            true
        }
        E::StopTurn => {
            b.stop_turn();
            true
        }
        E::StartPitch { up } => {
            b.start_pitch(up);
            true
        }
        E::StopPitch | E::StopPitchAtAngle => {
            b.stop_pitch();
            true
        }
        E::StartAscend { up } => b.start_vertical(up),
        E::StopAscend => b.stop_vertical(),
        E::Jump => b.start_jump(true),
        E::RunMode { run } => {
            b.set_run_mode(run);
            true
        }
        E::Facing(f) => {
            b.set_facing(f, 0.0);
            true
        }
        E::Pitch(p) => {
            if !b.set_pitch(p) {
                return Case::Ran;
            }
            if liquid(b) && b.start_falling_unless_free() {
                return Case::Sank;
            }
            false
        }
        E::Fly { on: true } => b.start_flight(),
        E::Fly { on: false } => {
            b.stop_flying();
            true
        }
        // `0x6efc78`: a fall tried, and a heartbeat sent once it starts (`0x6efcbc`).
        E::FallTry => {
            if b.start_falling_unless_free() {
                return Case::Sank;
            }
            false
        }
        // Halted unsent, then told (`0x6f06ab`, `0x6f06d2`).
        E::LeaveVehicle { .. } => {
            b.halt();
            true
        }
        E::Server(_) | E::PitchToAngle(_) => false,
    };
    if ran {
        Case::Ran
    } else {
        Case::Not
    }
}

impl PlayerUnit<'_> {
    /// One server's event as the executor runs it (`0x6ef860`): its change to the block, then its
    /// ack through the move sender with the status it left (`0x7413f0`), which re-arms the
    /// heartbeat (`0x6e9b70` at `0x71f1d7`) and sends the deferred starts behind it (`0x721c20`
    /// at `0x741557`). Whether the executor stops for the mover sync the ack runs: a root's or
    /// unroot's (`0x74167a`) and a teleport's (`0x7415ce`).
    fn run_server(
        &mut self,
        b: &mut MoveBlock,
        ack: super::movement_net::OwedAck,
        time: u32,
    ) -> bool {
        use super::movement_net::OwedAck as A;
        use benilla_protocol::{MoveMode as M, SpeedKind as K};
        // The answer goes straight out, not through the move sender (`0x6e9bb0` at `0x6f0638`,
        // and in the flush, the hold bit dropped first, `0x6ed60f`-`0x6ed62b`).
        if let A::TimeSync { .. } = ack {
            b.flags &= !0x200;
            let st = self.status(b, time);
            self.asked.ran.push(super::movement_net::Outgoing {
                kind: super::movement_net::Sent::Ack(ack),
                status: st,
                flags2: self.flags2,
            });
            return false;
        }
        match ack {
            A::Speed(s) => {
                let which = match s.kind {
                    K::Walk => Some(Speed::Walk),
                    K::Run => Some(Speed::Run),
                    K::RunBack => Some(Speed::RunBack),
                    K::Swim => Some(Speed::Swim),
                    K::SwimBack => Some(Speed::SwimBack),
                    K::Flight => Some(Speed::Flight),
                    K::FlightBack => Some(Speed::FlightBack),
                    K::TurnRate => {
                        b.turn_rate = s.speed;
                        None
                    }
                    K::PitchRate => {
                        b.pitch_rate = s.speed;
                        None
                    }
                };
                if let Some(which) = which {
                    b.change_speed(which, s.speed);
                }
            }
            // The block's height (`0x6e9600` at `0x6f075f`).
            A::Height(h) => b.collision_height = h.height,
            A::Mode { msg, .. } => match (msg.mode, msg.apply) {
                (M::Root, true) => b.try_root(),
                // Our active mover's unroot tries a fall (`0x98c550` at `0x6f0574`).
                (M::Root, false) => b.un_root(true),
                (M::WaterWalk, true) => b.flags |= mf::WATER_WALKING,
                // A land walk tries a fall for our active mover (`0x98b710` at `0x6f048f`).
                (M::WaterWalk, false) => {
                    b.flags &= !mf::WATER_WALKING;
                    b.start_falling_unless_free();
                }
                (M::Hover, true) => b.flags |= mf::HOVER,
                // A hover revoke starts the fall, far at once (`0x6e9934`, `0x6e994c`).
                (M::Hover, false) => {
                    if b.flags & mf::HOVER != 0 {
                        b.flags &= !mf::HOVER;
                        b.start_falling_unless_free();
                        if b.flags & mf::FALLING != 0 {
                            b.flags |= mf::FALLING_FAR;
                        }
                    }
                }
                (M::FeatherFall, on) => b.feather_fall(on),
                // A change moves the anchors (`0x98b310`), then stops the fall or tries one
                // (`0x6f0052`, `0x6f0088`).
                (M::DisableGravity, on) => {
                    if (b.flags & mf::DISABLE_GRAVITY != 0) != on {
                        b.flags ^= mf::DISABLE_GRAVITY;
                        b.update_anchors(false);
                        self.gravity_changed(b);
                    }
                }
                (M::CanFly, true) => b.flags |= mf::CAN_FLY,
                // A revoke ends a flight in progress (`0x98c240` at `0x6f03bc`), with no report.
                (M::CanFly, false) => {
                    if b.flags & mf::FLYING != 0 {
                        b.stop_flying();
                    }
                    b.flags &= !mf::CAN_FLY;
                }
                (M::SwimFlyTransition, on) => {
                    let bit = benilla_protocol::messages::FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY;
                    b.flags2 = if on { b.flags2 | bit } else { b.flags2 & !bit };
                    self.flags2 = b.flags2;
                }
            },
            // The launch (`0x6e9ff0` at `0x6f027e`).
            A::Knock(k) => {
                let l = k.launch;
                b.launch(MVec2::new(l.cos_angle, l.sin_angle), l.xy_speed, l.zspeed);
                self.asked.launched = true;
                self.asked.fall = Some(FallStart::Knockback(time));
            }
            // A teleport is applied at its receipt; the executor sends its echo.
            A::Teleport(_) => {}
            A::TimeSync { .. } => {}
        }
        self.repick.event(ack.repicks(b.flags));
        let st = self.status(b, time);
        self.send
            .send_ack(&mut self.asked.ran, self.flags2, ack, st);
        *self.deadline = time.wrapping_add(HEARTBEAT_MS);
        let syncs = matches!(ack, A::Mode { msg, .. } if msg.mode == M::Root)
            || matches!(ack, A::Teleport(_));
        if syncs {
            self.asked.sync_at = Some(time);
            self.asked.sync_halts = matches!(ack, A::Teleport(_));
        }
        syncs
    }
}

/// The executor over `player`'s queue at `time` (`0x6ef860`), off any deck: the messages it sent,
/// and whether it stopped behind a flight report's sync.
#[cfg(test)]
pub(super) fn run_queue(
    player: &mut super::Player,
    time: u32,
) -> (Vec<super::movement_net::Outgoing>, bool) {
    run_queue_over(player, time, &|_| false)
}

/// Puts our mover at rest at the WoW point `at`, in our hands.
#[cfg(test)]
pub(crate) fn stand_at(player: &mut super::Player, at: [f32; 3]) {
    let b = &mut player.driven.block;
    b.position = MVec3::new(at[0], at[1], at[2]);
    (b.collision_radius, b.collision_height) = (0.3889, 2.0278);
    b.update_anchors(false);
    player.pos = wow_to_bevy(at);
    player.active = true;
}

/// One frame of our mover's update with no input, as the controller runs it over `world`: what its
/// events sent.
#[cfg(test)]
pub(crate) fn idle_update(
    player: &mut super::Player,
    now_ms: u32,
    world: &mut dyn FacetSource,
) -> Vec<benilla_session::net::MoveKind> {
    let mut run = Run {
        now_ms,
        held: false,
        mover: Mover {
            locally_controlled: true,
            active_mover: true,
            ghost: false,
        },
        asked: Asked {
            fall: player.fall,
            ..Default::default()
        },
        events: true,
        waiting: false,
        packet_offset: 0,
        flags2: player.modes.flags2,
        seat: player.seat,
        stage: Stage::Start,
    };
    let p = player;
    let send = super::movement_net::SendMemory {
        angles: &mut p.reported_angles,
        told_falling: &mut p.told_falling,
        turn: &mut p.deferred_turn,
        pitch: &mut p.deferred_pitch,
    };
    let done = p
        .driven
        .step(&mut run, &[], world, &|_| None, &|_| false, &|_| true, send);
    assert!(done, "nothing in it syncs the mover");
    p.fall = run.asked.fall;
    p.pos = p.driven.world_pos(&[]);
    let sent = run.asked.ran.iter().filter_map(|o| match o.kind {
        super::movement_net::Sent::Move(kind) => Some(kind),
        _ => None,
    });
    sent.collect()
}

/// [`run_queue`] over a world whose liquid `liquid` answers.
#[cfg(test)]
pub(super) fn run_queue_over(
    player: &mut super::Player,
    time: u32,
    liquid: &dyn Fn(Vec3) -> bool,
) -> (Vec<super::movement_net::Outgoing>, bool) {
    let (ran, stopped, _) = run_queue_among(player, time, liquid, &[], &|_| false);
    (ran, stopped)
}

/// [`run_queue_over`] among `decks` and the objects `present` holds, with whether the executor
/// waited (`0x6f081c`).
#[cfg(test)]
pub(super) fn run_queue_among(
    player: &mut super::Player,
    time: u32,
    liquid: &dyn Fn(Vec3) -> bool,
    decks: &[Deck],
    present: &dyn Fn(u64) -> bool,
) -> (Vec<super::movement_net::Outgoing>, bool, bool) {
    let flags2 = player.modes.flags2;
    let p = player;
    let d = &mut p.driven;
    let mut asked = Asked::default();
    let mut unit = PlayerUnit {
        asked: &mut asked,
        deadline: &mut d.deadline,
        decks,
        repick: &mut d.repick,
        path: &mut d.path,
        target: &|_| None,
        liquid,
        present,
        events: Some(&mut d.queue),
        waiting: false,
        waited: false,
        packet_offset: 0,
        send: super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        },
        flags2,
        seat: None,
        mover: true,
    };
    unit.run_events(&mut d.block, time);
    let waited = unit.waited;
    let stopped = asked.sync_at.is_some();
    (asked.ran, stopped, waited)
}

/// One server's event as the outgoing mover's flush runs it (`0x6ed0f0` at `0x6ed84e`): applied
/// to the block and acked through the move sender (`0x6ed703` -> `0x6ed70a`) at the last update's
/// time (`0x6ed0fd`, stored at `0x6f1502`). What it asked: the ack sent, and the mover sync a root's,
/// unroot's or teleport's ack runs (`0x74167a`, `0x7415ce`).
pub(super) fn flush_server(
    player: &mut super::Player,
    ack: super::movement_net::OwedAck,
    time: u32,
    decks: &[Deck],
    packet_offset: u32,
) -> Asked {
    let flags2 = player.modes.flags2;
    let seat = player.seat;
    let p = player;
    let d = &mut p.driven;
    let mut asked = Asked::default();
    let mut unit = PlayerUnit {
        asked: &mut asked,
        deadline: &mut d.deadline,
        decks,
        repick: &mut d.repick,
        path: &mut d.path,
        target: &|_| None,
        // The flush runs the server's events alone, never a pitch set.
        liquid: &|_| false,
        // Nor the executor's wait.
        present: &|_| true,
        events: None,
        waiting: false,
        waited: false,
        packet_offset,
        send: super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        },
        flags2,
        seat,
        mover: true,
    };
    unit.run_server(&mut d.block, ack, time);
    asked
}

/// A change of the block's transport onto one (`0x6ec400`, past `0x6ec647`) stops a swim on it by
/// the raw verb, with no message of its own (`0x6ec717`-`0x6ec722` -> `0x98bff0`), once the block
/// is in the new frame (`0x98ba20` at `0x6ec661`) and before the transport is stored (`0x6ec778`):
/// SWIMMING and the climb end, the pitch with its bits unless the second word keeps them, and a
/// body neither falling nor free, nor rooted, starts to fall from rest (`0x98c019` -> `0x988370`).
/// The change's own message then carries that word. A change to none stops nothing.
pub(crate) fn board_stops_swim(b: &mut MoveBlock, target: u64) {
    if target != 0 && b.flags & mf::SWIMMING != 0 {
        b.stop_swim();
    }
}

/// Puts a block on the transport `target`, or off any for zero (`0x6ec400`): out of the old one's
/// frame by its matrix `off` (`0x98c730`), into the new one's by the inverse of `onto`
/// (`0x98ba20`), each carrying the position, the facing and the move's state, and a swim stopped
/// on boarding ([`board_stops_swim`]).
pub(crate) fn change_transport(
    b: &mut MoveBlock,
    off: Option<&Matrix>,
    target: u64,
    onto: Option<&Matrix>,
) {
    if let Some(m) = off {
        b.change_frame(m, matrix_yaw(m));
    }
    if let Some(m) = onto {
        b.change_frame(&affine_inverse(m), -matrix_yaw(m));
    }
    board_stops_swim(b, target);
    b.transport = target;
    b.boarded = target != 0;
    b.update_anchors(false);
}

/// The facing a transport's matrix turns by.
pub(crate) fn matrix_yaw(m: &Matrix) -> f32 {
    m.rows[0][1].atan2(m.rows[0][0])
}

impl Unit for PlayerUnit<'_> {
    /// `0x6ec7b0`: leaving is refused while the body stands inside its transport's hull
    /// (`0x74b5e0`), which one not read has not; a facet of a transport boards it, any other leaves
    /// (`0x6f0c70`), the position carried between the two frames, and a swim stopped on boarding
    /// ([`board_stops_swim`]).
    fn set_transport(&mut self, b: &mut MoveBlock, id: u64) -> bool {
        let target = if self.deck(id).is_some() { id } else { 0 };
        if target == b.transport {
            return false;
        }
        if target == 0 {
            if let Some(d) = self.deck(b.transport) {
                let p = b.position;
                let kept = d.hull.as_ref().is_some_and(|h| h.contains([p.x, p.y, p.z]));
                if kept {
                    return false;
                }
            }
        }
        change_transport(
            b,
            self.deck(b.transport).map(|d| &d.matrix),
            target,
            self.deck(target).map(|d| &d.matrix),
        );
        self.asked.transport = Some(target);
        true
    }

    fn skip_time(&mut self, _: &MoveBlock, ms: u32) {
        self.asked.skipped = self.asked.skipped.wrapping_add(ms);
        *self.deadline = self.deadline.wrapping_add(ms);
    }

    fn heartbeat_deadline(&self) -> u32 {
        *self.deadline
    }

    fn delay_heartbeat(&mut self, ms: u32) {
        *self.deadline = self.deadline.wrapping_add(ms);
    }

    fn heartbeat(&mut self, b: &MoveBlock, time: u32) {
        let status = self.status(b, time);
        self.send.record(&status, self.flags2);
        self.asked.ran.push(super::movement_net::Outgoing {
            kind: super::movement_net::Sent::Move(benilla_session::net::MoveKind::Heartbeat),
            status,
            flags2: self.flags2,
        });
        *self.deadline = time.wrapping_add(HEARTBEAT_MS);
    }

    fn fall_reset(&mut self, _: &MoveBlock, _: u32) {
        self.asked.fall_reset = true;
    }

    /// `0x6eb3b0`: the block's part; the input's own stop update needs nothing here, as the
    /// verbs read the held keys again next frame.
    fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
        b.apply_pending().0 != 0
    }

    /// `0x6f0b74`: with no flag keeping the body moving, the update takes it off the movers list
    /// (`0x6eaf50` with 1), which stops a live path on it (`0x6eae70`): dropped, a fall tried and
    /// its done owed, as when it runs out. A path on a block that never moves (our create's, with
    /// `SPLINE_ENABLED` alone) ends here, else it would hold the input for good (`0x5fa060`).
    /// A hoverer stays listed until it stands at its height, which this side cannot measure: it
    /// keeps its path.
    fn run_commands(&mut self, b: &mut MoveBlock, time: u32) -> Executed {
        if self.events.is_some() {
            self.run_events(b, time);
            // `0x6f081c`: a passenger waiting on its vehicle stops the update, still listed.
            if self.waited {
                return Executed::Stopped;
            }
            // `0x6f082a`: events still queued keep the mover listed.
            if self.events.as_deref().is_some_and(|q| !q.is_empty()) {
                return Executed::Listed;
            }
        }
        if b.flags & (mf::KEEPS_LISTED | mf::HOVER) != 0 {
            return Executed::Listed;
        }
        if let Some(p) = self.path.as_mut().filter(|p| p.live()) {
            let (id, flags) = (p.id, p.flags);
            p.stop(b);
            self.repick.path_stopped(flags, b);
            self.arc_over(flags);
            self.owe_done(b, id);
        }
        self.asked.unlisted = true;
        Executed::Unlisted
    }

    fn yields(&mut self) -> bool {
        self.asked.sync_at.is_some()
    }

    fn traces_frames(&self) -> bool {
        super::move_trace::frames_on()
    }

    /// The head of the queue, which the update cuts its span at (`0x6f0a5e`); our events carry
    /// no status to blend toward.
    fn queued(&self) -> Option<benilla_movement::blend::Status> {
        let time = self.events.as_deref()?.head_time()?;
        Some(benilla_movement::blend::Status {
            time,
            ..Default::default()
        })
    }

    fn spline_point(&mut self, b: &mut MoveBlock, time: u32, _ms: u32) -> Option<MVec3> {
        self.path.as_mut()?.plot(b, time)
    }

    /// `0x6e9cfb`: a parabolic path leaving the ground is the jump event.
    fn spline_jumped(&mut self, _: &MoveBlock, time: u32) {
        self.asked.fall = Some(FallStart::Jump(time));
    }

    fn framed(
        &mut self,
        before: &MoveBlock,
        time: u32,
        ms: u32,
        delta: MVec3,
        after: &MoveBlock,
        f: &benilla_movement::frame::Frame,
    ) {
        super::move_trace::frame(before, time, ms, delta, after, f.used);
    }

    /// `0x6eb0b0` for the unit the client moves: a path that ran out finishes and, ours, is
    /// dropped with its done owed; a fall's end, a transport change and a start of a fall are
    /// recorded for the stream and the animation.
    fn step_events(&mut self, b: &mut MoveBlock, e: &StepEvents) {
        // `0x6eb0b6`: only a step with no ms left finishes the path.
        if let Some(p) = self.path.as_mut().filter(|_| e.left == 0) {
            if p.finish(b, |g| (self.target)(g)).is_some() {
                let (id, flags) = (p.id, p.flags);
                self.owe_done(b, id);
                self.repick.path_ended(flags, e.flags, b);
                self.arc_over(flags);
            }
        }
        self.repick.stepped(e.flags, b, e.fell_with_speed);
        if e.flags & mf::FALLING != 0 && b.flags & mf::FALLING == 0 {
            // `0x73d3fd`, `0x73d40c`: the landing's softness and its drop, read as it lands.
            self.asked.fall = None;
            self.asked.landing = Some((benilla_movement::fall::drop_below_apex(b), b.lands_soft()));
            // `0x73d4b8`: a landing the server was told a fall ahead of is reported at any drop.
            self.asked.fall_land =
                *self.send.told_falling || benilla_movement::fall::landing_reported(b);
        }
        if (b.flags & mf::FALLING != 0 && e.flags & mf::FALLING == 0)
            || (b.flags & mf::FALLING_FAR != 0 && e.flags & mf::FALLING_FAR == 0)
        {
            self.asked.fell = true;
        }
        // A step out of the water is the jump event, but on a live path (`0x6eb33d`-`0x6eb39b`).
        if e.flags & mf::SWIMMING != 0
            && b.flags & mf::SWIMMING == 0
            && !self
                .path
                .as_ref()
                .is_some_and(benilla_movement::spline::Path::live)
        {
            self.asked.fall = Some(FallStart::Jump(e.time));
            // The mover's is its `MSG_MOVE_JUMP` too, sent at once (`0x6eb39b`).
            if self.mover {
                let st = self.status(b, e.time);
                self.send.send_queued_event(
                    &mut self.asked.ran,
                    self.flags2,
                    super::move_queue::MoveEvent::Jump,
                    st,
                    e.time,
                );
                *self.deadline = e.time.wrapping_add(HEARTBEAT_MS);
            }
        }
    }
}

/// The tail of a stopped path on the unit we drive (`0x6eae70` at `0x6eaefe`): the spline is
/// dropped (`0x98b730`) and a fall tried (`0x98b710`); the block the done reports.
pub(super) fn drop_path(b: &mut MoveBlock) -> MoveBlock {
    b.release_path();
    b.start_falling_unless_free();
    *b
}

/// A block's world position in Bevy space.
pub(super) fn world_of(b: &MoveBlock, decks: &[Deck]) -> Vec3 {
    let p = b.position;
    let w = match decks.iter().find(|d| d.guid == b.transport) {
        Some(d) => transform(p, &d.matrix),
        None => p,
    };
    wow_to_bevy([w.x, w.y, w.z])
}

impl super::Player {
    /// Whether the mover stands strictly inside the box `model` of the object at `matrix`, where the
    /// loss of a floor there may drop it (`0x70e072`-`0x70e12d`): a unit we drive, neither a
    /// passenger of a vehicle or a player (`0x74b8b0`) nor flying.
    pub(crate) fn stands_in(&self, matrix: &Matrix, model: &Bounds) -> bool {
        let driven = self.active && !self.detached && !self.control_lost && !self.reseat;
        let carrier = self
            .seat
            .map_or(self.driven.block.transport, |s| s.pose.guid);
        if !driven
            || crate::units::vehicle::is_vehicle_transport(carrier)
            || self.driven.block.flags & mf::FLYING != 0
        {
            return false;
        }
        let [x, y, z] = bevy_to_wow(self.pos);
        let p = transform(MVec3::new(x, y, z), &affine_inverse(matrix));
        // `0x6cb930`: a point on a face is outside.
        model.min.x < p.x
            && model.min.y < p.y
            && model.min.z < p.z
            && model.max.x > p.x
            && model.max.y > p.y
            && model.max.z > p.z
    }

    /// Queues the mover a fall to try at the time `at` (`0x7189f0` -> `0x6eccf0`): a body at rest
    /// meets the ground in no update, so a floor gone from under it needs one. With a floor still
    /// there the fall lands on it at once.
    pub(crate) fn try_fall(&mut self, at: u32) {
        self.driven.queue.enqueue(super::move_queue::Queued {
            time: at,
            event: super::move_queue::MoveEvent::FallTry,
        });
    }
}

impl Driven {
    /// The body's world position in Bevy space.
    pub(super) fn world_pos(&self, decks: &[Deck]) -> Vec3 {
        world_of(&self.block, decks)
    }

    /// The facing in world space: the block's plus its transport's.
    pub(super) fn world_facing(&self, decks: &[Deck]) -> f32 {
        let deck = decks
            .iter()
            .find(|d| d.guid == self.block.transport)
            .map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]));
        self.block.facing + deck
    }

    /// Puts the body where something other than the move put it: a server's pose or a snap.
    /// The anchors move with it.
    pub(super) fn relocate(&mut self, pos: Vec3, facing: f32, transport: u64, decks: &[Deck]) {
        self.block.transport = transport;
        self.block.boarded = transport != 0;
        let [x, y, z] = bevy_to_wow(pos);
        let mut p = MVec3::new(x, y, z);
        let mut deck_facing = 0.0;
        if let Some(d) = decks.iter().find(|d| d.guid == self.block.transport) {
            p = transform(p, &affine_inverse(&d.matrix));
            deck_facing = d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]);
        }
        self.block.position = p;
        self.block.facing = benilla_movement::verbs::normalize_angle(facing - deck_facing);
        self.block.update_anchors(false);
        self.lists = FacetLists::default();
    }

    /// Puts the body on the transport `guid` names, or off any for zero, whatever it stands in
    /// (`0x6f0c70` -> `0x6ec400`): off the old deck's frame, onto the new one's, the position, the
    /// facing and the move's state carried between them, and a swim stopped on boarding
    /// ([`board_stops_swim`]). A deck not streamed is none. Whether the transport changed
    /// (`0x6f0c8f`).
    pub(super) fn take_transport(&mut self, guid: u64, decks: &[Deck]) -> bool {
        let target = decks.iter().find(|d| d.guid == guid).map_or(0, |d| d.guid);
        let b = &mut self.block;
        if target == b.transport {
            return false;
        }
        let matrix = |guid| decks.iter().find(|d| d.guid == guid).map(|d| &d.matrix);
        change_transport(b, matrix(b.transport), target, matrix(target));
        self.lists = FacetLists::default();
        true
    }

    /// The deck's facing under the body, 0 off one.
    pub(super) fn deck_facing(&self, decks: &[Deck]) -> f32 {
        decks
            .iter()
            .find(|d| d.guid == self.block.transport)
            .map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]))
    }

    /// The server's speeds into the block, each through its change (`0x98a0b0` and siblings).
    pub(super) fn set_speeds(&mut self, s: &benilla_protocol::MoveSpeeds) {
        let b = &mut self.block;
        b.change_speed(Speed::Walk, s.walk);
        b.change_speed(Speed::Run, s.run);
        b.change_speed(Speed::RunBack, s.run_back);
        b.change_speed(Speed::Swim, s.swim);
        b.change_speed(Speed::SwimBack, s.swim_back);
        b.change_speed(Speed::Flight, s.flight);
        b.change_speed(Speed::FlightBack, s.flight_back);
        if s.turn_rate > 0.0 {
            b.turn_rate = s.turn_rate;
        }
        if s.pitch_rate > 0.0 {
            b.pitch_rate = s.pitch_rate;
        }
    }

    /// Runs the frame's update as far as it goes (`0x6f09f0`), from where `run` stands: false
    /// when the executor stopped behind a flight report for its mover sync
    /// ([`Asked::sync_at`]), to go on from there on the next call; true once done, the clock then
    /// at `run`'s time (`0x6f1508`). The first frame only starts the clock, and a frame the settle
    /// hold keeps still moves nothing: each runs the events due with no span moved.
    pub(super) fn step(
        &mut self,
        run: &mut Run,
        decks: &[Deck],
        world: &mut dyn FacetSource,
        target: &dyn Fn(u64) -> Option<MVec3>,
        liquid: &dyn Fn(Vec3) -> bool,
        present: &dyn Fn(u64) -> bool,
        send: super::movement_net::SendMemory<'_>,
    ) -> bool {
        let now = run.now_ms;
        if let Stage::Start = run.stage {
            // The idle moves nothing while the clock has not passed its last run, which it keeps
            // (`0x6f14a2`-`0x6f14aa`).
            let behind = self
                .last_ms
                .is_some_and(|last| (now.wrapping_sub(last) as i32) < 0);
            if behind && !run.held {
                run.stage = Stage::Done;
                return true;
            }
            // The walk reaches only a listed body (`0x6f1410`-`0x6f147f`). Every event queued and
            // every path added lists it (`0x7b5020` in `0x6ec840`-`0x6ef831`, `0x6eb650`), and a
            // moving word or a hover is never let off (`0x6eaf64`, `0x6eaf82`).
            let listed = !self.unlisted
                || !self.queue.is_empty()
                || self
                    .path
                    .as_ref()
                    .is_some_and(benilla_movement::spline::Path::live)
                || self.block.flags & (mf::KEEPS_LISTED | mf::HOVER) != 0;
            self.passed_over = !listed;
            self.unlisted = !listed;
            run.stage = match self.last_ms {
                _ if run.held => Stage::Due,
                None => {
                    self.deadline = now.wrapping_add(HEARTBEAT_MS);
                    Stage::Due
                }
                Some(last) => Stage::Span(None, last),
            };
        }
        let transport = decks
            .iter()
            .find(|d| d.guid == self.block.transport)
            .map(|d| d.matrix);
        let Driven {
            block,
            lists,
            deadline,
            path,
            queue,
            last_ms,
            repick,
            ..
        } = self;
        let mut unit = PlayerUnit {
            asked: &mut run.asked,
            deadline,
            decks,
            repick,
            path,
            target,
            liquid,
            present,
            events: run.events.then_some(queue),
            waiting: run.waiting,
            waited: false,
            packet_offset: run.packet_offset,
            send,
            flags2: run.flags2,
            seat: run.seat,
            mover: run.mover.active_mover,
        };
        let done = match &mut run.stage {
            Stage::Due => {
                if run.events {
                    unit.run_events(block, now);
                }
                !unit.yields()
            }
            Stage::Span(span, last) => {
                let mut r = Resolve {
                    block,
                    lists,
                    gather: Gather {
                        mover: run.mover,
                        transport,
                        world,
                    },
                    unit: &mut unit,
                };
                match span {
                    Some(s) => r.run_span(s),
                    None => match r.begin(now, *last) {
                        Some(mut s) => {
                            let done = r.run_span(&mut s);
                            *span = Some(s);
                            done
                        }
                        None => true,
                    },
                }
            }
            Stage::Start | Stage::Done => true,
        };
        if done {
            run.stage = Stage::Done;
            *last_ms = Some(now);
            // A listed body stays on the list unless its update took it off (`0x6f0b78`).
            self.unlisted |= run.asked.unlisted;
        }
        done
    }
}

/// Where a frame's update stands ([`Driven::step`]).
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Stage {
    #[default]
    Start,
    /// The events due run with no span moved.
    Due,
    /// The span from the last update, its pieces so far once begun.
    Span(Option<benilla_movement::apply::Span>, u32),
    Done,
}

/// One frame's update in progress: its time, its mover, what it asked of the unit so far and
/// where it stands.
pub(super) struct Run {
    pub(super) now_ms: u32,
    pub(super) held: bool,
    pub(super) mover: Mover,
    pub(super) asked: Asked,
    pub(super) events: bool,
    /// The mover's passenger record waits on its vehicle's transition anim (`0x200`, set at
    /// `0x748073`), which stops its executor at a due event (`0x6ef8a0`-`0x6ef8bc`).
    pub(super) waiting: bool,
    pub(super) packet_offset: u32,
    pub(super) flags2: u16,
    pub(super) seat: Option<super::state::SeatHold>,
    pub(super) stage: Stage,
}

/// The modes, speeds and height the frame's queued server events change: the block keeps each as
/// it stands until the executor runs its event (`0x6ef860`), not as the receipt left our state.
#[derive(Default)]
pub(super) struct Pending {
    modes: Vec<benilla_protocol::MoveMode>,
    speeds: Vec<benilla_protocol::SpeedKind>,
    pub(super) height: bool,
}

impl Pending {
    pub(super) fn of(server: &[super::movement_net::OwedAck]) -> Self {
        use super::movement_net::OwedAck as A;
        let mut p = Self::default();
        for a in server {
            match a {
                A::Mode { msg, .. } => p.modes.push(msg.mode),
                A::Speed(s) => p.speeds.push(s.kind),
                A::Height(_) => p.height = true,
                A::Knock(_) | A::Teleport(_) | A::TimeSync { .. } => {}
            }
        }
        p
    }

    /// `granted`, or the block's `bits` while an event of `mode` waits.
    pub(super) fn keep(
        &self,
        mode: benilla_protocol::MoveMode,
        b: &MoveBlock,
        bits: u32,
        granted: bool,
    ) -> bool {
        if self.modes.contains(&mode) {
            b.flags & bits != 0
        } else {
            granted
        }
    }

    /// The second word `granted`, its swim-to-fly bit the block's while its event waits.
    pub(super) fn flags2(&self, b: &MoveBlock, granted: u16) -> u16 {
        let bit = benilla_protocol::messages::FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY;
        if self
            .modes
            .contains(&benilla_protocol::MoveMode::SwimFlyTransition)
        {
            granted & !bit | b.flags2 & bit
        } else {
            granted
        }
    }

    /// The speeds `s`, each whose change waits the block's.
    pub(super) fn speeds(
        &self,
        b: &MoveBlock,
        mut s: benilla_protocol::MoveSpeeds,
    ) -> benilla_protocol::MoveSpeeds {
        use benilla_protocol::SpeedKind as K;
        for k in &self.speeds {
            match k {
                K::Walk => s.walk = b.walk_speed,
                K::Run => s.run = b.run_speed,
                K::RunBack => s.run_back = b.run_back_speed,
                K::Swim => s.swim = b.swim_speed,
                K::SwimBack => s.swim_back = b.swim_back_speed,
                K::Flight => s.flight = b.flight_speed,
                K::FlightBack => s.flight_back = b.flight_back_speed,
                K::TurnRate => s.turn_rate = b.turn_rate,
                K::PitchRate => s.pitch_rate = b.pitch_rate,
            }
        }
        s
    }
}

/// What the frame's input and the server asked of the body, for the verbs.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Intent {
    /// The run mode a server's status left, written into the block's word.
    pub(super) walking: bool,
    pub(super) swim: bool,
    pub(super) fly: bool,
    pub(super) rooted: bool,
    pub(super) water_walking: bool,
    pub(super) feather_fall: bool,
    pub(super) hover: bool,
    pub(super) levitating: bool,
    pub(super) can_fly: bool,
    /// The mover's second flags word, as its create block, server moves and grants set it.
    pub(super) flags2: u16,
}

impl Driven {
    /// Writes the server's grants and the frame's medium into the block ahead of its update; the
    /// input's own moves and the server's events are queued events the update runs
    /// ([`PlayerUnit::run_events`]).
    pub(super) fn verbs(&mut self, i: &Intent) {
        let b = &mut self.block;
        let hover_revoked = b.flags & mf::HOVER != 0 && !i.hover;
        // The second word as the server's applies write it (`0x6eb904`, `0x6ed68d`).
        b.flags2 = i.flags2;
        // The granted modes, as the server's merges write them into the flags.
        let modes = [
            (mf::WATER_WALKING, i.water_walking),
            (mf::HOVER, i.hover),
            (mf::DISABLE_GRAVITY, i.levitating),
            (mf::CAN_FLY, i.can_fly),
        ];
        for (bit, on) in modes {
            if on {
                b.flags |= bit;
            } else {
                b.flags &= !bit;
            }
        }
        // A hover revoke starts the fall, far at once (`0x6e9934`, `0x6e994c`).
        if hover_revoked {
            b.start_falling_unless_free();
            if b.flags & mf::FALLING != 0 {
                b.flags |= mf::FALLING_FAR;
            }
        }
        if i.feather_fall != (b.flags & mf::SAFE_FALL != 0) {
            b.feather_fall(i.feather_fall);
        }
        let rooted = b.flags & (mf::ROOT | mf::PENDING_ROOT) != 0;
        if i.rooted && !rooted {
            b.try_root();
        } else if !i.rooted && rooted {
            b.un_root(false);
        }
        if i.walking != (b.flags & mf::WALKING != 0) {
            b.set_run_mode(!i.walking);
        }
        // The medium before the moves, as the swim decision runs ahead of the input drain.
        if i.swim && b.flags & mf::SWIMMING == 0 {
            b.start_swim();
            self.repick.event(true); // `0x73ede4`
        } else if !i.swim && b.flags & mf::SWIMMING != 0 {
            b.stop_swim();
            self.repick.event(true); // `0x73ef06`
        }
        if i.fly && b.flags & mf::FLYING == 0 {
            b.start_flight();
        } else if !i.fly && b.flags & mf::FLYING != 0 {
            b.stop_flying();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        deck_matrix, Asked, Deck, Driven, FallStart, Intent, MVec3, MoveBlock, PlayerUnit, Repicks,
        Unit,
    };
    use crate::game_world::transport::TransportHull;
    use benilla_movement::flags as mf;
    use bevy::prelude::*;

    /// The deck list the step boards from holds only objects flagged a transport: the step's
    /// board runs `0x6ec7b0` -> `0x6ec400` (`0x6ec827`), which refuses any other at `0x6ec43d`.
    #[test]
    fn the_deck_list_holds_only_flagged_transports() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        for (guid, flags) in [
            (0x1fc0_0000_0000_0001_u64, 0x28),
            (0x1fc0_0000_0000_0002, 0x20),
        ] {
            world.spawn((
                benilla_session::net::Guid(guid),
                Transform::default(),
                super::super::go_store(flags),
            ));
        }
        let guids = world
            .run_system_once(|t: super::super::TransportQuery| {
                super::decks(&t).iter().map(|d| d.guid).collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(guids, vec![0x1fc0_0000_0000_0001]);
    }

    /// A rider's place on a deck is the same whichever way the deck leans: its frame is the object's
    /// whole matrix (`0x712ee0`), turn, pitch and roll, the one the carry composes it by.
    #[test]
    fn a_leaning_deck_keeps_its_riders_place() {
        let local = Vec3::new(-7.5, 6.0, 8.5);
        for (yaw, pitch, roll) in [(0.0, 0.0, 0.0), (2.0, 0.1, 0.0), (-1.0, -0.05, 0.12)] {
            let boat = Transform::from_xyz(50.0, 3.0, -20.0).with_rotation(Quat::from_euler(
                EulerRot::YXZ,
                yaw,
                pitch,
                roll,
            ));
            let m = deck_matrix(&boat);
            let back = super::affine_inverse(&m);
            let [x, y, z] = super::bevy_to_wow(boat * local);
            let p = benilla_movement::matrix::transform(MVec3::new(x, y, z), &back);
            let at = super::wow_to_bevy([p.x, p.y, p.z]);
            assert!(at.distance(local) < 1e-3, "{yaw} {pitch} {roll}: {at}");
        }
    }

    fn runs(flags: u32, event: super::super::move_queue::MoveEvent) -> bool {
        let mut player = crate::player::Player::default();
        player.driven.block.flags = flags;
        player
            .driven
            .queue
            .enqueue(super::super::move_queue::Queued { time: 100, event });
        super::run_queue(&mut player, 100);
        player.driven.repick.due()
    }

    /// Our own moves re-pick as their events do (`0x73ed10`): the moves, strafes, turns and climbs
    /// always, the run mode under `0xc0100f`, and no facing, pitch or jump.
    #[test]
    fn an_input_event_re_picks_as_its_opcode_does() {
        use super::super::move_queue::MoveEvent as E;
        let always = [
            E::Start { forward: true },
            E::Start { forward: false },
            E::Stop,
            E::StartStrafe { left: true },
            E::StopStrafe,
            E::StartTurn { left: false },
            E::StopTurn,
        ];
        for event in always {
            assert!(runs(0, event), "{event:?}");
        }
        assert!(runs(mf::SWIMMING, E::StartAscend { up: true }));
        for event in [
            E::StartPitch { up: true },
            E::StopPitch,
            E::Jump,
            E::Facing(1.0),
            E::Pitch(0.5),
            E::FallTry,
        ] {
            assert!(!runs(mf::FORWARD, event), "{event:?}");
        }
        let walk = E::RunMode { run: false };
        assert!(!runs(0, walk), "a standing toggle");
        assert!(!runs(mf::LEFT, walk), "nor a turning one");
        assert!(runs(mf::FORWARD, walk));
        assert!(!runs(mf::ROOT, E::Start { forward: true }), "dropped");
    }

    /// A forced speed's event re-picks while a `0xc0100f` bit is set (`0x73ee14`) and not standing;
    /// a turn or pitch rate's never does (`0x73ef11`).
    #[test]
    fn a_forced_speed_re_picks_only_while_moving() {
        use super::super::{move_queue::MoveEvent as E, movement_net::OwedAck as A};
        use benilla_protocol::SpeedKind as K;
        let force = |kind, flags| {
            runs(
                flags,
                E::Server(A::Speed(benilla_session::net::SpeedChangeMessage {
                    guid: 7,
                    kind,
                    counter: 1,
                    speed: 9.0,
                    arrival: 0,
                })),
            )
        };
        for kind in [
            K::Walk,
            K::Run,
            K::RunBack,
            K::Swim,
            K::SwimBack,
            K::Flight,
            K::FlightBack,
        ] {
            for moving in [mf::FORWARD, mf::FALLING, 0x40_0000, 0x80_0000] {
                assert!(force(kind, moving), "{kind:?} over {moving:#x}");
            }
            assert!(!force(kind, 0), "{kind:?} standing");
            assert!(!force(kind, mf::SWIMMING), "{kind:?} treading water");
        }
        for kind in [K::TurnRate, K::PitchRate] {
            assert!(!force(kind, mf::FORWARD), "{kind:?}");
        }
    }

    /// Of the forced modes only a root and the gravity changes re-pick (`0x73ef06`): an unroot, a
    /// water walk, a hover, a slow fall, a can-fly and a swim-to-fly bit do not (`0x73ef11`).
    #[test]
    fn a_forced_mode_re_picks_only_for_a_root_and_gravity() {
        use super::super::{move_queue::MoveEvent as E, movement_net::OwedAck as A};
        use benilla_protocol::MoveMode as M;
        for (mode, on, off) in [
            (M::Root, true, false),
            (M::DisableGravity, true, true),
            (M::WaterWalk, false, false),
            (M::Hover, false, false),
            (M::FeatherFall, false, false),
            (M::CanFly, false, false),
            (M::SwimFlyTransition, false, false),
        ] {
            for (apply, want) in [(true, on), (false, off)] {
                let ack = A::Mode {
                    msg: benilla_session::net::MoveModeMessage {
                        guid: 7,
                        counter: 1,
                        mode,
                        apply,
                        arrival: 0,
                    },
                    flipped: Default::default(),
                    before: Default::default(),
                    before2: 0,
                };
                assert_eq!(runs(mf::FORWARD, E::Server(ack)), want, "{mode:?} {apply}");
            }
        }
    }

    /// Entering and leaving the water are events (`0x73ede4`, `0x73ef06`); each other word a
    /// server's status leaves on the body is not.
    #[test]
    fn the_mediums_change_re_picks_and_a_granted_mode_does_not() {
        let silent = [
            Intent {
                can_fly: true,
                ..Default::default()
            },
            Intent {
                water_walking: true,
                ..Default::default()
            },
            Intent {
                feather_fall: true,
                ..Default::default()
            },
            Intent {
                hover: true,
                ..Default::default()
            },
            Intent {
                walking: true,
                ..Default::default()
            },
        ];
        for i in silent {
            let mut d = Driven::default();
            d.verbs(&i);
            d.verbs(&Intent::default());
            assert!(!d.repick.due(), "{i:?}");
        }
        let mut d = Driven::default();
        let swim = Intent {
            swim: true,
            ..Default::default()
        };
        d.verbs(&swim);
        assert!(d.repick.take().is_some(), "into the water");
        d.verbs(&swim);
        assert!(!d.repick.due(), "in it");
        d.verbs(&Intent::default());
        assert!(d.repick.due(), "out of it");
    }

    /// A step's fall start, transport and quiet landing are no events; a landing with the moves
    /// changed over the fall is (`0x73d33f`-`0x73d34d`), unless a far fall or a jump ends in it, which
    /// play their own anim (`0x73d320`-`0x73d32e`).
    #[test]
    fn a_steps_landing_re_picks_only_with_its_moves_changed() {
        for (old, now, jumped, want) in [
            (0, mf::FALLING, false, false),
            (mf::FALLING, 0, false, false),
            (mf::FALLING | mf::FORWARD, mf::FORWARD, false, false),
            (mf::FALLING | mf::FORWARD, 0, false, true),
            (mf::FALLING, mf::STRAFE_LEFT, false, true),
            (mf::FALLING, mf::STRAFE_LEFT, true, false),
            (mf::FALLING | mf::FALLING_FAR, mf::STRAFE_LEFT, false, false),
            (mf::FORWARD, mf::FORWARD | 0x400_0000, false, false),
            (mf::FORWARD, mf::FORWARD | 0x200, false, false),
        ] {
            let mut repick = Repicks::default();
            let b = MoveBlock {
                flags: now,
                ..Default::default()
            };
            repick.stepped(old, &b, jumped);
            assert_eq!(repick.due(), want, "{old:#x} -> {now:#x} {jumped}");
        }
    }

    /// A hover revoke starts the fall and latches it far at once (`0x6e9934`, `0x6e994c`).
    #[test]
    fn a_hover_revoke_drops_the_body_far_at_once() {
        let mut d = Driven::default();
        d.verbs(&Intent {
            hover: true,
            ..Default::default()
        });
        assert_eq!(d.block.flags & (mf::HOVER | mf::FALLING), mf::HOVER);
        d.verbs(&Intent::default());
        let f = d.block.flags;
        assert_eq!(
            f & (mf::HOVER | mf::FALLING | mf::FALLING_FAR),
            mf::FALLING | mf::FALLING_FAR
        );
    }

    /// The executor re-arms the heartbeat only behind a message it sent (`0x6e9b70` at `0x71f1d7`)
    /// or a move it started unsent (`0x6f07b0`): a facing set inside 0.1 rad of the last sent goes
    /// nowhere and leaves the deadline (`0x741520`).
    #[test]
    fn only_a_sent_event_re_arms_the_heartbeat() {
        use super::super::move_queue::{MoveEvent, Queued};
        let mut player = crate::player::Player::default();
        player.reported_angles.stamp(0.0, 0.0, false);
        player.driven.deadline = 7;
        player.driven.queue.enqueue(Queued {
            time: 100,
            event: MoveEvent::Facing(0.05),
        });
        let (ran, _) = super::run_queue(&mut player, 100);
        assert!(ran.is_empty());
        assert_eq!(player.driven.deadline, 7, "nothing sent");
        player.driven.queue.enqueue(Queued {
            time: 200,
            event: MoveEvent::Facing(0.5),
        });
        let (ran, _) = super::run_queue(&mut player, 200);
        assert_eq!(ran.len(), 1);
        assert_eq!(player.driven.deadline, 200 + super::HEARTBEAT_MS);
    }

    /// A pitch set that sinks a still water walker sends no set (`0x6e9380` on `0x989bc0`'s
    /// return): over liquid (`0x77f1e0` at `0x6e93eb`) it starts the fall (`0x98b710` at
    /// `0x6e93f9`) and a heartbeat goes in its place (`0x71f0c0` at `0x6e9422`); with none at the
    /// body nothing goes and the walker stays up.
    #[test]
    fn a_sinking_pitch_set_sends_a_heartbeat_over_liquid_and_nothing_elsewhere() {
        use super::super::move_queue::{MoveEvent, Queued};
        let walker = || {
            let mut player = crate::player::Player::default();
            player.driven.block.flags = mf::WATER_WALKING;
            player.driven.queue.enqueue(Queued {
                time: 100,
                event: MoveEvent::Pitch(-1.0),
            });
            player
        };
        let mut over = walker();
        let (ran, _) = super::run_queue_over(&mut over, 100, &|_| true);
        assert_eq!(
            ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
            [super::super::movement_net::Sent::Move(
                benilla_session::net::MoveKind::Heartbeat
            )]
        );
        assert!(
            over.driven.block.flags & mf::FALLING != 0,
            "the fall started"
        );
        assert_eq!(over.driven.deadline, 100 + super::HEARTBEAT_MS);
        let mut dry = walker();
        let (ran, _) = super::run_queue_over(&mut dry, 100, &|_| false);
        assert!(ran.is_empty(), "nothing goes: {ran:?}");
        assert_eq!(dry.driven.block.flags & mf::FALLING, 0);
    }

    /// The activation's fall (`0x6eccf0`, event 9) tries a fall at its time (`0x98b710` at
    /// `0x6efc7a`) and, once one starts, sends a heartbeat (`0x71f0c0` at `0x6efcbc`); a body
    /// already falling, swimming or flying starts none and sends nothing; under a root it is
    /// dropped (`0x6ef967`, its type 9 mapped to the drop by the table read at `0x6ef977`).
    #[test]
    fn the_activation_s_fall_starts_a_fall_and_sends_a_heartbeat() {
        use super::super::move_queue::{MoveEvent, Queued};
        let fall = |flags| {
            let mut player = crate::player::Player::default();
            player.driven.block.flags = flags;
            player.driven.queue.enqueue(Queued {
                time: 100,
                event: MoveEvent::FallTry,
            });
            let (ran, _) = super::run_queue(&mut player, 100);
            (
                ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
                player.driven.block.flags & mf::FALLING,
            )
        };
        let beat =
            super::super::movement_net::Sent::Move(benilla_session::net::MoveKind::Heartbeat);
        assert_eq!(fall(0), (vec![beat], mf::FALLING));
        assert_eq!(fall(mf::FLYING), (vec![], 0));
        assert_eq!(fall(mf::ROOT), (vec![], 0));
    }

    /// What a building's change of state asks of the mover (`0x70e072`-`0x70e12d`): that we drive a
    /// unit, that it is no passenger of a vehicle or a player and does not fly, and that it stands
    /// strictly inside the model's box, in the object's own space. A ship's rider is asked too.
    #[test]
    fn a_mover_stands_in_a_model_by_its_own_place_in_the_object() {
        use benilla_movement::math::Bounds;
        use benilla_movement::object::object_matrix;
        const VEHICLE: u64 = 0xF150_0000_0000_0001;
        const BOAT: u64 = 0x1FC0_0000_0000_0001;
        let model = Bounds::new(MVec3::new(-1.0, -2.0, 0.0), MVec3::new(5.0, 2.0, 9.0));
        // A quarter turn: the model's x runs along the world's y.
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let object = object_matrix(MVec3::new(100.0, 50.0, 10.0), [0.0, 0.0, half, half], 1.0);
        let at = |p: [f32; 3], edit: &dyn Fn(&mut crate::player::Player)| {
            let mut player = crate::player::Player::default();
            super::stand_at(&mut player, p);
            edit(&mut player);
            player.stands_in(&object, &model)
        };
        let same = |_: &mut crate::player::Player| {};
        let inside = [100.0, 54.0, 12.0];
        assert!(at(inside, &same));
        assert!(!at([104.0, 50.0, 12.0], &same), "inside but for the turn");
        for outside in [
            [100.0, 55.5, 12.0],
            [100.0, 48.5, 12.0],
            [102.5, 54.0, 12.0],
            [97.5, 54.0, 12.0],
            [100.0, 54.0, 19.5],
            [100.0, 54.0, 10.0],
        ] {
            assert!(!at(outside, &same), "{outside:?}");
        }
        assert!(
            at(inside, &|p| p.foreign_mover = Some(9)),
            "a possessed unit"
        );
        assert!(at(inside, &|p| p.driven.block.transport = BOAT));
        assert!(!at(inside, &|p| p.driven.block.transport = VEHICLE));
        assert!(!at(inside, &|p| p.driven.block.transport = 7), "a player");
        assert!(!at(inside, &|p| {
            p.seat = Some(crate::player::SeatHold {
                pose: benilla_protocol::TransportPose {
                    guid: VEHICLE,
                    pos: benilla_protocol::wire::Vector3d {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    orientation: 0.0,
                    seat: 0,
                    time: Default::default(),
                },
                yaw: 0.0,
                fixed: false,
            });
        }));
        assert!(!at(inside, &|p| p.driven.block.flags = mf::FLYING));
        assert!(!at(inside, &|p| p.active = false));
        assert!(!at(inside, &|p| p.control_lost = true));
        assert!(!at(inside, &|p| p.detached = true));
        assert!(!at(inside, &|p| p.reseat = true));
    }

    /// The dismiss of a vehicle driven on a deck (`0x6f06ab`, `0x6f06c6`): halted first with nothing
    /// told of it, then its whole status, at rest and in the deck's frame.
    #[test]
    fn a_dismiss_on_a_deck_carries_the_deck_and_the_pose_on_it() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::Sent;
        const BOAT: u64 = 0x1FC0_0000_0000_0001;
        let boat = super::Deck {
            guid: BOAT,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: super::deck_matrix(&Transform::from_xyz(50.0, 0.0, 0.0)),
            hull: None,
        };
        let mut player = crate::player::Player::default();
        let b = &mut player.driven.block;
        b.transport = BOAT;
        b.position = MVec3::new(1.0, 2.0, 3.0);
        b.facing = 0.5;
        b.flags = mf::FORWARD | mf::LEFT;
        player.driven.queue.enqueue(Queued {
            time: 100,
            event: MoveEvent::LeaveVehicle { to: None },
        });
        let (ran, ..) =
            super::run_queue_among(&mut player, 100, &|_| false, &[boat], &|g| g == BOAT);
        let [sent] = ran.as_slice() else {
            panic!("the dismiss alone: {ran:?}");
        };
        assert!(player.driven.repick.due(), "the turn's stop is an event");
        assert_eq!(
            sent.kind,
            Sent::Move(benilla_session::net::MoveKind::DismissVehicle)
        );
        assert_eq!(
            sent.status.flags,
            crate::units::creature_anim::move_flags::ON_TRANSPORT
        );
        let t = sent.status.transport.expect("its transport block");
        assert_eq!(
            (t.guid, [t.pos.x, t.pos.y, t.pos.z], t.orientation),
            (BOAT, [1.0, 2.0, 3.0], 0.5)
        );
    }

    /// A teleport whose tail names a transport not in view stops the executor at its event with
    /// the queue whole (`0x71c600` at `0x6ef8cc`, `0x6ef8d3` -> `0x6f081c`), the events behind it
    /// too; with the transport in view it runs and acks, and stops for its sync (`0x7415ce`).
    #[test]
    fn a_teleport_onto_a_transport_not_in_view_waits_for_it() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::{OwedAck, Sent};
        const BOAT: u64 = 0x1FC0_0000_0000_0001;
        let mut player = crate::player::Player::default();
        let t = benilla_session::net::TeleportMessage {
            guid: 7,
            counter: 2,
            position: [1.0, 2.0, 3.0],
            orientation: 0.0,
            transport: Some((BOAT, [1.0, 0.0, 0.0], 0.0)),
            arrival: 0,
        };
        for event in [
            MoveEvent::Server(OwedAck::Teleport(t)),
            MoveEvent::Start { forward: true },
        ] {
            player.driven.queue.enqueue(Queued { time: 100, event });
        }
        let (ran, stopped, waited) =
            super::run_queue_among(&mut player, 100, &|_| false, &[], &|_| false);
        assert!(ran.is_empty() && !stopped && waited, "it waits: {ran:?}");
        assert_eq!(player.driven.queue.events().count(), 2, "the queue whole");
        let boat = super::Deck {
            guid: BOAT,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: super::deck_matrix(&Transform::IDENTITY),
            hull: None,
        };
        let (ran, stopped, waited) =
            super::run_queue_among(&mut player, 120, &|_| false, &[boat], &|g| g == BOAT);
        assert_eq!(
            ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
            [Sent::Ack(OwedAck::Teleport(t))]
        );
        assert!(stopped && !waited, "the ack's sync stops it");
        assert_eq!(
            player.driven.queue.events().count(),
            1,
            "the start behind it"
        );
    }

    /// The wait asks for any object with the tail's guid (`0x4d4db0` with mask 1, `0x71c61b`): a
    /// vehicle in view, no deck of ours, lets a seated passenger's teleport run and ack at once.
    #[test]
    fn a_teleport_naming_a_vehicle_in_view_runs_at_once() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::{OwedAck, Sent};
        const VEHICLE: u64 = 0xF150_0081_2609_08CA;
        let mut player = crate::player::Player::default();
        let t = benilla_session::net::TeleportMessage {
            guid: 7,
            counter: 3,
            position: [1.0, 2.0, 3.0],
            orientation: 0.0,
            transport: Some((VEHICLE, [0.0, 0.0, 1.0], 0.0)),
            arrival: 0,
        };
        player.driven.queue.enqueue(Queued {
            time: 100,
            event: MoveEvent::Server(OwedAck::Teleport(t)),
        });
        let (ran, stopped, waited) =
            super::run_queue_among(&mut player, 100, &|_| false, &[], &|g| g == VEHICLE);
        assert_eq!(
            ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
            [Sent::Ack(OwedAck::Teleport(t))]
        );
        assert!(stopped && !waited);
    }

    /// The pitch-to-angle event (`0x6ef490`, event `0x36`) runs in the movement update: it queues
    /// the stop at the angle (`0x6ef7a0`, event `0x33`), starts the pitch upward, and the span
    /// plots the pitch until the stop event clears the flags, sends `STOP_PITCH` and reports the
    /// stop's pitch for the input control's stop callback (`0x5fb510`).
    #[test]
    fn a_pitch_to_angle_event_turns_the_pitch_and_stops_at_its_time() {
        use super::super::move_queue::{MoveEvent, Queued};
        use benilla_session::net::MoveKind;
        let mut player = crate::player::Player::default();
        player.driven.block.flags2 = 0x20;
        player.driven.block.pitch_rate = 2.0;
        player.driven.queue.enqueue(Queued {
            time: 1000,
            event: MoveEvent::PitchToAngle(1.0),
        });
        let run = |now_ms| super::Run {
            now_ms,
            held: false,
            mover: benilla_movement::query::Mover {
                locally_controlled: true,
                active_mover: true,
                ghost: false,
            },
            asked: Asked::default(),
            events: true,
            waiting: false,
            packet_offset: 0,
            flags2: 0x20,
            seat: None,
            stage: super::Stage::Start,
        };
        let mut none = |_: &_, _: &_, _: u32, _: &mut Vec<_>, _: &mut Vec<_>| false;
        let p = &mut player;
        let mut first = run(1000);
        let send = super::super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        };
        assert!(p.driven.step(
            &mut first,
            &[],
            &mut none,
            &|_| None,
            &|_| false,
            &|_| false,
            send
        ));
        assert_ne!(p.driven.block.flags & mf::PITCH_UP, 0, "the turn started");
        assert_eq!(
            p.driven.queue.timed(),
            [(1500, MoveEvent::StopPitchAtAngle)],
            "1 rad at 2 rad/s stops at 1000 + 500 ms"
        );
        assert_eq!(
            first.asked.ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
            [super::super::movement_net::Sent::Move(
                MoveKind::StartPitchUp
            )]
        );
        // The frame cap moves 250 ms at a time (`0x6f0a12`): the next update turns half the way,
        // keeping the flags; the one after reaches the stop event and runs it.
        let mut second = run(1250);
        let send = super::super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        };
        assert!(p.driven.step(
            &mut second,
            &[],
            &mut none,
            &|_| None,
            &|_| false,
            &|_| false,
            send
        ));
        assert_ne!(p.driven.block.flags & mf::PITCH_UP, 0, "still turning");
        assert_eq!(p.driven.block.pitch, 0.5);
        assert!(second.asked.angle_reports.is_empty());
        let mut third = run(1500);
        let send = super::super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        };
        assert!(p.driven.step(
            &mut third,
            &[],
            &mut none,
            &|_| None,
            &|_| false,
            &|_| false,
            send
        ));
        assert_eq!(p.driven.block.flags & (mf::PITCH_UP | mf::PITCH_DOWN), 0);
        assert_eq!(p.driven.block.pitch, 1.0);
        assert_eq!(third.asked.angle_reports, [1.0]);
        assert_eq!(
            third.asked.ran.iter().map(|o| o.kind).collect::<Vec<_>>(),
            [super::super::movement_net::Sent::Move(MoveKind::StopPitch)]
        );
    }

    /// A clock read behind the last update's runs nothing and keeps the last update's time, where a
    /// wrapped span would give up four billion ms (`0x6f14a2`-`0x6f14aa`); the next read past it
    /// moves from there.
    #[test]
    fn an_update_behind_the_last_runs_nothing_and_keeps_its_time() {
        use super::super::move_queue::{MoveEvent, Queued};
        let mut player = crate::player::Player::default();
        player.driven.last_ms = Some(1000);
        player.driven.queue.enqueue(Queued {
            time: 990,
            event: MoveEvent::Start { forward: true },
        });
        let run = |now_ms| super::Run {
            now_ms,
            held: false,
            mover: benilla_movement::query::Mover {
                locally_controlled: true,
                active_mover: true,
                ghost: false,
            },
            asked: Asked::default(),
            events: true,
            waiting: false,
            packet_offset: 0,
            flags2: 0,
            seat: None,
            stage: super::Stage::Start,
        };
        let mut none = |_: &_, _: &_, _: u32, _: &mut Vec<_>, _: &mut Vec<_>| false;
        let p = &mut player;
        let mut behind = run(997);
        let send = super::super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        };
        assert!(p.driven.step(
            &mut behind,
            &[],
            &mut none,
            &|_| None,
            &|_| false,
            &|_| true,
            send
        ));
        assert_eq!(behind.asked.skipped, 0, "no time given up");
        assert_eq!(p.driven.last_ms, Some(1000), "the last update's time kept");
        assert_eq!(p.driven.queue.events().count(), 1, "the event waits");
    }

    /// A mover whose passenger record waits on its vehicle's transition anim (`0x200`, set at
    /// `0x748073`) on a live path with no moving flag. Its update cuts the span at the queue's
    /// head (`0x6f0a5e`); the executor, the head due, returns 2 with the queue whole (`0x6ef8a0`-
    /// `0x6ef8bc` -> `0x6f081c`), so the unit stays listed and its path runs on (`0x6eaf50` only
    /// on 0, `0x6f0b74`), and the span not run pushes the heartbeat's deadline (`0x6f0b9d`-
    /// `0x6f0ba6`). A head not yet due keeps it listed too (`0x6f082a` -> `0x6f084c`). The update
    /// after the wait runs the start and sends it.
    #[test]
    fn a_mover_waiting_on_its_vehicle_keeps_its_queue() {
        use super::super::move_queue::{MoveEvent, Queued};
        let waiter = |head: u32| {
            let mut player = crate::player::Player::default();
            player.driven.last_ms = Some(1000);
            player.driven.deadline = 1200;
            player.driven.path = Some(benilla_movement::spline::Path {
                duration_ms: 1500,
                duration_mod: 1.0,
                id: 7,
                ..Default::default()
            });
            player.driven.queue.enqueue(Queued {
                time: head,
                event: MoveEvent::Start { forward: true },
            });
            player
        };
        let run = |now_ms, waiting| super::Run {
            now_ms,
            held: false,
            mover: benilla_movement::query::Mover {
                locally_controlled: true,
                active_mover: true,
                ghost: false,
            },
            asked: Asked::default(),
            events: true,
            waiting,
            packet_offset: 0,
            flags2: 0,
            seat: None,
            stage: super::Stage::Start,
        };
        let step = |p: &mut crate::player::Player, run: &mut super::Run| {
            let mut none = |_: &_, _: &_, _: u32, _: &mut Vec<_>, _: &mut Vec<_>| false;
            while !p.driven.step(
                run,
                &[],
                &mut none,
                &|_| None,
                &|_| false,
                &|_| true,
                super::super::movement_net::SendMemory {
                    angles: &mut p.reported_angles,
                    told_falling: &mut p.told_falling,
                    turn: &mut p.deferred_turn,
                    pitch: &mut p.deferred_pitch,
                },
            ) {}
        };
        let mut player = waiter(1010);
        let mut waiting = run(1100, true);
        step(&mut player, &mut waiting);
        assert!(waiting.asked.ran.is_empty(), "nothing sent");
        assert_eq!(player.driven.queue.events().count(), 1, "the start waits");
        assert_eq!(player.driven.block.flags & mf::FORWARD, 0);
        assert!(player.driven.path.is_some(), "the path runs on");
        assert!(waiting.asked.spline_done.is_none(), "no done owed");
        assert_eq!(player.driven.deadline, 1200 + 90, "the 90 ms not run");
        assert_eq!(player.driven.last_ms, Some(1100));
        let mut after = run(1150, false);
        step(&mut player, &mut after);
        assert_eq!(player.driven.queue.events().count(), 0, "the start ran");
        assert_eq!(
            after.asked.ran.len(),
            1,
            "and went out: {:?}",
            after.asked.ran
        );
        let mut later = waiter(1300);
        let mut waiting = run(1100, true);
        step(&mut later, &mut waiting);
        assert!(
            later.driven.path.is_some(),
            "a head not due keeps it listed"
        );
        assert!(waiting.asked.spline_done.is_none());
        assert_eq!(later.driven.deadline, 1200);
    }

    /// Our jump event starts a jump (`0x73ed7b`) where it runs; one the body refuses starts none.
    #[test]
    fn our_jump_event_starts_the_jump_animation() {
        use super::super::move_queue::{MoveEvent, Queued};
        let fall = |flags| {
            let mut player = crate::player::Player::default();
            let mut b = MoveBlock {
                flags,
                ..Default::default()
            };
            let mut queue = super::super::move_queue::MoveQueue::default();
            queue.enqueue(Queued {
                time: 100,
                event: MoveEvent::Jump,
            });
            let (mut asked, mut deadline, mut path) = (Asked::default(), 0, None);
            let mut unit = PlayerUnit {
                asked: &mut asked,
                deadline: &mut deadline,
                decks: &[],
                path: &mut path,
                target: &|_| None,
                liquid: &|_| false,
                present: &|_| true,
                events: Some(&mut queue),
                waiting: false,
                waited: false,
                packet_offset: 0,
                send: super::super::movement_net::memory(&mut player),
                flags2: 0,
                seat: None,
                mover: true,
                repick: &mut Repicks::default(),
            };
            unit.run_events(&mut b, 100);
            asked.fall
        };
        assert_eq!(fall(0), Some(FallStart::Jump(100)));
        assert_eq!(fall(mf::ROOT), None);
        assert_eq!(fall(mf::FALLING), None, "already in the air");
    }

    /// Our gravity going off stops the fall and lands it (`0x6f0088`, `0x6ebafc`), loud for a jump,
    /// with no landing report (`0x73d3d0`); coming on, it tries a fall (`0x6f0052`), and a mode already
    /// so changes nothing (`0x6f0084`).
    #[test]
    fn our_gravitys_loss_lands_a_fall() {
        use benilla_protocol::MoveMode as M;
        let run = |b: &mut MoveBlock, apply| {
            let mut player = crate::player::Player::default();
            player.driven.block = *b;
            let ack = super::super::movement_net::OwedAck::Mode {
                msg: benilla_session::net::MoveModeMessage {
                    guid: 7,
                    counter: 1,
                    mode: M::DisableGravity,
                    apply,
                    arrival: 0,
                },
                flipped: Default::default(),
                before: Default::default(),
                before2: 0,
            };
            let asked = super::flush_server(&mut player, ack, 100, &[], 0);
            *b = player.driven.block;
            (asked, player.driven.repick.take().map(|c| c.1))
        };
        let mut b = MoveBlock::default();
        assert!(b.start_jump(true));
        let (asked, told) = run(&mut b, true);
        assert_eq!(
            b.flags & (mf::FALLING | mf::DISABLE_GRAVITY),
            mf::DISABLE_GRAVITY
        );
        assert!(told.unwrap().landed.is_some_and(|l| l.loud), "the landing");
        assert!(asked.landing.is_some() && !asked.fall_land);
        let (asked, told) = run(&mut b, true);
        assert!(told.is_none_or(|t| t.landed.is_none()) && asked.landing.is_none());
        let (asked, _) = run(&mut b, false);
        assert_eq!(b.flags & (mf::FALLING | mf::DISABLE_GRAVITY), mf::FALLING);
        assert!(asked.landing.is_none());
    }

    /// Water with its surface at height 0.
    fn water(
        _: &benilla_movement::math::Bounds,
        _: &benilla_movement::math::Bounds,
        q: u32,
        f: &mut Vec<benilla_movement::math::Facet>,
        i: &mut Vec<u64>,
    ) -> bool {
        use benilla_movement::math::{Facet, Plane};
        if q == benilla_movement::query::LIQUID {
            f.push(Facet {
                plane: Plane::new(MVec3::new(0.0, 0.0, 1.0), 0.0),
                v: [
                    MVec3::new(-1000.0, -1000.0, 0.0),
                    MVec3::new(1000.0, -1000.0, 0.0),
                    MVec3::new(0.0, 1000.0, 0.0),
                ],
            });
            i.push(1);
        }
        true
    }

    /// A player swimming straight up from 4 yd under the surface, the clock at 1000 ms.
    fn rising_swimmer() -> crate::player::Player {
        let mut p = crate::player::Player::default();
        let b = &mut p.driven.block;
        b.swim_speed = 4.7;
        b.run_speed = 7.0;
        b.collision_radius = 0.3;
        b.collision_height = 2.0;
        b.step_height = 1.0;
        b.position = MVec3::new(0.0, 0.0, -4.0);
        b.start_swim();
        b.start_vertical(true);
        p.driven.last_ms = Some(1000);
        p.move_flags = super::super::movement_net::outbound_flags(p.driven.block.flags, false);
        p
    }

    /// One 50 ms update of `p` in the [`water`].
    fn water_update(p: &mut crate::player::Player, now_ms: u32) -> Asked {
        let mut run = super::Run {
            now_ms,
            held: false,
            mover: benilla_movement::query::Mover {
                locally_controlled: true,
                active_mover: true,
                ghost: false,
            },
            asked: Asked::default(),
            events: true,
            waiting: false,
            packet_offset: 0,
            flags2: 0,
            seat: None,
            stage: super::Stage::Start,
        };
        let send = super::super::movement_net::SendMemory {
            angles: &mut p.reported_angles,
            told_falling: &mut p.told_falling,
            turn: &mut p.deferred_turn,
            pitch: &mut p.deferred_pitch,
        };
        p.driven.step(
            &mut run,
            &[],
            &mut water,
            &|_| None,
            &|_| true,
            &|_| true,
            send,
        );
        run.asked
    }

    /// The update's stream as the controller hands it over, the movement messages it puts on
    /// the wire.
    fn streamed(
        p: &mut crate::player::Player,
        asked: Asked,
        now_ms: u32,
    ) -> Vec<(
        benilla_session::net::MoveKind,
        u32,
        Option<benilla_protocol::JumpInfo>,
    )> {
        use super::super::movement_net::{outbound_flags, ArcEdges, SkipClock};
        let (tx, rx) = crossbeam_channel::unbounded();
        let flags = outbound_flags(p.driven.block.flags, false);
        super::super::movement_net::stream_self_movement(
            &tx,
            p,
            flags,
            0.0,
            ArcEdges {
                ran: asked.ran,
                ..Default::default()
            },
            now_ms as f32 / 1000.0,
            &[],
            None,
            SkipClock {
                dt: 0.05,
                skipped: 0.0,
                held: false,
                mover: None,
                refused: false,
            },
        );
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::Move {
                    kind, flags, jump, ..
                } => Some((kind, flags.bits(), jump)),
                _ => None,
            })
            .collect()
    }

    /// A rising swimmer's step that meets the surface jumps with no queued event (`0x760f63`), and
    /// the step raises the jump event and sends `MSG_MOVE_JUMP` (`0x6eb39b`), no
    /// `MSG_MOVE_STOP_SWIM`, with the heartbeat's deadline set from it (`0x71f1d7`).
    #[test]
    fn a_step_out_of_the_water_jumps_on_the_animation_and_the_wire() {
        use benilla_session::net::MoveKind;
        let mut p = rising_swimmer();
        for now_ms in (1050..4000).step_by(50) {
            let asked = water_update(&mut p, now_ms);
            if p.driven.block.flags & mf::SWIMMING != 0 {
                assert_eq!(asked.fall, None, "still under the surface");
                assert!(streamed(&mut p, asked, now_ms)
                    .iter()
                    .all(|s| s.0 == MoveKind::Heartbeat));
                continue;
            }
            assert_ne!(p.driven.block.flags & mf::FALLING, 0, "in the air");
            let Some(FallStart::Jump(at)) = asked.fall else {
                panic!("no jump");
            };
            assert_eq!(p.driven.deadline, at + super::HEARTBEAT_MS);
            // The fall's clock stands at its start as the step's message goes (`0x9883b9`).
            assert_eq!(asked.ran[0].status.fall_time, 0);
            let block = p.driven.block;
            let sent = streamed(&mut p, asked, now_ms);
            let [(MoveKind::Jump, flags, Some(jump))] = sent[..] else {
                panic!("{sent:?}");
            };
            assert_ne!(flags & mf::FALLING, 0);
            assert_eq!(flags & (mf::SWIMMING | mf::ASCENDING), 0);
            assert_eq!(jump.zspeed, block.fall_velocity);
            assert!(jump.zspeed < 0.0, "upward");
            assert_eq!(
                (jump.cos_angle, jump.sin_angle, jump.xy_speed),
                (
                    block.move_dir_2d.x,
                    block.move_dir_2d.y,
                    block.current_speed
                )
            );
            return;
        }
        panic!("the swimmer met the surface");
    }

    /// A jump pressed at the surface is one `MSG_MOVE_JUMP`: its event clears `SWIMMING` ahead of
    /// the step (`0x988370`), which then finds no water to leave.
    #[test]
    fn a_queued_jump_out_of_the_water_is_sent_once() {
        use super::super::move_queue::{MoveEvent, Queued};
        use benilla_session::net::MoveKind;
        let mut p = rising_swimmer();
        p.driven.queue.enqueue(Queued {
            time: 1000,
            event: MoveEvent::Jump,
        });
        let asked = water_update(&mut p, 1050);
        assert_eq!(p.driven.block.flags & mf::SWIMMING, 0);
        let kinds: Vec<_> = streamed(&mut p, asked, 1050).iter().map(|s| s.0).collect();
        assert_eq!(kinds, [MoveKind::Jump]);
    }

    /// The swim decision's stop (`0x730e83`) is no jump: the step sends none and the stream
    /// sends `MSG_MOVE_STOP_SWIM`.
    #[test]
    fn the_swim_decision_s_stop_still_sends_stop_swim() {
        let mut p = rising_swimmer();
        p.driven.verbs(&Intent::default());
        assert_eq!(p.driven.block.flags & mf::SWIMMING, 0);
        let asked = water_update(&mut p, 1050);
        assert_eq!(asked.fall, None);
        let sent = streamed(&mut p, asked, 1050);
        assert!(
            sent.iter()
                .any(|s| s.0 == benilla_session::net::MoveKind::StopSwim),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .all(|s| s.0 != benilla_session::net::MoveKind::Jump),
            "{sent:?}"
        );
    }

    /// The step's `MSG_MOVE_JUMP` is the active mover's alone, and none goes while a live path
    /// carries it; a path that is done carries nothing (`0x6eb34e`-`0x6eb37d`).
    #[test]
    fn a_step_out_of_the_water_sends_no_jump_on_a_live_path_or_off_the_mover() {
        use benilla_movement::block::SPLINE_DONE;
        use benilla_movement::resolve::StepEvents;
        use benilla_movement::spline::Path;
        let jumps = |mover: bool, path_flags: Option<u32>| {
            let mut player = crate::player::Player::default();
            let mut b = MoveBlock {
                flags: mf::FALLING,
                ..Default::default()
            };
            let (mut asked, mut deadline) = (Asked::default(), 0);
            let mut repick = Repicks::default();
            let mut path = path_flags.map(|flags| Path {
                flags,
                ..Default::default()
            });
            let mut unit = PlayerUnit {
                asked: &mut asked,
                deadline: &mut deadline,
                decks: &[],
                repick: &mut repick,
                path: &mut path,
                target: &|_| None,
                liquid: &|_| false,
                present: &|_| true,
                events: None,
                waiting: false,
                waited: false,
                packet_offset: 0,
                send: super::super::movement_net::memory(&mut player),
                flags2: 0,
                seat: None,
                mover,
            };
            unit.step_events(
                &mut b,
                &StepEvents {
                    time: 100,
                    left: 10,
                    flags: mf::SWIMMING,
                    ..Default::default()
                },
            );
            asked.ran.len()
        };
        assert_eq!(jumps(true, None), 1);
        assert_eq!(jumps(true, Some(SPLINE_DONE)), 1);
        assert_eq!(jumps(true, Some(0)), 0, "a live path");
        assert_eq!(jumps(false, None), 0, "not the mover");
    }

    /// A spirit released where it stands: the unroot's ack says we fall (`0x98c550` at `0x6f0574`)
    /// and the update lands the body at no drop. The landing is reported all the same
    /// (`0x73d4b8`), or the server holds us falling and refuses a logout; one it was told no fall
    /// ahead of needs a drop over 1/36 yd (`0x73d4cc`).
    #[test]
    fn a_landing_after_a_told_fall_is_reported_at_no_drop() {
        use super::super::move_queue::{MoveEvent, Queued};
        use super::super::movement_net::{OwedAck, Sent};
        use crate::units::creature_anim::move_flags;
        use benilla_movement::math::{Bounds, Facet, Plane};
        let mut floor = |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>| {
            f.push(Facet {
                plane: Plane::new(MVec3::new(0.0, 0.0, 1.0), 0.0),
                v: [
                    MVec3::new(-1000.0, -1000.0, 0.0),
                    MVec3::new(1000.0, -1000.0, 0.0),
                    MVec3::new(0.0, 1000.0, 0.0),
                ],
            });
            i.push(1);
            true
        };
        let mut land = |player: &mut crate::player::Player| {
            let b = &mut player.driven.block;
            b.collision_radius = 0.3;
            b.collision_height = 2.0;
            b.step_height = 1.0;
            b.update_anchors(false);
            player.driven.last_ms = Some(1000);
            let mut run = super::Run {
                now_ms: 1016,
                held: false,
                mover: benilla_movement::query::Mover {
                    locally_controlled: true,
                    active_mover: true,
                    ghost: true,
                },
                asked: Asked::default(),
                events: true,
                waiting: false,
                packet_offset: 0,
                flags2: 0,
                seat: None,
                stage: super::Stage::Start,
            };
            while !player.driven.step(
                &mut run,
                &[],
                &mut floor,
                &|_| None,
                &|_| false,
                &|_| true,
                super::super::movement_net::SendMemory {
                    angles: &mut player.reported_angles,
                    told_falling: &mut player.told_falling,
                    turn: &mut player.deferred_turn,
                    pitch: &mut player.deferred_pitch,
                },
            ) {
                // The unroot's ack stopped it for the mover sync.
                assert!(run.asked.sync_at.take().is_some());
            }
            assert_eq!(player.driven.block.flags & mf::FALLING, 0, "it landed");
            assert!(run.asked.landing.is_some());
            run.asked
        };

        let mut released = crate::player::Player::default();
        released.driven.block.flags = mf::ROOT;
        released.driven.queue.enqueue(Queued {
            time: 1000,
            event: MoveEvent::Server(OwedAck::Mode {
                msg: benilla_session::net::MoveModeMessage {
                    guid: 7,
                    counter: 2,
                    mode: benilla_protocol::MoveMode::Root,
                    apply: false,
                    arrival: 0,
                },
                flipped: move_flags::ROOT,
                before: move_flags::ROOT,
                before2: 0,
            }),
        });
        let asked = land(&mut released);
        assert!(matches!(asked.ran[0].kind, Sent::Ack(OwedAck::Mode { .. })));
        assert!(asked.ran[0].status.flags.contains(move_flags::FALLING));
        assert!(asked.fall_land, "the server was told of the fall");

        let mut untold = crate::player::Player::default();
        assert!(untold.driven.block.start_falling(0.0));
        let asked = land(&mut untold);
        assert!(asked.ran.is_empty());
        assert!(!asked.fall_land, "nothing told and no drop");
    }

    /// A swimmer boarding a deck, by the step's collision (`0x6ec7b0` -> `0x6ec400`) or a move's
    /// forced transport (`0x73c926` -> `0x6f0c70` -> `0x6ec400`): the change stops the swim by the
    /// raw verb (`0x6ec717` -> `0x98bff0`), SWIMMING and the climb gone, the pitch and its bits
    /// unless the second word keeps them, and a body not rooted starts to fall from rest
    /// (`0x988370`); a rooted one does not (`0x988376`). Leaving for none stops nothing
    /// (`0x6ec647`), nor does staying on the same deck (`0x6ec414`).
    #[test]
    fn boarding_a_deck_stops_a_swim_on_the_block() {
        let guid = 0xB0A7;
        let decks = [Deck {
            guid,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: deck_matrix(&Transform::default()),
            hull: None,
        }];
        let swimmer = |extra: u32, flags2: u16| {
            let mut b = MoveBlock {
                flags: mf::FORWARD | extra,
                flags2,
                ..Default::default()
            };
            b.start_swim();
            b.flags |= mf::ASCENDING | mf::PITCH_UP;
            b.pitch = 0.5;
            b
        };
        let by_step = |mut b: MoveBlock, to: u64| {
            let (mut asked, mut deadline, mut path) = (Asked::default(), 0, None);
            let mut player = crate::player::Player::default();
            let mut unit = PlayerUnit {
                asked: &mut asked,
                deadline: &mut deadline,
                decks: &decks,
                repick: &mut Repicks::default(),
                path: &mut path,
                target: &|_| None,
                liquid: &|_| false,
                present: &|_| true,
                events: None,
                waiting: false,
                waited: false,
                packet_offset: 0,
                send: super::super::movement_net::memory(&mut player),
                flags2: 0,
                seat: None,
                mover: true,
            };
            unit.set_transport(&mut b, to);
            b
        };
        let by_move = |b: MoveBlock, to: u64| {
            let mut d = Driven {
                block: b,
                ..Default::default()
            };
            d.take_transport(to, &decks);
            d.block
        };
        for (how, board) in [
            ("step", &by_step as &dyn Fn(MoveBlock, u64) -> MoveBlock),
            ("move", &by_move as &dyn Fn(MoveBlock, u64) -> MoveBlock),
        ] {
            let b = board(swimmer(0, 0), guid);
            assert_eq!(b.transport, guid, "{how}: aboard");
            assert_eq!(
                b.flags & (mf::SWIMMING | mf::ASCENDING),
                0,
                "{how}: stopped"
            );
            assert_eq!(b.flags & mf::PITCH_UP, 0, "{how}: the pitch bits go");
            assert_eq!(b.pitch, 0.0, "{how}: and the pitch");
            assert_ne!(b.flags & mf::FALLING, 0, "{how}: a fall from rest");
            assert_eq!(
                (b.fall_time_ms, b.fall_velocity),
                (0, 0.0),
                "{how}: at rest"
            );
            let b = board(swimmer(mf::ROOT, 0), guid);
            assert_eq!(b.flags & mf::SWIMMING, 0, "{how}: rooted, stopped");
            assert_eq!(b.flags & mf::FALLING, 0, "{how}: rooted, no fall");
            let b = board(swimmer(0, 0x20), guid);
            assert_ne!(
                b.flags & mf::PITCH_UP,
                0,
                "{how}: the second word keeps the bits"
            );
            assert_eq!(b.pitch, 0.5, "{how}: and the pitch");
            let mut aboard = swimmer(0, 0);
            aboard.transport = guid;
            let b = board(aboard, guid);
            assert_ne!(
                b.flags & mf::SWIMMING,
                0,
                "{how}: the same deck changes nothing"
            );
            let mut leaving = swimmer(0, 0);
            leaving.transport = guid;
            let b = board(leaving, 0);
            assert_eq!(b.transport, 0, "{how}: off the deck");
            assert_ne!(
                b.flags & mf::SWIMMING,
                0,
                "{how}: leaving for none stops nothing"
            );
        }
    }

    /// Whether a rider at deck-local `at` stays aboard when a move asks to leave (`0x6ec7b0`).
    fn kept(hull: Option<TransportHull>, at: MVec3) -> bool {
        let guid = 0xB0A7;
        let decks = [Deck {
            guid,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: deck_matrix(&Transform::default()),
            hull,
        }];
        let mut b = MoveBlock {
            transport: guid,
            position: at,
            ..Default::default()
        };
        let (mut asked, mut deadline, mut path) = (Asked::default(), 0, None);
        let mut player = crate::player::Player::default();
        let mut unit = PlayerUnit {
            asked: &mut asked,
            deadline: &mut deadline,
            decks: &decks,
            repick: &mut Repicks::default(),
            path: &mut path,
            target: &|_| None,
            liquid: &|_| false,
            present: &|_| true,
            events: None,
            waiting: false,
            waited: false,
            packet_offset: 0,
            send: super::super::movement_net::memory(&mut player),
            flags2: 0,
            seat: None,
            mover: true,
        };
        !unit.set_transport(&mut b, 0) && b.transport == guid
    }

    /// The path we drive on runs out in an event (`0x6eb1f5`), a parabola or a falling one in the
    /// landing in its place (`0x6eb1bf`-`0x6eb1cc`).
    #[test]
    fn a_driven_paths_end_is_an_event_or_a_landing() {
        use benilla_movement::spline::{Path, ENDED, FALLS, PARABOLIC};
        // With no path run out (`None`), a step's landing goes by the fall it began with
        // (`0x5fede0` at `0x762f91`).
        for (path, fell, event, loud) in [
            (Some(0), false, true, None),
            (Some(FALLS), false, false, Some(false)),
            (Some(PARABOLIC), false, false, Some(true)),
            (None, false, false, Some(false)),
            (None, true, false, Some(true)),
        ] {
            let mut b = MoveBlock {
                flags: mf::FORWARD,
                ..Default::default()
            };
            let falling = if path.is_none() { mf::FALLING } else { 0 };
            let mut path = path.map(|flags| Path {
                flags: flags | ENDED,
                ..Default::default()
            });
            let what = format!("{:?} {fell}", path.as_ref().map(|p| p.flags));
            let (mut asked, mut deadline) = (Asked::default(), 0);
            let mut repick = Repicks::default();
            let mut player = crate::player::Player::default();
            let mut unit = PlayerUnit {
                asked: &mut asked,
                deadline: &mut deadline,
                decks: &[],
                repick: &mut repick,
                path: &mut path,
                target: &|_| None,
                liquid: &|_| false,
                present: &|_| true,
                events: None,
                waiting: false,
                waited: false,
                packet_offset: 0,
                send: super::super::movement_net::memory(&mut player),
                flags2: 0,
                seat: None,
                mover: true,
            };
            let e = benilla_movement::resolve::StepEvents {
                flags: mf::FORWARD | falling,
                left: 0,
                fell_with_speed: fell,
                ..Default::default()
            };
            unit.step_events(&mut b, &e);
            assert!(path.is_none(), "{what}: finished");
            let cue = repick.take().expect("told");
            assert_eq!(cue.0 != 0, event, "{what}");
            assert_eq!(cue.1.landed.map(|l| l.loud), loud, "{what}");
        }
    }

    /// A path we drive on with no move left on it, as a root leaves it, stops with the update
    /// (`0x6f0b78`), which lands a parabola (`0x6eae9c`) and tells nothing of another.
    #[test]
    fn a_rooted_driven_parabola_lands_as_it_stops() {
        use benilla_movement::spline::{Path, PARABOLIC};
        for (flags, want) in [(PARABOLIC, Some((true, mf::ROOT))), (0, None)] {
            let mut player = crate::player::Player::default();
            let mut path = Some(Path {
                flags,
                duration_ms: 1000,
                duration_mod: 1.0,
                ..Default::default()
            });
            let mut b = MoveBlock {
                flags: mf::FORWARD,
                ..Default::default()
            };
            path.as_ref().unwrap().sync(&mut b);
            b.try_root();
            let (mut asked, mut deadline) = (Asked::default(), 0);
            let mut repick = Repicks::default();
            let mut unit = PlayerUnit {
                asked: &mut asked,
                deadline: &mut deadline,
                decks: &[],
                repick: &mut repick,
                path: &mut path,
                target: &|_| None,
                liquid: &|_| false,
                present: &|_| true,
                events: None,
                waiting: false,
                waited: false,
                packet_offset: 0,
                send: super::super::movement_net::memory(&mut player),
                flags2: 0,
                seat: None,
                mover: true,
            };
            unit.run_commands(&mut b, 100);
            assert!(path.is_none(), "{flags:#x}: stopped");
            let landed = repick.take().map(|c| (c.0, c.1.landed));
            assert!(landed.is_none_or(|(stamp, _)| stamp == 0), "{flags:#x}");
            let landed = landed.and_then(|l| l.1).map(|l| (l.loud, l.flags.bits()));
            assert_eq!(landed, want, "{flags:#x}");
        }
    }

    /// Leaving is refused inside the WMO's hull and taken outside it; a hull with no planes holds
    /// every point (`0x7aea10`), and one not read lets the body go.
    #[test]
    fn the_hull_holds_a_rider_aboard() {
        let cube = vec![
            [1.0, 0.0, 0.0, -5.0],
            [-1.0, 0.0, 0.0, -5.0],
            [0.0, 1.0, 0.0, -5.0],
            [0.0, -1.0, 0.0, -5.0],
            [0.0, 0.0, 1.0, -5.0],
            [0.0, 0.0, -1.0, -5.0],
        ];
        let inside = MVec3::new(1.0, -3.0, 2.0);
        let outside = MVec3::new(0.0, 9.0, 0.0);
        let hull = |planes: Vec<[f32; 4]>| Some(TransportHull::Planes(planes.into()));
        assert!(kept(hull(cube.clone()), inside));
        assert!(!kept(hull(cube), outside));
        assert!(kept(hull(Vec::new()), outside));
        assert!(!kept(None, inside));
    }

    /// An M2 car holds a rider in its collision box and up to 1.654 yd over it (`0x77ffb0`), not
    /// under it or beside it.
    #[test]
    fn a_cars_box_holds_a_rider_up_to_head_height_over_it() {
        let car = || {
            Some(TransportHull::Car(benilla_movement::math::Bounds::new(
                MVec3::new(-2.0, -3.0, -1.0),
                MVec3::new(2.0, 3.0, 0.5),
            )))
        };
        for (at, held) in [
            ([0.0, 0.0, 0.5], true),
            ([2.0, -3.0, -1.0], true),
            ([0.0, 0.0, 2.154], true),
            ([0.0, 0.0, 2.155], false),
            ([0.0, 0.0, -1.01], false),
            ([2.01, 0.0, 0.0], false),
            ([0.0, 3.01, 0.0], false),
        ] {
            let [x, y, z] = at;
            assert_eq!(kept(car(), MVec3::new(x, y, z)), held, "{at:?}");
        }
    }
}
