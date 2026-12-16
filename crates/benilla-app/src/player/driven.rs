//! The player's body on 12340's movement layer ([`benilla_movement`]): the movement block the
//! input verbs drive, the frame's update over the streamed world's facet query (`0x7a5f20`), and
//! the unit's side of a move ([`PlayerUnit`]), which records what the move asks of the rest of the
//! client for the controller to carry out after it.

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::apply::Update;
use benilla_movement::block::MoveBlock;
use benilla_movement::flags as mf;
use benilla_movement::gather::Gather;
use benilla_movement::lists::FacetLists;
use benilla_movement::math::{Bounds, Matrix, Vec2 as MVec2, Vec3 as MVec3};
use benilla_movement::matrix::{affine_inverse, transform};
use benilla_movement::object::object_matrix;
use benilla_movement::query::Mover;
use benilla_movement::resolve::{Resolve, StepEvents, Unit};
use benilla_movement::verbs::Speed;
use benilla_movement::world::FacetSource;
use bevy::prelude::*;

/// Every movement send sets the heartbeat's deadline this far past its own time (`0x6e9b95`).
pub(super) const HEARTBEAT_MS: u32 = 500;

/// The body's movement state across frames: the block, the facet lists its gathers cache, the
/// clock of its last update, the heartbeat's deadline and the input it last turned into verbs.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Driven {
    pub(super) block: MoveBlock,
    pub(super) lists: FacetLists,
    /// The client time the last update ran to, ms; `None` before the first.
    pub(super) last_ms: Option<u32>,
    /// When the next heartbeat is due, ms (`[globals+0x13c]`).
    pub(super) deadline: u32,
    /// The position and facing the block last wrote to `Player`, to tell a write from elsewhere.
    pub(super) wrote: Option<(Vec3, f32)>,
    /// The server's path on the body (`+0xbc`), `None` once it ends: the unit we drive drops it
    /// with its end (`0x6eae70` -> `0x98b730`).
    pub(crate) path: Option<benilla_movement::spline::Path>,
    /// The move events the input's calls queued (`[movement+0x13c]`, `0x6ec090`).
    pub(crate) queue: super::move_queue::MoveQueue,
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
    /// Its broad-phase box in world space, the box the body stands inside (`0x74b5e0`).
    pub(super) world_box: Option<Bounds>,
    /// Its WMO's hull volume, deck-local, which `0x74b5e0` tests through `0x7aea10`.
    pub(super) hull: Option<crate::transport::TransportHull>,
}

/// The transports in the world this frame.
pub(super) fn decks(transports: &super::TransportQuery) -> Vec<Deck> {
    transports
        .iter()
        .map(|(t, guid, aabb, hull, entity)| Deck {
            guid: guid.0,
            entity,
            yaw: t.rotation.to_euler(EulerRot::YXZ).0,
            matrix: deck_matrix(t),
            world_box: aabb.map(|a| {
                let lo = bevy_to_wow(a.min);
                let hi = bevy_to_wow(a.max);
                Bounds {
                    min: MVec3::new(lo[0].min(hi[0]), lo[1].min(hi[1]), lo[2].min(hi[2])),
                    max: MVec3::new(lo[0].max(hi[0]), lo[1].max(hi[1]), lo[2].max(hi[2])),
                }
            }),
            hull: hull.cloned(),
        })
        .collect()
}

/// A transport's matrix from its world pose: the turn about the vertical by its facing, then its
/// position (`0x74b4c0` fills it from the object's own).
pub(crate) fn deck_matrix(t: &Transform) -> Matrix {
    let [x, y, z] = bevy_to_wow(t.translation);
    let yaw = super::server_ride::yaw_of(t.rotation);
    let (s, c) = (yaw * 0.5).sin_cos();
    object_matrix(MVec3::new(x, y, z), [0.0, 0.0, s, c], 1.0)
}

/// What a move asked of the unit, in the order it asked.
#[derive(Clone, Debug, Default)]
pub(super) struct Asked {
    /// Ms given up: the frame cap's and a failed gather's (`0x6e9b20`).
    pub(super) skipped: u32,
    /// The block when the heartbeat went: the update cuts its span at the deadline, so at most
    /// one goes in a frame of at most 250 ms.
    pub(super) heartbeat: Option<MoveBlock>,
    /// A fall ended on the ground: reset the server's fall (`0x6e9270`).
    pub(super) fall_reset: bool,
    /// The transport changed, to this guid (zero for none).
    pub(super) transport: Option<u64>,
    /// The landing's drop from the fall's highest point and whether it is soft.
    pub(super) landing: Option<(f64, bool)>,
    /// The landing goes out as `MSG_MOVE_FALL_LAND` in place of the step's move message.
    pub(super) fall_land: bool,
    /// A step started a fall or its far latch (`0x6eb311`).
    pub(super) fell: bool,
    /// The path ran out and was dropped: its id, owed back in `CMSG_MOVE_SPLINE_DONE` with the
    /// block it left (`0x6eae70` -> `0x71f210`).
    pub(super) spline_done: Option<(u32, MoveBlock)>,
    /// The update's sends in their order: each heartbeat (`0x6f0b4d`) and each queued event the
    /// executor ran to its send (`0x6ef860` -> `0x7413f0`), with the block it left.
    pub(super) ran: Vec<Ran>,
}

/// One send the update owes, at its time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ran {
    /// The event, or `None` for the heartbeat.
    pub(super) event: Option<super::move_queue::MoveEvent>,
    /// The block as the event or the heartbeat left it.
    pub(super) block: MoveBlock,
    /// Its time on the packet clock, which its message carries (`0x71f0c0`).
    pub(super) sent_at: u32,
}

/// The unit's side of the player's move.
pub(super) struct PlayerUnit<'a> {
    pub(super) asked: &'a mut Asked,
    pub(super) deadline: &'a mut u32,
    pub(super) decks: &'a [Deck],
    /// The server's path on the body.
    pub(super) path: &'a mut Option<benilla_movement::spline::Path>,
    /// Where a final facing's target stands.
    pub(super) target: &'a dyn Fn(u64) -> Option<MVec3>,
    /// The mover's queued events, which run in this update (`0x6ef860`); `None` while a path
    /// holds the mover, whose update skips its time and leaves them queued (`0x6f1421`).
    pub(super) events: Option<&'a mut super::move_queue::MoveQueue>,
    /// The packet clock less the movement clock, ms, which puts a heartbeat's time on its message.
    pub(super) packet_offset: u32,
}

impl PlayerUnit<'_> {
    fn deck(&self, guid: u64) -> Option<&Deck> {
        self.decks.iter().find(|d| d.guid == guid)
    }
}

impl Unit for PlayerUnit<'_> {
    /// `0x6ec7b0`: leaving is refused while the body stands inside its transport's hull
    /// (`0x74b5e0`), its box for a hull not read; a facet of a transport boards it, any other leaves (`0x6f0c70`), the
    /// position carried between the two frames.
    fn set_transport(&mut self, b: &mut MoveBlock, id: u64) -> bool {
        let target = if self.deck(id).is_some() { id } else { 0 };
        if target == b.transport {
            return false;
        }
        if target == 0 {
            if let Some(d) = self.deck(b.transport) {
                let p = b.position;
                let kept = match d.hull.as_ref().and_then(|h| h.contains([p.x, p.y, p.z])) {
                    Some(held) => held,
                    None => d
                        .world_box
                        .is_some_and(|bx| inside(&bx, transform(p, &d.matrix))),
                };
                if kept {
                    return false;
                }
            }
        }
        // Off the old deck (`0x98c730`), then onto the new one (`0x98ba20`), each carrying the
        // position, the facing and the move's state between the frames.
        let yaw = |d: &Deck| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]);
        if let Some(d) = self.deck(b.transport) {
            b.change_frame(&d.matrix, yaw(d));
        }
        if let Some(d) = self.deck(target) {
            b.change_frame(&affine_inverse(&d.matrix), -yaw(d));
        }
        b.transport = target;
        b.boarded = target != 0;
        b.update_anchors(false);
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
        self.asked.heartbeat = Some(*b);
        self.asked.ran.push(Ran {
            event: None,
            block: *b,
            sent_at: time.wrapping_add(self.packet_offset),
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
    fn run_commands(&mut self, b: &mut MoveBlock, time: u32) -> bool {
        if let Some(q) = self.events.as_deref_mut() {
            let deck_facing = self
                .decks
                .iter()
                .find(|d| d.guid == b.transport)
                .map_or(0.0, |d| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]));
            let before = self.asked.ran.len();
            run_events(q, b, time, deck_facing, &mut self.asked.ran);
            // A movement message sets the heartbeat's deadline from its time (`0x6e9b70` at
            // `0x71f1d7`).
            if self.asked.ran.len() > before {
                *self.deadline = time.wrapping_add(HEARTBEAT_MS);
            }
            // `0x6f082a`: events still queued keep the mover listed.
            if !q.is_empty() {
                return true;
            }
        }
        if b.flags & (mf::KEEPS_LISTED | mf::HOVER) != 0 {
            return true;
        }
        if let Some(p) = self.path.as_mut().filter(|p| p.live()) {
            let id = p.id;
            p.stop(b);
            *self.path = None;
            self.asked.spline_done = Some((id, drop_path(b)));
        }
        false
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
                let id = p.id;
                *self.path = None;
                self.asked.spline_done = Some((id, drop_path(b)));
            }
        }
        if e.flags & mf::FALLING != 0 && b.flags & mf::FALLING == 0 {
            // `0x73d3fd`, `0x73d40c`: the landing's softness and its drop, read as it lands.
            self.asked.landing = Some((benilla_movement::fall::drop_below_apex(b), b.lands_soft()));
            self.asked.fall_land = benilla_movement::fall::landing_reported(b);
        }
        if (b.flags & mf::FALLING != 0 && e.flags & mf::FALLING == 0)
            || (b.flags & mf::FALLING_FAR != 0 && e.flags & mf::FALLING_FAR == 0)
        {
            self.asked.fell = true;
        }
    }
}

/// The executor over the events due at `time` (`0x6ef860`), in queue order: a movement event
/// under the block's hold, a root or a pending root is dropped unsent (`0x6ef927`, `0x6ef967`,
/// `0x6ef98f`); any other runs its verb on the block, and one whose verb ran goes to its send
/// (`0x7413f0`) with the block it left. The ascent's, its stop's and the jump's sends wait on
/// their verbs (`0x6efbce`, `0x6efc3f`, `0x6efcd6`); every other case sends whatever its verb did.
pub(super) fn run_events(
    q: &mut super::move_queue::MoveQueue,
    b: &mut MoveBlock,
    time: u32,
    deck_facing: f32,
    ran: &mut Vec<Ran>,
) {
    use super::move_queue::MoveEvent as E;
    while let Some(e) = q.pop_due(time) {
        let held = b.flags & 0x200 != 0;
        let rooted = b.flags & (mf::ROOT | mf::PENDING_ROOT) != 0;
        if e.event.is_movement() && (held || rooted) {
            continue;
        }
        let sends = match e.event {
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
            E::StopPitch => {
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
                b.set_facing(f, deck_facing);
                true
            }
            E::Pitch(p) => {
                b.set_pitch(p);
                true
            }
        };
        if sends {
            ran.push(Ran {
                event: Some(e.event),
                block: *b,
                sent_at: e.sent_at,
            });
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

/// Whether a point lies in a box, its faces included.
fn inside(b: &Bounds, p: MVec3) -> bool {
    p.x >= b.min.x
        && p.x <= b.max.x
        && p.y >= b.min.y
        && p.y <= b.max.y
        && p.z >= b.min.z
        && p.z <= b.max.z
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
    /// facing and the move's state carried between them. A deck not streamed is none.
    pub(super) fn take_transport(&mut self, guid: u64, decks: &[Deck]) {
        let target = decks.iter().find(|d| d.guid == guid).map_or(0, |d| d.guid);
        let b = &mut self.block;
        if target == b.transport {
            return;
        }
        let yaw = |d: &Deck| d.matrix.rows[0][1].atan2(d.matrix.rows[0][0]);
        if let Some(d) = decks.iter().find(|d| d.guid == b.transport) {
            b.change_frame(&d.matrix, yaw(d));
        }
        if let Some(d) = decks.iter().find(|d| d.guid == target) {
            b.change_frame(&affine_inverse(&d.matrix), -yaw(d));
        }
        b.transport = target;
        b.boarded = target != 0;
        b.update_anchors(false);
        self.lists = FacetLists::default();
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

    /// Runs the frame's update to `now_ms` over `world`, unless this is the first frame, which
    /// only starts the clock and runs the events due. With `events` the queued events run in it
    /// (`0x6ef860`); `packet_offset` is the packet clock less `now_ms`'s.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update(
        &mut self,
        now_ms: u32,
        world: &mut dyn FacetSource,
        mover: Mover,
        decks: &[Deck],
        asked: &mut Asked,
        target: &dyn Fn(u64) -> Option<MVec3>,
        events: bool,
        packet_offset: u32,
    ) -> Update {
        let Some(last) = self.last_ms.replace(now_ms) else {
            self.deadline = now_ms.wrapping_add(HEARTBEAT_MS);
            if events {
                self.run_due(now_ms, decks, asked);
            }
            return Update::default();
        };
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
            ..
        } = self;
        let mut unit = PlayerUnit {
            asked,
            deadline,
            decks,
            path,
            target,
            events: events.then_some(queue),
            packet_offset,
        };
        let mut r = Resolve {
            block,
            lists,
            gather: Gather {
                mover,
                transport,
                world,
            },
            unit: &mut unit,
        };
        r.update(now_ms, last)
    }
}

impl Driven {
    /// The events due at `now_ms` run with no span moved: a frame whose update only starts the
    /// clock, or one the settle hold keeps still.
    pub(super) fn run_due(&mut self, now_ms: u32, decks: &[Deck], asked: &mut Asked) {
        let deck_facing = self.deck_facing(decks);
        let before = asked.ran.len();
        run_events(
            &mut self.queue,
            &mut self.block,
            now_ms,
            deck_facing,
            &mut asked.ran,
        );
        if asked.ran.len() > before {
            self.deadline = now_ms.wrapping_add(HEARTBEAT_MS);
        }
    }
}

/// What the frame's input and the server asked of the body, for the verbs.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Intent {
    /// The run mode a server's status left, written into the block's word.
    pub(super) walking: bool,
    pub(super) swim: bool,
    pub(super) fly: bool,
    /// A knockback's launch: ground direction, xy speed, vertical speed downward positive.
    pub(super) knock: Option<(MVec2, f32, f32)>,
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
    /// input's own moves are queued events the update runs ([`run_events`]).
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
        } else if !i.swim && b.flags & mf::SWIMMING != 0 {
            b.stop_swim();
        }
        if i.fly && b.flags & mf::FLYING == 0 {
            b.start_flight();
        } else if !i.fly && b.flags & mf::FLYING != 0 {
            b.stop_flying();
        }
        if let Some((dir, xy, vz)) = i.knock {
            b.launch(dir, xy, vz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{deck_matrix, Asked, Deck, Driven, Intent, MVec3, MoveBlock, PlayerUnit, Unit};
    use benilla_movement::flags as mf;
    use bevy::prelude::*;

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

    /// Whether a rider at deck-local `at` stays aboard when a move asks to leave (`0x6ec7b0`).
    fn kept(hull: Option<Vec<[f32; 4]>>, at: MVec3) -> bool {
        let guid = 0xB0A7;
        let decks = [Deck {
            guid,
            entity: Entity::PLACEHOLDER,
            yaw: 0.0,
            matrix: deck_matrix(&Transform::default()),
            world_box: None,
            hull: Some(crate::transport::TransportHull::of(hull)),
        }];
        let mut b = MoveBlock {
            transport: guid,
            position: at,
            ..Default::default()
        };
        let (mut asked, mut deadline, mut path) = (Asked::default(), 0, None);
        let mut unit = PlayerUnit {
            asked: &mut asked,
            deadline: &mut deadline,
            decks: &decks,
            path: &mut path,
            target: &|_| None,
            events: None,
            packet_offset: 0,
        };
        !unit.set_transport(&mut b, 0) && b.transport == guid
    }

    /// Leaving is refused inside the WMO's hull and taken outside it; a hull with no planes holds
    /// every point (`0x7aea10`), and an unread one with no box lets the body go.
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
        assert!(kept(Some(cube.clone()), inside));
        assert!(!kept(Some(cube), outside));
        assert!(kept(Some(Vec::new()), outside));
        assert!(!kept(None, inside));
    }
}
