//! Another player's body on 12340's movement layer: each relayed `MSG_MOVE_*` is a status queued
//! by its fire time, taken at that time inside the frame's update (`0x6f09f0`), which moves the
//! body between statuses as the flags say and blends it toward the next.

use crate::units::creature_anim::move_event::{
    flushed_relay_repicks, queued_relay_repicks, Repicks,
};
use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::blend::{Status, RELAYED};
use benilla_movement::block::MoveBlock;
use benilla_movement::flags::{self as mf, KEEPS_LISTED};
use benilla_movement::gather::Gather;
use benilla_movement::lists::FacetLists;
use benilla_movement::math::{Matrix, Vec2 as MVec2, Vec3 as MVec3};
use benilla_movement::query::Mover;
use benilla_movement::resolve::{Executed, Resolve, StepEvents, Unit};
use benilla_movement::world::FacetSource;
use benilla_protocol::{JumpInfo, RelayVerb, SplineMode};
use bevy::prelude::*;
use bevy::time::Real;
use std::collections::VecDeque;

use crate::player::{GRAVITY, TERMINAL_VELOCITY};
use crate::units::creature_anim::{move_flags, FallStart};

use super::body::{hover_keeps_listed, spline_verb, UnitBody};
use super::relay::{PendingMove, RelayChain, RelayMove};
use super::{yaw_of, MoveEventCue, Spline};
use benilla_session::net::{ActiveMover, UnitSpeeds};

/// Another player's movement state as the animation reads it, mirrored from its [`RemoteBody`]
/// after each frame's update; the WoW-space pose the `Transform` is derived from.
#[derive(Component, Clone)]
#[require(super::MoveEventCue)]
pub(crate) struct RemoteMotion {
    pub(crate) wow_pos: [f32; 3],
    pub(crate) orientation: f32,
    /// The movement object's `moveFlags`.
    pub(crate) flags: MoveFlags,
    /// The swim pitch, radians up, `0.0` unless `SWIMMING`.
    pub(crate) pitch: f32,
    /// The speed along the move's direction, yd/s (`[movement+0x8c]`).
    pub(crate) speed: f32,
    /// The speed the flags move it at (`0x987570`), which picks and rates the gait; `None` before
    /// its first update.
    pub(crate) base_speed: Option<f32>,
    /// Yd/s, +Z up, while falling; `0` otherwise.
    pub(crate) vertical_velocity: f32,
    /// What its block says of the air; `None` before its first update.
    pub(crate) air: Option<crate::units::creature_anim::AirState>,
    /// The fall's `(cos, sin) * xyspeed`; `[0; 2]` otherwise.
    pub(crate) jump_xy_vel: [f32; 2],
    /// The takeoff Z of the relayed arc, `None` if the mover entered view airborne.
    pub(crate) fall_start_z: Option<f32>,
    /// What started the fall under way.
    pub(crate) fall: Option<FallStart>,
    /// Relayed moves by fire-time, the reference's movement `+0x140` queue.
    pub(crate) pending: VecDeque<PendingMove>,
    pub(crate) relay: RelayChain,
    /// Real-time ms and position of the last taken status, `0.0` before the first.
    pub(crate) last_apply_ms: f64,
    pub(crate) last_apply_pos: [f32; 3],
}

impl RemoteMotion {
    /// The state a unit's first relayed move seeds.
    pub(crate) fn seeded(mv: &RelayMove, now_ms: f64) -> Self {
        Self {
            wow_pos: mv.position,
            orientation: mv.orientation,
            flags: MoveFlags::empty(),
            pitch: 0.0,
            speed: 0.0,
            base_speed: None,
            vertical_velocity: 0.0,
            air: None,
            jump_xy_vel: [0.0; 2],
            fall_start_z: None,
            // 12340 queues a first move too, so its jump event plays (`0x6efd01`).
            fall: (mv.verb == RelayVerb::Jump).then_some(FallStart::Jump(now_ms as u32)),
            pending: VecDeque::new(),
            relay: RelayChain::default(),
            last_apply_ms: now_ms,
            last_apply_pos: mv.position,
        }
    }

    /// The block as the animation reads it, its pose in the world: on a transport through its
    /// `deck`, and as it was with none.
    fn mirror(&mut self, b: &MoveBlock, deck: Option<&Deck>) {
        let falling = b.flags & mf::FALLING != 0;
        let travels = falling || b.flags & mf::MOVING != 0;
        if b.transport == 0 {
            self.wow_pos = [b.position.x, b.position.y, b.position.z];
            self.orientation = b.facing;
        } else if let Some((_, m, yaw)) = deck {
            let w = benilla_movement::matrix::transform(b.position, m);
            self.wow_pos = [w.x, w.y, w.z];
            self.orientation = b.facing + yaw;
        }
        self.pitch = b.pitch;
        self.flags = MoveFlags::from_bits(b.flags & !mf::ON_TRANSPORT)
            | (self.flags & move_flags::ON_TRANSPORT);
        self.fall = FallStart::of(self.fall, b);
        self.speed = if travels { b.current_speed } else { 0.0 };
        self.base_speed = Some(b.move_speed(false) as f32);
        self.vertical_velocity = if falling {
            -(benilla_movement::fall::fall_speed(b) as f32)
        } else {
            0.0
        };
        self.jump_xy_vel = if falling {
            [
                b.move_dir_2d.x * b.current_speed,
                b.move_dir_2d.y * b.current_speed,
            ]
        } else {
            [0.0; 2]
        };
        self.air = Some(crate::units::creature_anim::AirState::of(b));
    }

    #[cfg(test)]
    pub(crate) fn for_test(speed: f32, pitch: f32) -> Self {
        Self {
            wow_pos: [0.0; 3],
            orientation: 0.0,
            flags: MoveFlags::empty(),
            pitch,
            speed,
            base_speed: None,
            vertical_velocity: 0.0,
            air: None,
            jump_xy_vel: [0.0; 2],
            fall_start_z: None,
            fall: None,
            pending: VecDeque::new(),
            relay: RelayChain::default(),
            last_apply_ms: 0.0,
            last_apply_pos: [0.0; 3],
        }
    }
}

/// Another player's movement block, the facet lists its gathers cache, the clock of its last
/// update and the translation it last wrote, to tell a write from elsewhere.
#[derive(Component, Clone, Debug, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct RemoteBody {
    pub(crate) block: MoveBlock,
    pub(crate) lists: FacetLists,
    pub(crate) last_ms: Option<u32>,
    pub(crate) wrote: Option<Vec3>,
    /// On the movers list (`+0x34`): the frame's walk decides only a listed body's swim.
    pub(crate) listed: bool,
    /// A decision the world could not answer yet, a still status's (`0x6eb9a6`) or a walk's
    /// (`0x6f0bba`), owed until it can.
    pub(crate) swim_owed: bool,
    /// The move that seeded the body, until its first frame has looked up its transport.
    seed: Option<RelayMove>,
}

impl RemoteBody {
    /// The body a unit's first relayed move places, taken at `now` (`0x6eb8ef`), its fall
    /// started from its fall time (`0x988990`).
    pub(crate) fn seeded(mv: &RelayMove, now: u32) -> Self {
        let mut block = MoveBlock::default();
        let s = status_of(mv, now);
        block.transport = s.transport;
        block.take_status(&s, RELAYED);
        relayed_verb(&mut block, mv.verb, &mut Repicks::default());
        Self {
            block,
            last_ms: Some(now),
            // The queue runs the first move (`0x6eb8e0`), which lists the body (`0x6ec950`).
            listed: true,
            seed: Some(mv.clone()),
            ..Default::default()
        }
    }

    /// The first move's look at its transport, once the unit has its rider tail or none: 12340
    /// queues it (`0x6eb8e0`), and one naming a transport not held writes nothing (`0x6ea9d0`).
    /// The body stands where the unit does, at `at` facing `facing`.
    fn settle(&mut self, rides: bool, at: Vec3, facing: f32) {
        let Some(mv) = self.seed.take() else {
            return;
        };
        if self.block.transport == 0 || rides {
            return;
        }
        self.block = MoveBlock::default();
        self.relocate(at);
        self.block.set_facing(facing, 0.0);
        refused_verb(&mut self.block, &mv, &mut Repicks::default());
        self.wrote = Some(at);
    }

    /// The queue's flush on the block (`0x6ed7e0`): nothing left to blend toward, and off a path
    /// (`walks`) halted (`0x6ed871`).
    pub(in crate::net) fn flush(&mut self, walks: bool) {
        self.block.set_blend(None, 0);
        if !walks {
            self.block.halt();
        }
    }

    /// Puts the body where something other than the move put it; the anchors move with it.
    fn relocate(&mut self, pos: Vec3) {
        let [x, y, z] = bevy_to_wow(pos);
        self.block.position = MVec3::new(x, y, z);
        self.block.update_anchors(false);
        self.lists = FacetLists::default();
    }
}

/// A relayed move as the status the queue keeps, at `time` (`0x6eb730`): on a transport, its
/// transport-local position and facing (`0x9872c0`), which the body then moves in.
fn status_of(mv: &RelayMove, time: u32) -> Status {
    let j = mv.jump.unwrap_or_default();
    let (position, facing) = match &mv.transport {
        Some(t) => (MVec3::new(t.pos.x, t.pos.y, t.pos.z), t.orientation),
        None => (
            MVec3::new(mv.position[0], mv.position[1], mv.position[2]),
            mv.orientation,
        ),
    };
    Status {
        time,
        flags: mv.flags.bits(),
        flags2: mv.flags2,
        position,
        facing,
        pitch: mv.pitch,
        fall_time_ms: mv.fall_time,
        fall_velocity: j.zspeed,
        jump_dir: MVec2::new(j.cos_angle, j.sin_angle),
        jump_speed: j.xy_speed,
        climb_start_z: mv.spline_elevation,
        transport: mv.transport.map_or(0, |t| t.guid),
        blends: true,
        teleport: mv.verb == RelayVerb::Teleport,
    }
}

/// A fire time on the body's ms clock.
fn fire_of(p: &PendingMove) -> u32 {
    p.fire_ms as u32
}

/// The verb a relay opcode runs after its status: `MSG_MOVE_ROOT` tries the root (`0x6ee5d0` →
/// `0x98c4f0`), `MSG_MOVE_UNROOT` lifts it (`0x98c550`), and the mode relays run the side effect
/// their new flags imply. Whether it applied: a refused jump does not (`0x6f0dfc`).
fn relayed_verb(b: &mut MoveBlock, verb: RelayVerb, repick: &mut Repicks) -> bool {
    match verb {
        RelayVerb::Root(true) => b.try_root(),
        RelayVerb::Root(false) => b.un_root(false),
        // `0x6eef9c`: a hover on jumps (`0x6eefa0`), off tries a fall (`0x6eefa7`).
        RelayVerb::Hover if b.flags & mf::HOVER != 0 => {
            b.start_jump(false);
        }
        RelayVerb::Hover => {
            b.start_falling_unless_free();
        }
        // `0x6eee10`: water walk off tries a fall.
        RelayVerb::WaterWalk if b.flags & mf::WATER_WALKING == 0 => {
            b.start_falling_unless_free();
        }
        // `0x6ee732`: the anchors move to the body, then the gravity change runs.
        RelayVerb::Gravity => {
            b.update_anchors(false);
            let (old, jumped) = (b.flags, b.falls_with_speed());
            super::body::gravity_state_changed(b);
            // `0x6ebafc`: a fall gravity's loss ended lands, from the word without its bit.
            repick.stepped(old & !mf::DISABLE_GRAVITY, b, jumped);
        }
        // `0x6f0df5`: a jump taken at once starts after its status, refused while it falls.
        RelayVerb::Jump => return b.start_jump(true),
        // `0x6ef11b`: can-fly off ends a flight and clears the bit.
        RelayVerb::CanFly if b.flags & mf::CAN_FLY == 0 => {
            if b.flags & mf::FLYING != 0 {
                b.stop_flying();
            }
            b.flags &= !mf::CAN_FLY;
        }
        _ => {}
    }
    true
}

/// A queued speed relay's speed into the block, through its change (`0x98a0b0` and siblings).
fn write_speed(b: &mut MoveBlock, mv: &RelayMove) {
    use benilla_movement::verbs::Speed;
    use benilla_protocol::SpeedKind as K;
    let (RelayVerb::Value(Some(kind)), Some(v)) = (mv.verb, mv.speed) else {
        return;
    };
    let which = match kind {
        K::Walk => Speed::Walk,
        K::Run => Speed::Run,
        K::RunBack => Speed::RunBack,
        K::Swim => Speed::Swim,
        K::SwimBack => Speed::SwimBack,
        K::Flight => Speed::Flight,
        K::FlightBack => Speed::FlightBack,
        K::TurnRate => return b.turn_rate = v,
        K::PitchRate => return b.pitch_rate = v,
    };
    b.change_speed(which, v);
}

/// The same speed into the unit's component, which the block is filled from each frame.
fn store_speed(speeds: &mut Option<Mut<UnitSpeeds>>, mv: &RelayMove) {
    if let (Some(s), RelayVerb::Value(Some(kind)), Some(v)) = (speeds, mv.verb, mv.speed) {
        crate::net::objects::put_speed(&mut s.0, kind, v);
    }
}

/// The speeds still queued into the unit's component, for one whose queue is dropped.
pub(crate) fn store_queued_speeds(world: &mut World, e: Entity) {
    let Some(rm) = world.get::<RemoteMotion>(e) else {
        return;
    };
    let queued: Vec<RelayMove> = rm.pending.iter().map(|p| p.mv.clone()).collect();
    let mut speeds = world.get_mut::<UnitSpeeds>(e);
    for mv in &queued {
        store_speed(&mut speeds, mv);
    }
}

/// Whether a status boards a transport not held, which fails its change of transport
/// (`0x6ea415`); one naming the transport the unit is on looks nothing up (`0x6ea1e0`).
fn boards_unheld(on: u64, to: u64, held: impl Fn(u64) -> bool) -> bool {
    to != 0 && to != on && !held(to)
}

/// The verb of a queued status that is not written, which runs all the same (`0x6efa73`,
/// `0x6ed160`): a mode's own bit, then its side effect. A start's or stop's bit is not kept
/// (docs/deviations/bugs.md).
fn refused_verb(b: &mut MoveBlock, mv: &RelayMove, repick: &mut Repicks) -> bool {
    // `0x6efe0b`, `0x6efe3f`: the run mode is set ahead of the refusal.
    if mv.verb == RelayVerb::RunMode {
        b.set_run_mode(mv.flags.bits() & mf::WALKING == 0);
        return true;
    }
    let bit = match mv.verb {
        RelayVerb::Hover => mf::HOVER,
        RelayVerb::WaterWalk => mf::WATER_WALKING,
        RelayVerb::Gravity => mf::DISABLE_GRAVITY,
        RelayVerb::CanFly => mf::CAN_FLY,
        _ => 0,
    };
    b.flags ^= (b.flags ^ mv.flags.bits()) & bit;
    relayed_verb(b, mv.verb, repick)
}

/// A status that failed its change of transport takes its unit off the one it has, `on`
/// (`0x6ea378`), and it stands where that carried it (docs/deviations/bugs.md).
fn drop_transport(commands: &mut Commands, e: Entity, on: Option<u64>, cue: bool) {
    commands.queue(move |world: &mut World| {
        let on = on.and_then(|g| {
            world
                .get_resource::<benilla_session::net::GuidIndex>()?
                .0
                .get(&g)
                .copied()
        });
        leave_transport(world, e, on, cue);
    });
}

/// The transport lookup a body's frame reads (`0x74b340`), and the status it refused, after which
/// the frame takes no more, so the unit is off its old transport for the next.
pub(in crate::net) struct Boarding<'a> {
    pub(in crate::net) held: &'a dyn Fn(u64) -> bool,
    pub(in crate::net) refused: Option<Taken>,
}

/// The server's speeds into a block, each through its change (`0x98a0b0` and siblings).
pub(crate) fn take_speeds(b: &mut MoveBlock, s: &benilla_protocol::MoveSpeeds) {
    use benilla_movement::verbs::Speed;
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

/// A status taken, and whether the queue ran it, not one due as it arrived.
pub(in crate::net) type Taken = (RelayMove, bool);

/// The second word's bit of a teleport whose change of seat animates.
const TELEPORT_CUE: u16 = 0x2000;

/// Whether a status's change of seat animates (`0x74b840`): one the queue `ran` does (`0x6f07c1`),
/// one due as it arrives does not (`0x6eb939`), and a teleport by its own word (`0x6ecf95`).
fn cues(mv: &RelayMove, ran: bool) -> bool {
    match mv.verb {
        RelayVerb::Teleport => mv.flags2 & TELEPORT_CUE != 0,
        _ => ran,
    }
}

/// The relayed unit's side of its move: the queued statuses it is cut at and takes, what it took
/// and how far it fell, for the animation.
struct RelayUnit<'a> {
    pending: &'a mut VecDeque<PendingMove>,
    taken: &'a mut Vec<Taken>,
    /// A fall that ended: its drop below the fall's highest point.
    landed: &'a mut Option<f64>,
    /// The events that re-pick the unit's base (`0x73ac30`).
    repick: &'a mut Repicks,
    /// What started the fall under way ([`RemoteMotion::fall`]).
    fall: &'a mut Option<FallStart>,
    /// The guid a `uap` trace writes, `None` untraced; and the status it noted before the move.
    traced: Option<u64>,
    noted: String,
    held: &'a dyn Fn(u64) -> bool,
    refused: &'a mut Option<Taken>,
}

impl RelayUnit<'_> {
    /// Whether the queue's head is a teleport onto a transport not held, which waits there until
    /// it is (`0x6ef8cc`, `0x71c600`).
    fn waits(&self) -> bool {
        self.pending.front().is_some_and(|p| {
            p.mv.verb == RelayVerb::Teleport
                && p.mv
                    .transport
                    .is_some_and(|t| t.guid != 0 && !(self.held)(t.guid))
        })
    }
}

impl Unit for RelayUnit<'_> {
    /// Only the unit the client moves boards a transport (`0x6ec7b0`).
    fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
        false
    }

    /// The skip is told to the server only for the unit the client moves (`0x6e9b20`).
    fn skip_time(&mut self, _: &MoveBlock, _: u32) {}

    fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}

    fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
        b.apply_pending().0 != 0
    }

    /// `0x73d4a0`: a fall that ended in the move lands the unit.
    fn step_events(&mut self, b: &mut MoveBlock, e: &StepEvents) {
        if e.flags & mf::FALLING != 0 && b.flags & mf::FALLING == 0 {
            *self.landed = Some(benilla_movement::fall::drop_below_apex(b));
            *self.fall = None;
        }
        self.repick.stepped(e.flags, b, e.fell_with_speed);
    }

    fn queued(&self) -> Option<Status> {
        if self.refused.is_some() || self.waits() {
            return None;
        }
        self.pending.front().map(|p| status_of(&p.mv, fire_of(p)))
    }

    /// `0x6ef860` over the relayed nodes due by `time`: each writes its status (`0x6ea9b0`) and
    /// the blend turns toward the next (`0x6f0812`).
    fn run_commands(&mut self, b: &mut MoveBlock, time: u32) -> Executed {
        while self.refused.is_none()
            && !self.waits()
            && self.pending.front().is_some_and(|p| fire_of(p) <= time)
        {
            let p = self.pending.pop_front().expect("front checked");
            // `0x6ef92d`: each node run clears the wait since the last status (`+0x134`).
            b.start_delay_ms = 0;
            // `0x6efccf`: a queued jump starts before its status is written (`0x6f07d9`), and only
            // one that starts raises the jump event (`0x6efcd6`, `0x6efd01`).
            if p.mv.verb == RelayVerb::Jump && b.start_jump(true) {
                *self.fall = Some(FallStart::Jump(fire_of(&p)));
            }
            // `0x6f00b8`: a queued speed is written ahead of its status too.
            write_speed(b, &p.mv);
            // The status's transport first, then the status in its frame (`0x6ea9b0`).
            let s = status_of(&p.mv, fire_of(&p));
            let (before, jumped) = (b.flags, b.falls_with_speed());
            let refused = boards_unheld(b.transport, s.transport, self.held);
            if refused {
                // `0x6efa59`: a status with no FALLING lands a falling unit before it is refused,
                // with no landing event (`0x6f07e0`).
                if s.flags & mf::FALLING == 0 {
                    b.stop_falling();
                }
            } else {
                b.transport = s.transport;
                b.write_status(&s);
            }
            // The node's event over the word it finds (`0x7413f0`), then the landing (`0x6f07f6`).
            self.repick.event(queued_relay_repicks(p.mv.verb, before));
            if !refused {
                self.repick.stepped(before, b, jumped);
            }
            // `0x6efa59`, `0x6f07f6`: a status with no FALLING lands a falling unit.
            if b.flags & mf::FALLING == 0 {
                *self.fall = None;
            }
            if refused {
                refused_verb(b, &p.mv, self.repick);
            } else {
                relayed_verb(b, p.mv.verb, self.repick);
            }
            // `0x6ebad7`: gravity's loss lands it too.
            if b.flags & mf::FALLING == 0 {
                *self.fall = None;
            }
            let next = self.pending.front_mut().map(|n| {
                n.armed = true;
                status_of(&n.mv, fire_of(n))
            });
            b.set_blend(next.as_ref(), time);
            if refused {
                *self.refused = Some((p.mv, true));
            } else {
                self.taken.push((p.mv, true));
            }
        }
        Executed::Listed
    }

    fn traces_applies(&self) -> bool {
        self.traced.is_some()
    }

    fn applying(&mut self, _: &MoveBlock) {
        self.noted = crate::player::status_json(self.queued().as_ref());
    }

    fn applied(&mut self, before: &MoveBlock, time: u32, ms: u32, after: &MoveBlock) {
        if let Some(g) = self.traced {
            crate::player::unit_apply(g, time, ms, true, before, after, &self.noted);
        }
    }
}

/// What `unit_move` did with an inbound relayed move: the `out=` field of the `rly` trace, which
/// logs discarded arrivals too.
#[derive(Clone, Copy)]
pub(in crate::net) enum RelayOutcome {
    /// Queued for the movement update, which takes it at its fire time.
    Queued,
    /// The unit's first packet, placed at once.
    Seed,
    /// A server-authored pose for our own mover, handed to the controller as a
    /// [`benilla_session::net::SelfMoveMessage`] at arrival. Deviation: the reference paces a self move
    /// through the same replay chain as a remote's, which would only delay a correction to our own
    /// pose.
    SelfMover,
    /// No entity for this guid: the packet changes nothing.
    Unknown,
}

impl RelayOutcome {
    fn tag(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Seed => "seed",
            Self::SelfMover => "self",
            Self::Unknown => "UNKNOWN-GUID",
        }
    }
}

/// The `rly` trace line per inbound relayed move: stamp, flags, outcome, schedule lead and queue
/// depth.
pub(in crate::net) fn trace_relay(
    guid: u64,
    mv: &RelayMove,
    chain: &RelayChain,
    now_ms: f64,
    queued: usize,
    out: RelayOutcome,
) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let lead = chain.lead_ms(now_ms);
    let kind = match mv.verb {
        RelayVerb::Heartbeat => "hb",
        RelayVerb::Teleport => "tp",
        RelayVerb::Root(_) => "rt",
        RelayVerb::Pose => "tr",
        RelayVerb::Jump => "jp",
        RelayVerb::RunMode => "rm",
        RelayVerb::Status => "st",
        RelayVerb::Value(_) => "vl",
        RelayVerb::SwimFlyTransition(_) => "sf",
        RelayVerb::Hover => "hv",
        RelayVerb::WaterWalk => "ww",
        RelayVerb::Gravity => "gr",
        RelayVerb::CanFly => "cf",
    };
    // The jump tail's horizontal launch in world XY, and the pose's facing beside it.
    let jump = mv.jump.map_or(String::new(), |j| {
        format!(
            " o={:.3} jump=[{:+.2},{:+.2}]",
            mv.orientation,
            j.cos_angle * j.xy_speed,
            j.sin_angle * j.xy_speed
        )
    });
    benilla_assets::trace::line(
        "rly",
        &format!(
            "guid={guid:#x} {kind} wire={} flags={:#x} pitch={:+.3} out={} lead={lead:7.1} q={queued}{jump}",
            mv.wire_ms,
            mv.flags,
            mv.pitch,
            out.tag()
        ),
    );
}

/// Ms of moving with nothing queued before the runaway watch reports; a moving unit sends a
/// heartbeat at least every 500 ms.
const RUNAWAY_SILENCE_MS: f64 = 2000.0;

/// The runaway watch (tag `run`): one line per silent second for a mover still moving with no
/// status since, with its drift from the last taken position. Reporting only.
fn trace_runaway(guid_hint: Entity, rm: &RemoteMotion, now_ms: f64, silent_s: u32) {
    let d = [
        rm.wow_pos[0] - rm.last_apply_pos[0],
        rm.wow_pos[1] - rm.last_apply_pos[1],
    ];
    // Packets still landing means the server stopped relaying this unit; none means the socket.
    let (pkts, age) = benilla_session::net::io::inbound_census();
    let age = age.map_or_else(|| "never".to_string(), |ms| format!("{ms}ms"));
    benilla_assets::trace::line(
        "run",
        &format!(
            "{guid_hint} RUNAWAY flags={:#x} silent={silent_s}s drift={:.1}yd since={:.0}ms pos=[{:.1},{:.1}] netpkts={pkts} lastpkt={age}",
            rm.flags,
            d[0].hypot(d[1]),
            now_ms - rm.last_apply_ms,
            rm.wow_pos[0],
            rm.wow_pos[1],
        ),
    );
}

/// The `rem` trace's sampling period, ms.
const REMOTE_TRACE_MS: f64 = 500.0;

/// The body tilt the swim-pitch render law presents for this mover, traced beside the pitch.
fn rendered_pitch(rm: &RemoteMotion) -> f32 {
    let (_, x, _) = crate::units::creature_anim::swim_body_rotation(0.0, rm.flags, rm.pitch)
        .to_euler(bevy::math::EulerRot::YXZ);
    x
}

/// The remote-pose watch (tag `rem`), one line per mover per [`REMOTE_TRACE_MS`]:
///
/// - `dz`: this frame's height change.
/// - `drop`: how far below its last taken status's Z the mover is drawn.
/// - `pitch` / `tilt`: the pitch and the tilt rendered for it.
/// - `age`: ms since a status was last taken.
fn trace_remote(e: Entity, guid: u64, rm: &RemoteMotion, dz: f32, now_ms: f64) {
    benilla_assets::trace::line(
        "rem",
        &format!(
            "{e} guid={guid:#x} flags={:#x} pos=[{:.2},{:.2},{:.2}] pitch={:+.3} tilt={:+.3} dz={dz:+.3} \
             drop={:+.3} age={:.0}ms",
            rm.flags,
            rm.wow_pos[0],
            rm.wow_pos[1],
            rm.wow_pos[2],
            rm.pitch,
            rendered_pitch(rm),
            rm.last_apply_pos[2] - rm.wow_pos[2],
            now_ms - rm.last_apply_ms,
        ),
    );
}

/// What a taken relayed move does beyond the block: the rider tail, the swim-to-fly bit and the
/// relayed arc's takeoff height. `rider` is the unit's rider tail as it stands, and `ran` whether
/// the queue ran it ([`cues`]).
pub(in crate::net) fn apply_move(
    e: Entity,
    ev: &RelayMove,
    rm: &mut RemoteMotion,
    now_ms: f64,
    commands: &mut Commands,
    rider: Option<&crate::game_world::transport::TransportRider>,
    ran: bool,
) {
    use crate::units::creature_anim::move_flags::FALLING;
    // A transport-local pose and seat (`0x9872c0`), re-anchored each frame by `compose_riders`; no
    // tail means off. A rider staying on its deck and seat keeps its tail, which its moving body
    // writes ([`move_remote_units`]).
    let ride = ev
        .transport
        .as_ref()
        .map(|t| crate::game_world::transport::TransportRider {
            transport_guid: t.guid,
            local_pos: [t.pos.x, t.pos.y, t.pos.z],
            local_orientation: t.orientation,
            seat: t.seat,
        });
    let stays = ride
        .zip(rider)
        .is_some_and(|(to, r)| r.transport_guid == to.transport_guid && r.seat == to.seat);
    if !stays {
        let (at, cue) = (ev.position, cues(ev, ran));
        commands.queue(move |world: &mut World| {
            let on = world
                .get::<crate::game_world::transport::TransportRider>(e)
                .map(|r| r.transport_guid);
            if ride.is_none() && on.is_none() {
                return;
            }
            // A first move onto a transport not held takes the unit off its own and boards
            // nothing (`0x6ea378`, `0x6ea415`).
            let held = |g| {
                world
                    .get_resource::<benilla_session::net::GuidIndex>()
                    .is_none_or(|i| i.0.contains_key(&g))
            };
            if ride.is_some_and(|r| boards_unheld(on.unwrap_or(0), r.transport_guid, held)) {
                let on = on.and_then(|g| {
                    world
                        .get_resource::<benilla_session::net::GuidIndex>()?
                        .0
                        .get(&g)
                        .copied()
                });
                leave_transport(world, e, on, cue);
                return;
            }
            crate::units::vehicle::set_ride(world, e, ride, cue);
            // Off its transport it stands where the status puts it, written after (`0x6ea9f0`).
            if ride.is_none() {
                place_body(world, e, at);
            }
        });
    }
    let now_falling = ev.flags.intersects(FALLING);
    let was_falling = rm.flags.intersects(FALLING);
    rm.fall_start_z = fall_arc_step(was_falling, now_falling, rm.fall_start_z, ev.position[2]).0;
    // A merge through `0x77e03dff`: client-owned bits such as `ON_TRANSPORT` survive a relayed
    // word.
    rm.flags = move_flags::merge_server_authored(rm.flags, ev.flags);
    verb_component(e, ev.verb, commands);
    rm.last_apply_ms = now_ms;
    rm.last_apply_pos = ev.position;
}

/// What a relayed verb keeps beside the block.
fn verb_component(e: Entity, verb: RelayVerb, commands: &mut Commands) {
    match verb {
        // The second word's swim-to-fly bit follows the relay's (`0x6ef1f5`-`0x6ef20a`).
        RelayVerb::SwimFlyTransition(true) => {
            commands.entity(e).insert(super::modes::SwimFlyTransition);
        }
        RelayVerb::SwimFlyTransition(false) => {
            commands
                .entity(e)
                .remove::<super::modes::SwimFlyTransition>();
        }
        _ => {}
    }
}

/// A relayed unit's place off a transport, its body's, or `at` for one its first move seeds.
fn place_body(world: &mut World, e: Entity, at: [f32; 3]) {
    let body = world.get::<RemoteBody>(e).map(|b| b.block);
    let to = match body {
        Some(b) if b.transport != 0 => return,
        Some(b) => [b.position.x, b.position.y, b.position.z],
        None => at,
    };
    let to = wow_to_bevy(to);
    if let Some(mut t) = world.get_mut::<Transform>(e) {
        t.translation = to;
    }
    if let Some(mut b) = world.get_mut::<RemoteBody>(e) {
        b.wrote = Some(to);
    }
}

/// Stands a relayed unit where a flush leaves its body, for the move that flushed it to read: in the
/// world, on its deck or on its seat. The facing it shows is no part of a status.
fn stand(world: &mut World, e: Entity) {
    let Some(block) = world.get::<RemoteBody>(e).map(|b| b.block) else {
        return;
    };
    let deck = deck_of(world, block.transport);
    let Some(mut rm) = world.get_mut::<RemoteMotion>(e) else {
        return;
    };
    rm.mirror(&block, deck.as_ref());
    let own = wow_to_bevy(rm.wow_pos);
    if let Some(mut r) = world.get_mut::<crate::game_world::transport::TransportRider>(e) {
        ride_with(&mut r, &block);
    }
    let at = if block.transport == 0 || deck.is_some() {
        Some(own)
    } else {
        crate::units::vehicle::world_frame(world, e).map(|(at, _)| at)
    };
    if let (Some(at), Some(mut t)) = (at, world.get_mut::<Transform>(e)) {
        t.translation = at;
    }
    if let Some(mut b) = world.get_mut::<RemoteBody>(e) {
        b.wrote = (block.transport == 0).then_some(own).or(b.wrote);
    }
}

/// A unit's transport `on` cleared with no status of its own (`0x7576e0`, `0x6ea378`), its relayed
/// body's with it, which stands where that carried it and faces as it did there (`0x98c730`). A body
/// its relays no longer move, or on another transport, is stale and says nothing.
pub(crate) fn leave_transport(world: &mut World, e: Entity, on: Option<Entity>, cue: bool) {
    let left = on.and_then(|on| {
        let t = world.get::<Transform>(on)?;
        world.get::<RemoteMotion>(e)?;
        let b = world.get::<RemoteBody>(e)?.block;
        let ride = world.get::<crate::game_world::transport::TransportRider>(e)?;
        let (_, m, yaw) = deck_frame(b.transport, t);
        let at = benilla_movement::matrix::transform(b.position, &m);
        (b.transport == ride.transport_guid)
            .then_some((wow_to_bevy([at.x, at.y, at.z]), yaw + b.facing))
    });
    crate::units::vehicle::set_ride(world, e, None, cue);
    let (Some((at, yaw)), Some(mut b)) = (left, world.get_mut::<RemoteBody>(e)) else {
        return;
    };
    b.block.transport = 0;
    b.relocate(at);
    b.block.set_facing(yaw, 0.0);
    b.wrote = Some(at);
    if let Some(mut t) = world.get_mut::<Transform>(e) {
        t.translation = at;
    }
}

/// The rider tail of a body on that transport: its place and facing there.
fn ride_with(r: &mut crate::game_world::transport::TransportRider, b: &MoveBlock) {
    if r.transport_guid == b.transport {
        r.local_pos = [b.position.x, b.position.y, b.position.z];
        r.local_orientation = b.facing;
    }
}

/// The flush of a relayed unit's queue (`0x6ed7e0`): each status still queued is written in turn,
/// its transport first (`0x6ed718`), over what its verb did (`0x6ed160`) and with no jump of its
/// own (`0x6ed15a`); then nothing is left to blend toward, and off a path the unit halts
/// (`0x6ed871`). The move that flushes it reads the unit as that leaves it. `cue` is set by one that
/// runs now (`0x73c8ee`), and not by one held (`0x74c08a`); it is returned as it then stands, for
/// that move's own change of seat.
pub(crate) fn flush_relay(world: &mut World, e: Entity, mut cue: bool) -> bool {
    if world.get::<RemoteBody>(e).is_none() {
        return cue;
    }
    // Each in its own call, so its transport's change is made before the next one is written.
    while let Ok(Some(teleports)) = world.run_system_cached_with(flush_status, (e, cue)) {
        // A teleport takes the cue with it (`0x6ecfc5`).
        cue &= !teleports;
        stand(world, e);
    }
    let walks = world.get::<Spline>(e).is_some();
    let mut repick = Repicks::default();
    if let Some(mut body) = world.get_mut::<RemoteBody>(e) {
        let was = body.block;
        body.flush(walks);
        if !walks {
            repick.halted(was.flags, was.move_speed(false) as f32);
        }
    }
    if let (Some(cue), Some(mut told)) = (repick.take(), world.get_mut::<MoveEventCue>(e)) {
        told.tell(cue);
    }
    // One on a path has none queued (`0x6eb775`), and is where that has it.
    if !walks {
        stand(world, e);
    }
    cue
}

/// `SMSG_SPLINE_MOVE_*` on a relayed unit (`0x740ba0`): its queue flushes (`0x740bb4`), then the
/// mode's verb runs on the block its relays move. What it re-picks, or `None` with no relay state.
pub(crate) fn relayed_spline_mode(
    world: &mut World,
    e: Entity,
    mode: SplineMode,
    apply: bool,
) -> Option<Repicks> {
    world.get::<RemoteMotion>(e)?;
    world.get::<RemoteBody>(e)?;
    // `0x740ba8`: no seat cue.
    flush_relay(world, e, false);
    let told = world
        .run_system_cached_with(relayed_mode_verb, (e, mode, apply))
        .ok()??;
    // One on a path is where that has it.
    if world.get::<Spline>(e).is_none() {
        stand(world, e);
    }
    Some(told)
}

/// A relayed unit's standing word goes to its kept one as we take it over: the mover setter leaves
/// the unit's one word as its relays and `SMSG_SPLINE_MOVE_*` left it (`0x729010`).
pub(crate) fn keep_relayed_word(world: &mut World, e: Entity) {
    let Some(rm) = world.get::<RemoteMotion>(e) else {
        return;
    };
    let standing = super::standing_bits(rm.flags);
    let mut word = world
        .get::<super::UnitMoveModes>(e)
        .copied()
        .unwrap_or_default();
    word.0 |= standing;
    world.entity_mut(e).insert(word);
}

/// [`spline_verb`] on a relayed body, whose block is the unit's one word.
fn relayed_mode_verb(
    In((e, mode, apply)): In<(Entity, SplineMode, bool)>,
    facets: benilla_world::terrain_stream::WorldFacets,
    mut units: Query<(
        &mut RemoteMotion,
        &mut RemoteBody,
        Option<&mut super::UnitMoveModes>,
    )>,
) -> Option<Repicks> {
    let (mut rm, mut body, modes) = units.get_mut(e).ok()?;
    let mut unit = UnitBody {
        block: body.block,
        lists: std::mem::take(&mut body.lists),
        listed: body.listed,
        ..Default::default()
    };
    let before = unit.block.flags;
    spline_verb(&mut unit, mode, apply, &mut facets.source());
    // A unit on a path is not stood from its block, so the bits the verb changed go over here.
    let changed = before ^ unit.block.flags;
    rm.flags = rm.flags.difference(MoveFlags::from_bits(changed))
        | MoveFlags::from_bits(unit.block.flags & changed);
    (body.block, body.lists, body.listed) = (unit.block, unit.lists, unit.listed);
    // A copy in the kept word would outlive the block's.
    if let Some(mut word) = modes {
        word.set(mode, false);
    }
    Some(unit.repick)
}

/// The head of `e`'s queue written (`0x6ed0f0`): whether it teleports, or `None` with none queued.
#[allow(clippy::type_complexity)]
fn flush_status(
    In((e, cue)): In<(Entity, bool)>,
    time: Res<Time<Real>>,
    index: Res<benilla_session::net::GuidIndex>,
    mut commands: Commands,
    mut units: Query<(
        &mut RemoteMotion,
        &mut RemoteBody,
        Option<&crate::game_world::transport::TransportRider>,
        &mut MoveEventCue,
        Option<&mut UnitSpeeds>,
    )>,
) -> Option<bool> {
    let (mut rm, mut body, rider, mut told, mut speeds) = units.get_mut(e).ok()?;
    let p = rm.pending.pop_front()?;
    // A queued speed is written ahead of its event and status (`0x6ed1c0` and siblings).
    write_speed(&mut body.block, &p.mv);
    store_speed(&mut speeds, &p.mv);
    // Its verb's event comes ahead of the status (`0x6ed70a`), which lands nothing (`0x6ea9b0`).
    let mut repick = Repicks::default();
    repick.event(flushed_relay_repicks(p.mv.verb, body.block.flags));
    if let Some(cue) = repick.take() {
        told.tell(cue);
    }
    let teleports = p.mv.verb == RelayVerb::Teleport;
    let s = status_of(&p.mv, fire_of(&p));
    let on = rider.map(|r| r.transport_guid);
    // One naming a transport not held is not written (`0x6ea9d0`), a teleport neither
    // (`0x6ec447`), but takes its unit off the one it has all the same (`0x6ed718`); its verb has
    // run (`0x6ed160`), a jump's aside (`0x6ed15a`).
    if boards_unheld(on.unwrap_or(0), s.transport, |g| index.0.contains_key(&g)) {
        if p.mv.verb != RelayVerb::Jump {
            refused_verb(&mut body.block, &p.mv, &mut repick);
        }
        verb_component(e, p.mv.verb, &mut commands);
        drop_transport(&mut commands, e, on, cues(&p.mv, cue));
        return Some(teleports);
    }
    if body.block.transport != s.transport {
        body.block.transport = s.transport;
        body.lists = FacetLists::default();
    }
    body.block.write_status(&s);
    if body.block.flags & mf::FALLING == 0 {
        rm.fall = None;
    }
    let now_ms = time.elapsed_secs_f64() * 1000.0;
    apply_move(e, &p.mv, &mut rm, now_ms, &mut commands, rider, cue);
    Some(teleports)
}

/// A streamed transport: its guid, its matrix and its facing.
pub(in crate::net) type Deck = (u64, Matrix, f32);

/// The transport `guid` as a frame to move in (`0x74b4c0`).
fn deck_frame(guid: u64, t: &Transform) -> Deck {
    let m = crate::player::deck_matrix(t);
    (guid, m, crate::player::matrix_yaw(&m))
}

/// The deck `guid`, streamed.
fn deck_of(world: &World, guid: u64) -> Option<Deck> {
    let &e = world
        .get_resource::<benilla_session::net::GuidIndex>()?
        .0
        .get(&guid)?;
    world.get::<crate::game_world::transport::Transport>(e)?;
    Some(deck_frame(guid, world.get::<Transform>(e)?))
}

/// The frame a body on transport `guid` moves in: the world's, or its transport's matrix
/// (`0x74b4c0`); `None` for a transport not streamed, which leaves the body where it is.
fn frame_of(decks: &[Deck], guid: u64) -> Option<Option<Matrix>> {
    if guid == 0 {
        return Some(None);
    }
    decks.iter().find(|d| d.0 == guid).map(|d| Some(d.1))
}

/// One body's frame from `last` to `now` over `world`: each arrival not yet settled, in order, is
/// taken at once when due by `last` and caught up to it (`0x6eb8ef`, `0x6ea550`), or else waits
/// as the queue's head, which the blend turns toward (`0x6ec9f2`); then the update moves the body
/// to `now`, taking each queued status at its time. A rider moves in its transport's frame, as
/// nothing in the step reads the transport but the frame (`0x6eac40`); one whose transport is not
/// streamed only takes its statuses. The moves taken, in order, the drop of a fall that ended, and
/// the events that re-pick the base.
#[allow(clippy::too_many_arguments)]
fn move_body(
    block: &mut MoveBlock,
    lists: &mut FacetLists,
    pending: &mut VecDeque<PendingMove>,
    fall: &mut Option<FallStart>,
    swim: &mut RelaySwim<'_>,
    last: u32,
    now: u32,
    decks: &[Deck],
    boarding: &mut Boarding<'_>,
    world: &mut dyn FacetSource,
    traced: Option<u64>,
) -> (Vec<Taken>, Option<f64>, Repicks) {
    let mut taken = Vec::new();
    let mut landed = None;
    let mut repick = Repicks::default();
    let Boarding { held, refused } = boarding;
    let held = *held;
    while let Some(head) = pending
        .front_mut()
        .filter(|p| !p.armed && refused.is_none())
    {
        let fire = fire_of(head);
        if fire > last {
            head.armed = true;
            let s = status_of(&head.mv, fire);
            block.set_blend(Some(&s), last);
            // `0x6ec9c1`-`0x6ec9d7`: a status queued lists the body.
            *swim.listed = true;
            break;
        }
        let p = pending.pop_front().expect("head checked");
        let from = block.fall_start_z;
        // Taken now, and the wait since cleared (`+0x134`); its transport first, whose frame the
        // cached facets then stand in.
        let mut s = status_of(&p.mv, fire);
        let boards = boards_unheld(block.transport, s.transport, held);
        if boards {
            // The status is written ahead of its change of transport (`0x6eb8ef`, `0x6eb939`),
            // whose failure 12340 ignores; the new transport's local place and facing would read
            // as the world's, so those stay (docs/deviations/bugs.md).
            (s.transport, s.position, s.facing) = (block.transport, block.position, block.facing);
        }
        if block.transport != s.transport {
            block.transport = s.transport;
            *lists = FacetLists::default();
        }
        let (before, jumped) = (block.flags, block.falls_with_speed());
        if block.take_status(&s, RELAYED) {
            landed = Some(f64::from(from) - f64::from(s.position.z));
            *fall = None;
        }
        // The status lands the unit first (`0x6eb96a`); then, taken at once, any opcode that applied
        // re-picks (`0x741096`, `0x7409e8`).
        repick.stepped(before, block, jumped);
        let applied = relayed_verb(block, p.mv.verb, &mut repick);
        if block.flags & mf::FALLING == 0 {
            *fall = None;
        }
        repick.event(applied);
        block.start_delay_ms = 0;
        // A speed taken at once is written after its catch-up (`0x6edc10`), which the relays
        // behind it, not yet received by then, take no part in.
        let behind = p.mv.speed.map(|_| std::mem::take(pending));
        let mut unit = RelayUnit {
            pending: &mut *pending,
            taken: &mut taken,
            landed: &mut landed,
            repick: &mut repick,
            fall: &mut *fall,
            traced,
            noted: String::new(),
            held,
            refused: &mut *refused,
        };
        if let Some(transport) = frame_of(decks, block.transport) {
            Resolve {
                block: &mut *block,
                lists: &mut *lists,
                gather: Gather {
                    mover: Mover::default(),
                    transport,
                    world: &mut *world,
                },
                unit: &mut unit,
            }
            .catch_up(fire, last.saturating_sub(fire));
        }
        write_speed(block, &p.mv);
        if let Some(behind) = behind {
            *pending = behind;
        }
        // `0x6eb98f`-`0x6eb9a6`: a status taken at once that leaves the body still is decided
        // there, its verb run at once (`0x6ebf70`, `0x6eb020`).
        if block.flags & KEEPS_LISTED == 0 {
            *swim.owed = (swim.decide)(block).is_none();
        }
        // `0x6ed907`-`0x6ed922`: then a moving body is listed, and a still one leaves the list
        // (`0x6eaf50`); the statuses queued behind it came later.
        *swim.listed = block.flags & KEEPS_LISTED != 0
            || (*swim.listed && hover_keeps_listed(block, lists, None, world));
        if boards {
            *refused = Some((p.mv, false));
        } else {
            taken.push((p.mv, false));
        }
    }
    // The frame's walk moves and decides the bodies listed now (`0x6f147f`).
    let walked = *swim.listed;
    let mut unit = RelayUnit {
        pending: &mut *pending,
        taken: &mut taken,
        landed: &mut landed,
        repick: &mut repick,
        fall,
        traced,
        noted: String::new(),
        held,
        refused: &mut *refused,
    };
    match frame_of(decks, block.transport) {
        Some(transport) => {
            Resolve {
                block: &mut *block,
                lists: &mut *lists,
                gather: Gather {
                    mover: Mover::default(),
                    transport,
                    world: &mut *world,
                },
                unit: &mut unit,
            }
            .update(now, last);
        }
        None => {
            unit.run_commands(block, now);
        }
    }
    // `0x6ef860` → `0x6f0b78`: the update takes the body off once nothing keeps it listed.
    if walked
        && block.flags & KEEPS_LISTED == 0
        && pending.is_empty()
        && !hover_keeps_listed(block, lists, None, world)
    {
        *swim.listed = false;
    }
    // `0x6f0bba`: a body the walk moved is decided after its update, the verb queued (`0x6ee9f0`,
    // `0x6eeb20`) for the next update and listing the body till then; it is run here at once. A
    // still status's decision the world could not answer is made once it can, its verb at once;
    // so is a walked body's, which then stays owed after the body leaves the list.
    if walked || *swim.owed {
        match (swim.decide)(block) {
            Some(changed) => {
                *swim.owed = false;
                if changed {
                    // The queued verb's own move event (`0x6eff05`, `0x6efaaa` -> `0x73ed10`).
                    repick.event(true);
                    *swim.listed = walked || block.flags & KEEPS_LISTED != 0;
                }
            }
            None => *swim.owed = true,
        }
    }
    (taken, landed, repick)
}

/// What the swim decision on a relayed body reads and keeps: its movers-list state, the decision
/// its last still status owes, and the decision itself ([`decide_swim`]).
pub(in crate::net) struct RelaySwim<'a> {
    pub(in crate::net) listed: &'a mut bool,
    pub(in crate::net) owed: &'a mut bool,
    /// Whether the decision changed the block; `None` while the world cannot answer.
    pub(in crate::net) decide: &'a mut dyn FnMut(&mut MoveBlock) -> Option<bool>,
}

/// The swim decision (`0x730d10`) on another player's block, which the reference runs on every
/// unit's (`0x73ab20`): skipped by the second word's `0x4` and held by a flyer's swim
/// ([`super::spline::held_swim`]); else the start and stay lines on the depth over its feet
/// (`0x730d3d`-`0x730d63`) and its own height, with its `UNIT_FIELD_FLAGS`, and no swim at all
/// aboard a transport (`0x730d75`). The verdict moves the block ([`super::body::swim_verb`]); a
/// stop clears the granted swim too, one word in the reference. Whether it changed the block;
/// `None` until the unit's room, the ground there and its descriptors are known, as for a creature
/// ([`super::mark_swimming_creatures`]).
fn decide_swim(
    b: &mut MoveBlock,
    e: Entity,
    unit_flags: Option<u32>,
    point: &benilla_world::world_point::WorldPoint,
    facets: &benilla_world::terrain_stream::WorldFacets,
    modes: Option<&mut Mut<'_, super::UnitMoveModes>>,
    dry: &mut Vec<crate::player::DryDecision>,
) -> Option<bool> {
    if super::spline::held_swim(b.flags, b.flags2).is_some() {
        return Some(false);
    }
    let was = b.flags & mf::SWIMMING != 0;
    // The depth over the feet, `None` over no liquid, once the unit's room and the ground there
    // are known; `Err` until then.
    let depth = || {
        let at = [b.position.x, b.position.y, b.position.z];
        let claim = point.claim_at(benilla_world::world_point::Subject::Unit(e), at);
        if claim == benilla_world::liquid::LiquidClaim::Unknown
            || !facets.map().loaded_at(at[0], at[1])
        {
            return Err(());
        }
        Ok(point
            .liquid_at_claimed(claim, at)
            .map(|hit| hit.surface_z - at[2]))
    };
    // The dry branch's splash line (`0x730ded`), which runs whatever the start test said.
    let mut splash = |depth: Option<f32>, h: f32| {
        if !was {
            dry.push(crate::player::DryDecision {
                unit: crate::player::Decided::Unit(e),
                depth: depth.unwrap_or(0.0),
                h,
                create: false,
            });
        }
    };
    let swims = if b.transport != 0 {
        // A rider may not swim; its splash line runs once the world can answer it.
        if let Ok(depth) = depth() {
            splash(depth, b.collision_height);
        }
        false
    } else {
        let unit_flags = unit_flags?;
        let Ok(depth) = depth() else {
            return None;
        };
        splash(depth, b.collision_height);
        super::spline::block_swims(b, depth, b.collision_height, unit_flags)
    };
    if swims == was {
        return Some(false);
    }
    super::body::swim_verb(b, swims);
    if let Some(m) = modes.filter(|m| !swims && m.0.intersects(move_flags::SWIMMING)) {
        m.0.remove(move_flags::SWIMMING);
    }
    Some(true)
}

/// Moves every other player through the frame's update on real time, the clock the fire times
/// are on (`0x6f13e0`, which walks every mover the client does not drive), each by
/// [`move_body`]. A rider's moved deck-local pose goes to its tail, which `compose_riders` turns
/// into the world's.
#[allow(clippy::type_complexity)]
pub(in crate::net) fn move_remote_units(
    time: Res<Time<Real>>,
    mut commands: Commands,
    facets: benilla_world::terrain_stream::WorldFacets,
    // The liquid over a body and its room, for its swim decision.
    point: benilla_world::world_point::WorldPoint,
    mut landings: MessageWriter<crate::units::creature_anim::HardLanding>,
    // The runaway watch's last reported silent second per mover.
    mut warned: Local<bevy::platform::collections::HashMap<Entity, u32>>,
    // When each mover last wrote a `rem` line.
    mut sampled: Local<bevy::platform::collections::HashMap<Entity, f64>>,
    mut q: Query<
        (
            Entity,
            &mut Transform,
            &mut RemoteMotion,
            &mut RemoteBody,
            Option<&mut UnitSpeeds>,
            Option<&mut crate::units::creature_anim::BodyTwist>,
            Has<super::FacingStep>,
            Option<&mut crate::game_world::transport::TransportRider>,
            // Trace-only: joins a `rem` line to its `rly` lines.
            Option<&benilla_session::net::Guid>,
            // The body's box (`+0xcc`, `+0xc8`) and its descriptors' scale and hover height.
            Option<&crate::units::entities::CollisionHeight>,
            Option<&crate::units::entities::CollisionRadius>,
            Option<&benilla_session::net::ObjectStore>,
            &mut super::MoveEventCue,
            Option<Mut<'static, super::UnitMoveModes>>,
        ),
        (
            Without<Spline>,
            Without<ActiveMover>,
            Without<crate::game_world::transport::Transport>,
        ),
    >,
    transports: Query<
        (&benilla_session::net::Guid, &Transform),
        With<crate::game_world::transport::Transport>,
    >,
    index: Res<benilla_session::net::GuidIndex>,
    // The dry decisions, for the splash line (`sound::water`); absent where nothing splashes.
    mut dry: Option<ResMut<crate::player::DryDecisions>>,
) {
    use crate::units::creature_anim::{ease_strafe_yaw, strafe_body_offset, wrap_pi};
    let dt = time.delta_secs();
    let now_ms = time.elapsed_secs_f64() * 1000.0;
    let now = now_ms as u32;
    let applies = crate::player::unit_applies_on();
    // Each transport's frame this frame, as the transport lookup fills it (`0x74b4c0`).
    let decks: Vec<Deck> = transports.iter().map(|(g, t)| deck_frame(g.0, t)).collect();
    for (
        e,
        mut t,
        mut rm,
        mut body,
        mut speeds,
        twist,
        latched,
        mut rider,
        guid,
        height,
        radius,
        store,
        mut cue,
        mut modes,
    ) in &mut q
    {
        let riding = rider.is_some();
        if benilla_assets::trace::enabled() {
            let silent = now_ms - rm.last_apply_ms;
            let moving = rm.flags.intersects(move_flags::ANY_MOVE);
            if moving && rm.pending.is_empty() && silent > RUNAWAY_SILENCE_MS {
                let silent_s = (silent / 1000.0) as u32;
                if warned.insert(e, silent_s) != Some(silent_s) {
                    trace_runaway(e, &rm, now_ms, silent_s);
                }
            } else {
                warned.remove(&e);
            }
        }
        let rm = &mut *rm;
        let body = &mut *body;
        body.settle(riding, t.translation, yaw_of(t.rotation));
        if let Some(s) = &speeds {
            take_speeds(&mut body.block, &s.0);
        }
        {
            let b = &mut body.block;
            b.collision_height = height.copied().unwrap_or_default().0;
            b.collision_radius = radius.map_or(1.0 / 3.0, |r| r.0);
            // The step height is the box's scale, at least 1, as the player's.
            let scale = store.and_then(|s| s.0.object_scale_x()).unwrap_or(1.0);
            b.step_height = scale.max(1.0);
            // `UNIT_FIELD_HOVERHEIGHT` as is (`0x71ca3f`).
            b.hover_height = store.map_or(0.0, |s| s.0.unit_hover_height());
        }
        if body.wrote.is_some_and(|w| w != t.translation) && !riding && body.block.transport == 0 {
            body.relocate(t.translation);
        }
        let Some(last) = body.last_ms.replace(now) else {
            continue;
        };
        let prev = body.block.position;
        let prev_facing = body.block.facing;
        let held = |g| index.0.contains_key(&g);
        let mut boarding = Boarding {
            held: &held,
            refused: None,
        };
        let (taken, landed, mut repick) = {
            let RemoteBody {
                block,
                lists,
                listed,
                swim_owed,
                ..
            } = body;
            let unit_flags = store.map(|s| s.0.unit_flags());
            let mut dried = Vec::new();
            let mut decide = |b: &mut MoveBlock| {
                decide_swim(
                    b,
                    e,
                    unit_flags,
                    &point,
                    &facets,
                    modes.as_mut(),
                    &mut dried,
                )
            };
            let moved = move_body(
                block,
                lists,
                &mut rm.pending,
                &mut rm.fall,
                &mut RelaySwim {
                    listed,
                    owed: swim_owed,
                    decide: &mut decide,
                },
                last,
                now,
                &decks,
                &mut boarding,
                &mut facets.source(),
                applies.then(|| guid.map_or(0, |g| g.0)),
            );
            if let Some(dry) = dry.as_mut().filter(|_| !dried.is_empty()) {
                dry.0.append(&mut dried);
            }
            moved
        };
        if let Some(found) = repick.take() {
            cue.tell(found);
        }
        for (mv, _) in taken.iter().chain(&boarding.refused) {
            store_speed(&mut speeds, mv);
        }
        for (mv, ran) in &taken {
            apply_move(e, mv, rm, now_ms, &mut commands, rider.as_deref(), *ran);
        }
        if let Some((mv, ran)) = boarding.refused {
            let on = rider.as_deref().map(|r| r.transport_guid);
            verb_component(e, mv.verb, &mut commands);
            drop_transport(&mut commands, e, on, cues(&mv, ran));
            rm.last_apply_ms = now_ms;
        }
        if let Some(descent) = landed
            .map(|d| d as f32)
            .filter(|&d| d > crate::units::creature_anim::HARD_LANDING_DESCENT)
        {
            landings.write(crate::units::creature_anim::HardLanding {
                entity: e,
                descent,
                voiced: true,
            });
        }

        // The block into the animation's view; a rider's into its tail and, through its deck, the
        // world.
        let b = &body.block;
        rm.mirror(b, decks.iter().find(|d| d.0 == b.transport));
        if let Some(r) = rider.as_deref_mut() {
            ride_with(r, b);
        }
        // A mouse-turning mover sends no turn flag, only facings, so a standing, grounded mover's
        // turn latches the shuffle (the display-facing latch, `+0xa38` `0x800`/`0x1000`).
        let grounded_still = !rm.flags.intersects(
            move_flags::ANY_MOVE
                | move_flags::LEFT
                | move_flags::RIGHT
                | move_flags::FALLING
                | move_flags::SWIMMING,
        );
        let step = if grounded_still {
            wrap_pi(b.facing - prev_facing)
        } else {
            0.0
        };
        if step.abs() > super::facing::TURN_LATCH_BAND {
            commands.entity(e).insert(super::FacingStep(step));
        } else if latched {
            commands.entity(e).remove::<super::FacingStep>();
        }
        if benilla_assets::trace::enabled()
            && sampled
                .get(&e)
                .is_none_or(|t| now_ms - t >= REMOTE_TRACE_MS)
        {
            sampled.insert(e, now_ms);
            trace_remote(
                e,
                guid.map_or(0, |g| g.0),
                rm,
                b.position.z - prev.z,
                now_ms,
            );
        }
        if riding {
            continue;
        }
        // Write only on change, so an idle crowd does not trip every `Changed<Transform>` gate.
        let translation = wow_to_bevy(rm.wow_pos);
        if t.translation != translation {
            t.translation = translation;
        }
        body.wrote = Some(translation);
        let afloat = rm
            .flags
            .intersects(move_flags::SWIMMING | move_flags::FLYING);
        // The strafe body pose, as our own avatar's; swimming or flying snaps the display facing to
        // the aim (`[unit+0xa94]` takes `[unit+0xaa0]`, `0x73dea5`).
        let offset = if afloat {
            0.0
        } else {
            strafe_body_offset(rm.flags)
        };
        let orientation = rm.orientation;
        let yaw = if offset != 0.0 {
            ease_strafe_yaw(yaw_of(t.rotation), orientation, offset, dt)
        } else {
            orientation
        };
        // The swim body pitch from the pitch, as for our own avatar.
        let rotation = crate::units::creature_anim::swim_body_rotation(yaw, rm.flags, rm.pitch);
        if t.rotation != rotation {
            t.rotation = rotation;
        }
        if let Some(mut twist) = twist {
            let gap = wrap_pi(orientation - yaw);
            if twist.yaw_gap != gap {
                twist.yaw_gap = gap;
            }
        }
    }
}

/// A jump packet's ballistic seed: the vertical speed now (+Z up) and the frozen horizontal. The
/// wire `zspeed` is down-positive, so the speed is `-zspeed - g * t`. `feather` picks 7.0 over
/// 60.148 (on the mover's `FALLING_SLOW`).
pub(crate) fn jump_seed(jump: Option<JumpInfo>, fall_time: u32, feather: bool) -> (f32, [f32; 2]) {
    let terminal = if feather {
        crate::player::FEATHER_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    };
    match jump {
        Some(j) => {
            let t = fall_time as f32 / 1000.0;
            let vertical = (-j.zspeed - GRAVITY * t).max(-terminal);
            (
                vertical,
                [j.cos_angle * j.xy_speed, j.sin_angle * j.xy_speed],
            )
        }
        None => (0.0, [0.0, 0.0]),
    }
}

/// One packet's step of the landing predictor: `(fall_start_z, descent)`, the descent
/// `takeoff - landing` only on the `FALLING` to grounded edge with a known takeoff.
pub(in crate::net) fn fall_arc_step(
    was_falling: bool,
    now_falling: bool,
    fall_start_z: Option<f32>,
    packet_z: f32,
) -> (Option<f32>, Option<f32>) {
    match (was_falling, now_falling) {
        (false, true) => (Some(packet_z), None), // takeoff
        (true, true) => (fall_start_z, None),    // still airborne
        (true, false) => (None, fall_start_z.map(|start| start - packet_z)), // landing edge
        (false, false) => (None, None),          // grounded
    }
}

/// A watched unit's body on a floor at height zero as far as `edge` along x, and another 30 yd
/// under it everywhere, moved as a frame of [`move_remote_units`] moves it.
#[cfg(test)]
pub(crate) struct WatchedBody {
    pub(crate) block: MoveBlock,
    lists: FacetLists,
    listed: bool,
    edge: f32,
}

#[cfg(test)]
impl WatchedBody {
    pub(crate) fn standing(edge: f32) -> Self {
        Self {
            block: MoveBlock {
                run_speed: 7.0,
                walk_speed: 2.5,
                run_back_speed: 4.5,
                collision_radius: 0.3,
                collision_height: 2.0,
                step_height: 1.0,
                ..MoveBlock::default()
            },
            lists: FacetLists::default(),
            listed: true,
            edge,
        }
    }

    /// Queues `mv` to run at `fire` ms, taken as it arrives when that is past.
    pub(crate) fn queue(rm: &mut RemoteMotion, fire: u32, mv: RelayMove) {
        rm.pending.push_back(PendingMove {
            fire_ms: f64::from(fire),
            mv,
            armed: false,
        });
    }

    /// The update from `last` to `now` ms, into `rm`; what it tells the unit's animation.
    pub(crate) fn update(
        &mut self,
        rm: &mut RemoteMotion,
        last: u32,
        now: u32,
    ) -> Option<super::MoveEventCue> {
        use benilla_movement::math::{Bounds, Facet, Plane};
        let edge = self.edge;
        let mut world =
            move |_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, ids: &mut Vec<u64>| {
                for (z, to) in [(0.0, edge), (-30.0, 1000.0)] {
                    let at = |x, y| MVec3::new(x, y, z);
                    for v in [
                        [at(-1000.0, -1000.0), at(to, -1000.0), at(to, 1000.0)],
                        [at(-1000.0, -1000.0), at(to, 1000.0), at(-1000.0, 1000.0)],
                    ] {
                        f.push(Facet {
                            plane: Plane::new(MVec3::new(0.0, 0.0, 1.0), -z),
                            v,
                        });
                        ids.push(ids.len() as u64 + 1);
                    }
                }
                true
            };
        let (_, _, mut repick) = move_body(
            &mut self.block,
            &mut self.lists,
            &mut rm.pending,
            &mut rm.fall,
            &mut RelaySwim {
                listed: &mut self.listed,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            last,
            now,
            &[],
            &mut Boarding {
                held: &|_| true,
                refused: None,
            },
            &mut world,
            None,
        );
        rm.mirror(&self.block, None);
        repick.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_movement::math::{Bounds, Facet, Plane};

    /// A floor at height zero under everything.
    fn floor(_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>) -> bool {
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
    }

    fn mv(flags: MoveFlags, x: f32, verb: RelayVerb) -> RelayMove {
        RelayMove {
            wire_ms: 0,
            position: [x, 0.0, 0.0],
            orientation: 0.0,
            flags,
            pitch: 0.0,
            fall_time: 0,
            jump: None,
            transport: None,
            verb,
            speed: None,
            flags2: 0,
            spline_elevation: 0.0,
        }
    }

    #[test]
    fn a_relayed_status_keeps_its_second_word_and_spline_elevation() {
        let mut m = mv(MoveFlags::default(), 1.0, RelayVerb::default());
        m.flags2 = 0x20;
        m.spline_elevation = 2.5;
        let s = status_of(&m, 10);
        assert_eq!((s.flags2, s.climb_start_z), (0x20, 2.5));
    }

    fn queued(fire_ms: f64, mv: RelayMove) -> PendingMove {
        PendingMove {
            fire_ms,
            mv,
            armed: false,
        }
    }

    fn runner_block() -> MoveBlock {
        MoveBlock {
            run_speed: 7.0,
            walk_speed: 2.5,
            run_back_speed: 4.5,
            collision_radius: 0.3,
            collision_height: 2.0,
            step_height: 1.0,
            turn_rate: std::f32::consts::PI,
            ..MoveBlock::default()
        }
    }

    fn frame(
        b: &mut MoveBlock,
        q: &mut VecDeque<PendingMove>,
        last: u32,
        now: u32,
    ) -> (Vec<Taken>, Option<f64>, Repicks) {
        let mut lists = FacetLists::default();
        move_body(
            b,
            &mut lists,
            q,
            &mut None,
            &mut RelaySwim {
                listed: &mut true,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            last,
            now,
            &[],
            &mut Boarding {
                held: &|_| true,
                refused: None,
            },
            &mut floor,
            None,
        )
    }

    /// A queued status with no FALLING lands a falling unit though its transport then refuses it
    /// (`0x6efa59`), and writes no place.
    #[test]
    fn a_refused_status_still_lands_a_falling_unit() {
        let mut b = runner_block();
        (b.position.z, b.fall_start_z) = (50.0, 50.0);
        b.flags |= mf::FALLING;
        let mut m = mv(MoveFlags::empty(), 9.0, RelayVerb::Status);
        m.transport = Some(benilla_protocol::TransportPose {
            guid: 9,
            pos: benilla_protocol::wire::Vector3d {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            orientation: 0.0,
            seat: 0,
            time: Default::default(),
        });
        let mut q = VecDeque::from([queued(1100.0, m)]);
        let mut boarding = Boarding {
            held: &|_| false,
            refused: None,
        };
        move_body(
            &mut b,
            &mut FacetLists::default(),
            &mut q,
            &mut None,
            &mut RelaySwim {
                listed: &mut true,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            1099,
            1100,
            &[],
            &mut boarding,
            &mut floor,
            None,
        );
        assert!(boarding.refused.is_some());
        assert_eq!((b.flags & mf::FALLING, b.transport), (0, 0));
        assert_eq!(b.position.x, 0.0);
    }

    /// A move due at receipt re-picks whatever its opcode (`0x741096`, `0x7409e8`), but a refused
    /// jump (`0x6f0dfc`).
    #[test]
    fn a_due_relay_re_picks_whatever_its_verb() {
        for verb in every_verb() {
            let mut b = runner_block();
            let mut q = VecDeque::from([queued(1000.0, mv(MoveFlags::empty(), 0.0, verb))]);
            assert!(frame(&mut b, &mut q, 1000, 1100).2.due(), "{verb:?}");
        }
        let mut b = runner_block();
        b.flags |= mf::ROOT;
        let mut q = VecDeque::from([queued(1000.0, mv(move_flags::ROOT, 0.0, RelayVerb::Jump))]);
        assert!(!frame(&mut b, &mut q, 1000, 1100).2.due(), "a refused jump");
    }

    /// The walk's swim verdict is a queued event, its start 0xca (`0x6efef9`) and its stop 0xcb
    /// (`0x6eff2e`), which re-picks with no packet (`0x73ed10`); an unchanged swim sends none.
    #[test]
    fn a_walked_swim_verdict_re_picks_without_a_packet() {
        for (changes, was) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut b = runner_block();
            b.start_move(true, false);
            if was {
                b.start_swim();
            }
            let (_, _, repick) = move_body(
                &mut b,
                &mut FacetLists::default(),
                &mut VecDeque::new(),
                &mut None,
                &mut RelaySwim {
                    listed: &mut true,
                    owed: &mut false,
                    decide: &mut |b: &mut MoveBlock| {
                        if changes {
                            super::super::body::swim_verb(b, !was);
                        }
                        Some(changes)
                    },
                },
                1000,
                1100,
                &[],
                &mut Boarding {
                    held: &|_| true,
                    refused: None,
                },
                &mut floor,
                None,
            );
            assert_eq!(repick.due(), changes, "swam {was}");
        }
    }

    /// A queued relay re-picks at its fire time and only if its event does (`0x6ef860` ->
    /// `0x7413f0` -> `0x73ed10`), a speed's or the run mode's under `0xc0100f` alone.
    #[test]
    fn a_queued_relay_re_picks_at_its_fire_for_an_event_that_does() {
        use benilla_protocol::SpeedKind as K;
        for verb in every_verb() {
            for moving in [false, true] {
                let mut b = runner_block();
                let flags = if moving {
                    b.start_move(true, false);
                    move_flags::FORWARD
                } else {
                    MoveFlags::empty()
                };
                let want = match verb {
                    RelayVerb::Pose
                    | RelayVerb::Teleport
                    | RelayVerb::Root(true)
                    | RelayVerb::Gravity => true,
                    RelayVerb::RunMode => moving,
                    RelayVerb::Value(Some(K::TurnRate | K::PitchRate)) => false,
                    RelayVerb::Value(Some(_)) => moving,
                    _ => false,
                };
                let mut q = VecDeque::from([queued(1150.0, mv(flags, 0.0, verb))]);
                assert!(
                    !frame(&mut b, &mut q, 1000, 1100).2.due(),
                    "{verb:?} still waits"
                );
                let (taken, _, repick) = frame(&mut b, &mut q, 1100, 1200);
                assert_eq!(taken.len(), 1);
                assert_eq!(repick.due(), want, "{verb:?} moving {moving}");
            }
        }
    }

    /// A queued status that ends a quiet fall re-picks only if the moves changed over it
    /// (`0x73d33f`-`0x73d34d`).
    #[test]
    fn a_queued_landing_re_picks_only_with_its_moves_changed() {
        for (flags, want) in [(MoveFlags::empty(), false), (move_flags::FORWARD, true)] {
            let mut b = runner_block();
            (b.position.z, b.fall_start_z) = (50.0, 50.0);
            b.flags |= mf::FALLING;
            let mut q = VecDeque::from([queued(1100.0, mv(flags, 0.0, RelayVerb::Status))]);
            assert_eq!(frame(&mut b, &mut q, 1099, 1100).2.due(), want, "{flags:?}");
        }
    }

    /// A status that ends a jump: taken at once it lands the unit and then re-picks
    /// (`0x6eb96a`, `0x741096`); queued, its event runs first (`0x6f078c`) and the landing after
    /// (`0x6f07f6`).
    #[test]
    fn a_landing_packet_re_picks_after_it_lands_at_once_and_before_from_the_queue() {
        for (fire, last, now, past) in [(1000.0, 1000, 1001, true), (1100.0, 1099, 1100, false)] {
            let mut b = runner_block();
            (b.position.z, b.fall_start_z) = (50.0, 50.0);
            (b.flags, b.fall_velocity) = (mf::FALLING, -7.9);
            let land = mv(move_flags::FORWARD, 0.0, RelayVerb::Pose);
            let mut q = VecDeque::from([queued(fire, land)]);
            let cue = frame(&mut b, &mut q, last, now).2.take();
            assert_eq!(b.flags & mf::FALLING, 0, "landed");
            assert_eq!(cue.map(|c| c.1.past_landing), Some(past), "fire {fire}");
        }
    }

    /// A landing and the stop behind it in one update: the landing keeps the word and base speed it
    /// found (`0x73d358`-`0x73d39f`), the stop's event following it.
    #[test]
    fn a_landing_packet_keeps_its_word_over_the_stop_behind_it() {
        let mut b = runner_block();
        (b.position.z, b.fall_start_z) = (50.0, 50.0);
        (b.flags, b.fall_velocity) = (mf::FALLING, -7.9);
        let speed = b.run_speed;
        let land = mv(move_flags::FORWARD, 0.0, RelayVerb::Pose);
        let stop = mv(MoveFlags::empty(), 0.0, RelayVerb::Pose);
        let mut q = VecDeque::from([queued(1000.0, land), queued(1001.0, stop)]);
        let cue = frame(&mut b, &mut q, 1002, 1003).2.take().expect("told");
        assert_eq!(
            b.flags & (mf::FALLING | mf::FORWARD),
            0,
            "landed and stopped"
        );
        assert_ne!(cue.0, 0, "the stop's event");
        assert!(cue.1.past_landing);
        let landed = cue.1.landed.expect("a landing");
        assert_eq!((landed.flags, landed.speed), (move_flags::FORWARD, speed));
        assert!(landed.loud, "a jump's (`0x73d324`)");
    }

    /// A jump and its landing taken in one update land loud (`0x73d324`), a fall from rest quiet;
    /// so does a step's landing by the fall it began with (`0x5fede0` at `0x762f91`).
    #[test]
    fn a_fall_that_ends_in_its_own_update_says_how_it_lands() {
        for (vz, loud) in [(-7.9, true), (0.0, false)] {
            let mut b = runner_block();
            (b.position.z, b.fall_start_z) = (50.0, 50.0);
            let mut jump = mv(move_flags::FALLING, 0.0, RelayVerb::Pose);
            jump.jump = Some(benilla_protocol::JumpInfo {
                zspeed: vz,
                ..Default::default()
            });
            let land = mv(MoveFlags::empty(), 0.0, RelayVerb::Pose);
            let mut q = VecDeque::from([queued(1000.0, jump), queued(1000.0, land)]);
            let cue = frame(&mut b, &mut q, 1002, 1003).2.take().expect("told");
            assert_eq!(cue.1.landed.map(|l| l.loud), Some(loud), "{vz}");
            let (mut taken, mut landed) = (Vec::new(), None);
            let mut repick = Repicks::default();
            let mut unit = RelayUnit {
                pending: &mut VecDeque::new(),
                taken: &mut taken,
                landed: &mut landed,
                repick: &mut repick,
                fall: &mut None,
                traced: None,
                noted: String::new(),
                held: &|_| true,
                refused: &mut None,
            };
            let e = StepEvents {
                flags: mf::FALLING,
                fell_with_speed: loud,
                ..Default::default()
            };
            unit.step_events(&mut runner_block(), &e);
            let cue = repick.take().expect("told");
            assert_eq!(cue.1.landed.map(|l| l.loud), Some(loud), "{vz} stepped");
        }
    }

    /// Every relay verb.
    fn every_verb() -> Vec<RelayVerb> {
        use benilla_protocol::SpeedKind as K;
        let mut all = vec![
            RelayVerb::Pose,
            RelayVerb::RunMode,
            RelayVerb::Status,
            RelayVerb::Jump,
            RelayVerb::Heartbeat,
            RelayVerb::Teleport,
            RelayVerb::Root(true),
            RelayVerb::Root(false),
            RelayVerb::SwimFlyTransition(true),
            RelayVerb::Hover,
            RelayVerb::WaterWalk,
            RelayVerb::Gravity,
            RelayVerb::CanFly,
            RelayVerb::Value(None),
        ];
        all.extend(
            [
                K::Walk,
                K::Run,
                K::RunBack,
                K::Swim,
                K::SwimBack,
                K::Flight,
                K::FlightBack,
                K::TurnRate,
                K::PitchRate,
            ]
            .map(|k| RelayVerb::Value(Some(k))),
        );
        all
    }

    /// A move due by the last update is taken at arrival (`0x6eb8ef`) and the update runs the
    /// body on from there; nothing moves it while no status says to.
    #[test]
    fn a_due_move_is_taken_at_once_and_runs_on() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(
            1000.0,
            mv(move_flags::FORWARD, 5.0, RelayVerb::Pose),
        )]);
        let (taken, ..) = frame(&mut b, &mut q, 1000, 1100);
        assert_eq!(taken.len(), 1);
        assert!(!cues(&taken[0].0, taken[0].1), "(`0x6eb939`)");
        assert!(q.is_empty());
        assert!((b.position.x - 5.7).abs() < 1e-3, "{:?}", b.position);
        let mut still = runner_block();
        let mut q = VecDeque::from([queued(1000.0, mv(MoveFlags::empty(), 5.0, RelayVerb::Pose))]);
        frame(&mut still, &mut q, 1000, 1100);
        assert_eq!(still.position.x, 5.0);
    }

    /// A move due after the last update waits, the head the blend turns toward (`0x6ec9f2`), and
    /// the update cuts its frame at the fire time and writes the status there (`0x6ea9b0`).
    #[test]
    fn a_later_move_waits_and_is_taken_at_its_fire_time() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(
            1000.0,
            mv(move_flags::FORWARD, 0.0, RelayVerb::Pose),
        )]);
        frame(&mut b, &mut q, 1000, 1000);
        q.push_back(queued(1050.0, mv(MoveFlags::empty(), 0.5, RelayVerb::Pose)));
        let (taken, ..) = frame(&mut b, &mut q, 1000, 1100);
        assert_eq!(taken.len(), 1, "taken inside the update");
        assert!(cues(&taken[0].0, taken[0].1), "(`0x6f07c1`)");
        assert!(q.is_empty());
        assert_eq!(b.flags & mf::MOVING, 0, "the stop's word");
        assert_eq!(b.position.x, 0.5, "stopped where the status put it");
    }

    /// A run speed relay at `x` on the run.
    fn run_speed(x: f32, speed: f32) -> RelayMove {
        let kind = benilla_protocol::SpeedKind::Run;
        let mut m = mv(move_flags::FORWARD, x, RelayVerb::Value(Some(kind)));
        m.speed = Some(speed);
        m
    }

    /// A speed due at receipt is written after its status and catch-up (`0x6edc10`), so the
    /// body stands where the old speed took it; one received behind it likewise.
    #[test]
    fn a_due_speed_is_written_after_its_catch_up() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(1000.0, run_speed(0.0, 14.0))]);
        frame(&mut b, &mut q, 1100, 1200);
        assert_eq!(b.run_speed, 14.0);
        assert!((b.position.x - 2.1).abs() < 1e-3, "{:?}", b.position);
        let mut b = runner_block();
        let mut q = VecDeque::from([
            queued(1000.0, run_speed(0.0, 14.0)),
            queued(1050.0, run_speed(0.35, 3.5)),
        ]);
        frame(&mut b, &mut q, 1100, 1200);
        assert_eq!(b.run_speed, 3.5);
        assert!((b.position.x - 1.4).abs() < 1e-3, "{:?}", b.position);
    }

    /// Queued speeds apply in order at their fire times, the move between them at the first.
    #[test]
    fn queued_speeds_step_the_moves_between_them() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(
            1000.0,
            mv(move_flags::FORWARD, 0.0, RelayVerb::Pose),
        )]);
        frame(&mut b, &mut q, 1000, 1000);
        q.push_back(queued(1050.0, run_speed(0.35, 14.0)));
        q.push_back(queued(1100.0, run_speed(1.05, 3.5)));
        frame(&mut b, &mut q, 1000, 1099);
        assert_eq!(b.run_speed, 14.0);
        assert!((b.position.x - 1.036).abs() < 1e-3, "{:?}", b.position);
        frame(&mut b, &mut q, 1099, 1200);
        assert_eq!(b.run_speed, 3.5);
        assert!((b.position.x - 1.4).abs() < 1e-3, "{:?}", b.position);
    }

    /// The fall's start after a frame of `q`'s moves over the floor.
    fn fall_after(
        b: &mut MoveBlock,
        q: &mut VecDeque<PendingMove>,
        held: Option<FallStart>,
        last: u32,
        now: u32,
    ) -> Option<FallStart> {
        let mut fall = held;
        let mut lists = FacetLists::default();
        move_body(
            b,
            &mut lists,
            q,
            &mut fall,
            &mut RelaySwim {
                listed: &mut true,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            last,
            now,
            &[],
            &mut Boarding {
                held: &|_| true,
                refused: None,
            },
            &mut floor,
            None,
        );
        FallStart::of(fall, b)
    }

    fn airborne(verb: RelayVerb, z: f32, up: f32) -> RelayMove {
        let mut m = mv(move_flags::FALLING, 0.0, verb);
        m.position[2] = z;
        m.jump = Some(benilla_protocol::JumpInfo {
            zspeed: -up,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 0.0,
        });
        m
    }

    /// A relayed jump's event comes when the queue runs it, not when it arrives (`0x6efcd6`,
    /// `0x6efd01`); a landing and a second jump inside one frame leave the second.
    #[test]
    fn a_relayed_jump_starts_when_its_move_is_run() {
        let jump = || airborne(RelayVerb::Jump, 0.0, 7.955547);
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(1150.0, jump())]);
        let fall = fall_after(&mut b, &mut q, None, 1000, 1100);
        assert_eq!(fall, None, "queued, not due");
        let fall = fall_after(&mut b, &mut q, fall, 1100, 1200);
        assert_eq!(fall, Some(FallStart::Jump(1150)));
        q.extend([
            queued(1210.0, mv(MoveFlags::empty(), 0.0, RelayVerb::Pose)),
            queued(1220.0, jump()),
        ]);
        let fall = fall_after(&mut b, &mut q, fall, 1200, 1300);
        assert_eq!(fall, Some(FallStart::Jump(1220)));
        q.push_back(queued(1310.0, mv(MoveFlags::empty(), 0.0, RelayVerb::Pose)));
        let fall = fall_after(&mut b, &mut q, fall, 1300, 1400);
        assert_eq!(fall, None, "the status lands it");
    }

    /// A body's own step onto the ground ends its jump with no message (`0x6eb0b0`).
    #[test]
    fn a_relayed_jump_ends_where_the_body_lands() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(1010.0, airborne(RelayVerb::Jump, 0.0, 7.955547))]);
        let mut fall = fall_after(&mut b, &mut q, None, 1000, 1100);
        assert_eq!(fall, Some(FallStart::Jump(1010)));
        for last in (1100..2500).step_by(50) {
            fall = fall_after(&mut b, &mut q, fall, last, last + 50);
        }
        assert_eq!(fall, None);
        assert_eq!(b.flags & mf::FALLING, 0);
    }

    /// Each landing of a relayed jump is told loud (`0x73d324`), once and as the fall it ends goes:
    /// by a status (`0x6f07f6`), by the body's own step (`0x73d4a0`), ahead of a second jump in the
    /// same frame, and by gravity's loss (`0x6ebafc`).
    #[test]
    fn a_relayed_jumps_landing_is_told_loud_in_its_frame() {
        let jump = |at| queued(at, airborne(RelayVerb::Jump, 0.0, 7.955547));
        let ground = |at| queued(at, mv(MoveFlags::empty(), 0.0, RelayVerb::Pose));
        let floats = move_flags::FALLING | move_flags::DISABLE_GRAVITY;
        let mut off = airborne(RelayVerb::Gravity, 1.0, 5.0);
        off.flags = floats;
        for (moves, want) in [
            (vec![ground(1210.0)], None),
            (vec![], None),
            (
                vec![ground(1210.0), jump(1220.0)],
                Some(FallStart::Jump(1220)),
            ),
            (vec![queued(1210.0, off)], None),
        ] {
            let what = format!("{} moves, then {want:?}", moves.len());
            let mut b = runner_block();
            let mut fall = None;
            let mut lists = FacetLists::default();
            let mut q = VecDeque::from([jump(1010.0)]);
            let mut told = Vec::new();
            for last in (1000..2500).step_by(100) {
                if last == 1200 {
                    q.extend(moves.iter().cloned());
                }
                let before = fall;
                let (_, _, mut repick) = move_body(
                    &mut b,
                    &mut lists,
                    &mut q,
                    &mut fall,
                    &mut RelaySwim {
                        listed: &mut true,
                        owed: &mut false,
                        decide: &mut |_: &mut MoveBlock| Some(false),
                    },
                    last,
                    last + 100,
                    &[],
                    &mut Boarding {
                        held: &|_| true,
                        refused: None,
                    },
                    &mut floor,
                    None,
                );
                fall = FallStart::of(fall, &b);
                if let Some(l) = repick.take().and_then(|c| c.1.landed) {
                    assert!(l.loud, "{what}");
                    assert!(before.is_some() && fall != before, "{what}");
                    told.push(fall);
                }
            }
            assert_eq!(told.first(), Some(&want), "{what}");
            // The second jump lands too.
            assert_eq!(told.len(), 1 + usize::from(want.is_some()), "{what}");
        }
    }

    /// What starts a unit up again behind its landing in one update is no jump event and leaves none of
    /// the last one: a hover's own start (`0x6eefa0`), and a falling status behind gravity's loss
    /// (`0x6ebad7`).
    #[test]
    fn a_fall_begun_behind_a_landing_is_not_the_last_jump() {
        let mut hover = mv(move_flags::HOVER, 0.0, RelayVerb::Hover);
        hover.jump = None;
        let mut off = airborne(RelayVerb::Gravity, 1.0, 5.0);
        off.flags = move_flags::FALLING | move_flags::DISABLE_GRAVITY;
        let on = airborne(RelayVerb::Pose, 1.0, 5.0);
        for (what, moves) in [("a hover", vec![hover]), ("gravity", vec![off, on])] {
            // Taken in the update, and at once behind the clock (`0x6eb8ef`).
            for at in [1210.0, 1200.0] {
                let mut b = runner_block();
                let mut q =
                    VecDeque::from([queued(1010.0, airborne(RelayVerb::Jump, 0.0, 7.955547))]);
                let fall = fall_after(&mut b, &mut q, None, 1000, 1200);
                assert_eq!(fall, Some(FallStart::Jump(1010)));
                q.extend(moves.iter().map(|m| queued(at, m.clone())));
                let fall = fall_after(&mut b, &mut q, fall, 1200, 1250);
                assert_eq!(fall, Some(FallStart::Speed), "{what} at {at}");
                assert!(q.is_empty());
            }
        }
    }

    /// A rise taken from a status raises no jump event: one with no jump message, and a jump's own
    /// taken at once, whose status falls before its start is tried (`0x6eb8ef`, `0x6f0dd0`).
    #[test]
    fn a_relayed_rise_with_no_jump_event_is_no_jump() {
        for verb in [RelayVerb::Pose, RelayVerb::Jump] {
            let mut b = runner_block();
            let mut q = VecDeque::from([queued(1000.0, airborne(verb, 5.0, 7.955547))]);
            assert_eq!(
                fall_after(&mut b, &mut q, None, 1000, 1100),
                Some(FallStart::Speed)
            );
        }
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(1010.0, airborne(RelayVerb::Pose, 5.0, 0.0))]);
        assert_eq!(fall_after(&mut b, &mut q, None, 1000, 1100), None);
    }

    /// A unit whose first message is its jump plays it (`0x6efd01`).
    #[test]
    fn a_first_message_that_is_a_jump_starts_it() {
        let seeded = |verb| RemoteMotion::seeded(&airborne(verb, 0.0, 7.955547), 1000.0).fall;
        assert_eq!(seeded(RelayVerb::Jump), Some(FallStart::Jump(1000)));
        assert_eq!(seeded(RelayVerb::Pose), None);
    }

    /// A queued status clears the wait since the last one (`0x6ef92d`), so a runner fed on
    /// queued heartbeats runs at full speed and never glides to rest.
    #[test]
    fn a_queued_status_clears_the_wait_and_the_runner_runs_on() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(
            1000.0,
            mv(move_flags::FORWARD, 0.0, RelayVerb::Pose),
        )]);
        frame(&mut b, &mut q, 1000, 1000);
        q.push_back(queued(
            1600.0,
            mv(move_flags::FORWARD, 4.2, RelayVerb::Heartbeat),
        ));
        for t in (1000..2000).step_by(200) {
            frame(&mut b, &mut q, t, t + 200);
        }
        assert!(q.is_empty());
        assert_eq!(b.start_delay_ms, 400);
        assert!((b.position.x - 7.0).abs() < 1e-3, "{:?}", b.position);
    }

    /// A queued `MSG_MOVE_JUMP` starts the jump before its status is written (`0x6efccf`), so
    /// the unit leaves the ground at the jump's speed and is still in the air 100 ms on.
    #[test]
    fn a_queued_jump_leaves_the_ground_at_the_jumps_speed() {
        let mut b = runner_block();
        let mut q = VecDeque::from([queued(1000.0, mv(MoveFlags::empty(), 0.0, RelayVerb::Pose))]);
        frame(&mut b, &mut q, 1000, 1000);
        q.push_back(queued(
            1050.0,
            mv(move_flags::FALLING, 0.0, RelayVerb::Jump),
        ));
        frame(&mut b, &mut q, 1000, 1100);
        assert!(q.is_empty());
        assert_ne!(b.flags & mf::FALLING, 0, "still in the air");
        assert_eq!(b.fall_velocity, benilla_movement::block::JUMP_VELOCITY);
        assert!(b.position.z > 0.1, "{:?}", b.position);
    }

    /// A unit seen first mid-fall starts its fall from its fall time (`0x988990`): the start
    /// height lies above it.
    #[test]
    fn a_unit_first_seen_mid_fall_rebuilds_its_fall_start() {
        let mut m = mv(move_flags::FALLING, 0.0, RelayVerb::Pose);
        m.position[2] = 50.0;
        m.fall_time = 1000;
        let body = RemoteBody::seeded(&m, 0);
        assert!(
            body.block.fall_start_z > 50.0,
            "{}",
            body.block.fall_start_z
        );
        assert_eq!(body.block.fall_time_ms, 1000);
    }

    /// `MSG_MOVE_ROOT` tries the root (`0x98c4f0`): a unit falling with no spline only gets the
    /// pending root; a standing one is rooted and its moves wiped.
    #[test]
    fn a_relayed_root_takes_the_try_root_path() {
        let mut b = runner_block();
        b.flags = mf::FALLING;
        relayed_verb(&mut b, RelayVerb::Root(true), &mut Repicks::default());
        assert_eq!(b.flags & (mf::ROOT | mf::PENDING_ROOT), mf::PENDING_ROOT);
        let mut b = runner_block();
        b.flags = mf::FORWARD;
        relayed_verb(&mut b, RelayVerb::Root(true), &mut Repicks::default());
        assert_eq!(b.flags & (mf::ROOT | mf::FORWARD), mf::ROOT);
        relayed_verb(&mut b, RelayVerb::Root(false), &mut Repicks::default());
        assert_eq!(b.flags & mf::ROOT, 0);
    }

    /// `MSG_MOVE_HOVER` jumps a hover on (`0x6eefa0`) and tries a fall off (`0x6eefa7`).
    #[test]
    fn a_relayed_hover_jumps_on_and_falls_off() {
        let mut b = runner_block();
        b.flags = mf::HOVER;
        relayed_verb(&mut b, RelayVerb::Hover, &mut Repicks::default());
        assert_ne!(b.flags & mf::FALLING, 0, "on: the jump");
        assert_ne!(b.fall_velocity, 0.0, "a jump's speed");
        let mut b = runner_block();
        relayed_verb(&mut b, RelayVerb::Hover, &mut Repicks::default());
        assert_ne!(b.flags & mf::FALLING, 0, "off: the fall");
        assert_eq!(b.fall_velocity, 0.0, "from rest");
    }

    /// `MSG_MOVE_WATER_WALK` off tries a fall; on does nothing more (`0x6eee10`).
    #[test]
    fn a_relayed_water_walk_off_falls() {
        let mut b = runner_block();
        b.flags = mf::WATER_WALKING;
        relayed_verb(&mut b, RelayVerb::WaterWalk, &mut Repicks::default());
        assert_eq!(b.flags & mf::FALLING, 0);
        b.flags = 0;
        relayed_verb(&mut b, RelayVerb::WaterWalk, &mut Repicks::default());
        assert_ne!(b.flags & mf::FALLING, 0);
    }

    /// `MSG_MOVE_GRAVITY_CHNG` stops a fall when gravity went off and starts one when it came on
    /// (`0x6ee700` → `0x6eba60`).
    #[test]
    fn a_relayed_gravity_change_stops_or_starts_the_fall() {
        let mut b = runner_block();
        b.flags = mf::DISABLE_GRAVITY | mf::FALLING;
        relayed_verb(&mut b, RelayVerb::Gravity, &mut Repicks::default());
        assert_eq!(b.flags & mf::FALLING, 0, "off: the fall stops");
        b.flags = 0;
        relayed_verb(&mut b, RelayVerb::Gravity, &mut Repicks::default());
        assert_ne!(b.flags & mf::FALLING, 0, "on: a fall starts");
    }

    /// `MSG_MOVE_UPDATE_CAN_FLY` without can-fly ends a flight (`0x6ef124`); with it, the flight
    /// holds.
    #[test]
    fn a_relayed_can_fly_off_ends_the_flight() {
        let mut b = runner_block();
        b.flags = mf::CAN_FLY | mf::FLYING;
        relayed_verb(&mut b, RelayVerb::CanFly, &mut Repicks::default());
        assert_eq!(b.flags & mf::FLYING, mf::FLYING);
        b.flags = mf::FLYING;
        relayed_verb(&mut b, RelayVerb::CanFly, &mut Repicks::default());
        assert_eq!(b.flags & (mf::FLYING | mf::CAN_FLY), 0);
    }

    /// A standing hoverer's frame ends.
    #[test]
    fn a_standing_hoverer_ends_its_frame() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (flags, z) in [(mf::HOVER, 0.0), (mf::HOVER, 5.0), (mf::HOVER, 1.0)] {
                let mut b = runner_block();
                b.hover_height = 1.0;
                b.flags = flags;
                b.position.z = z;
                b.update_anchors(false);
                let mut q = VecDeque::new();
                frame(&mut b, &mut q, 1000, 1100);
                let mut lists = FacetLists::default();
                let mut none =
                    |_: &Bounds, _: &Bounds, _: u32, _: &mut Vec<Facet>, _: &mut Vec<u64>| false;
                move_body(
                    &mut b,
                    &mut lists,
                    &mut q,
                    &mut None,
                    &mut RelaySwim {
                        listed: &mut true,
                        owed: &mut false,
                        decide: &mut |_: &mut MoveBlock| Some(false),
                    },
                    1100,
                    1200,
                    &[],
                    &mut Boarding {
                        held: &|_| true,
                        refused: None,
                    },
                    &mut none,
                    None,
                );
            }
            tx.send(()).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("the frame ends");
    }

    /// A rider runs on in its transport's frame from the deck spot its status gave (`0x9872c0`,
    /// `0x74b4c0`); with its transport not streamed it only takes the status.
    #[test]
    fn a_rider_runs_on_in_its_decks_frame() {
        let on_deck = || {
            let mut m = mv(move_flags::FORWARD, 51.0, RelayVerb::Pose);
            m.transport = Some(benilla_protocol::TransportPose {
                guid: 7,
                pos: benilla_protocol::wire::Vector3d {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
                orientation: 0.0,
                seat: -1,
                time: Default::default(),
            });
            VecDeque::from([queued(1000.0, m)])
        };
        let deck: Deck = (
            7,
            Matrix {
                rows: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [50.0, 0.0, 0.0, 1.0],
                ],
            },
            0.0,
        );
        let mut b = runner_block();
        let mut lists = FacetLists::default();
        move_body(
            &mut b,
            &mut lists,
            &mut on_deck(),
            &mut None,
            &mut RelaySwim {
                listed: &mut true,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            1000,
            1200,
            &[deck],
            &mut Boarding {
                held: &|_| true,
                refused: None,
            },
            &mut floor,
            None,
        );
        assert_eq!(b.transport, 7);
        assert!(
            (b.position.x - 2.4).abs() < 1e-3,
            "deck-local: {:?}",
            b.position
        );

        let mut held = runner_block();
        let mut lists = FacetLists::default();
        move_body(
            &mut held,
            &mut lists,
            &mut on_deck(),
            &mut None,
            &mut RelaySwim {
                listed: &mut true,
                owed: &mut false,
                decide: &mut |_: &mut MoveBlock| Some(false),
            },
            1000,
            1200,
            &[],
            &mut Boarding {
                held: &|_| true,
                refused: None,
            },
            &mut floor,
            None,
        );
        assert_eq!(held.position.x, 1.0, "no deck, no move");
    }
}
