//! The avatar's state, [`Player`] and its resources, and the movement constants; no systems.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::{JumpInfo, MoveMode};
use bevy::prelude::*;

/// Backpedal over run, the stock 4.5 / 7.0, for the synthetic speed set used under a
/// `$WOW_MOVE_SPEED` override or before the create block brings the server's speeds.
pub(super) const RUN_BACK_RATIO: f32 = 4.5 / 7.0;

/// Walk over run, the stock 2.5 / 7.0, for the same synthetic speed set as [`RUN_BACK_RATIO`].
pub(super) const WALK_RATIO: f32 = 2.5 / 7.0;

/// Turn rate (rad/s) until the mover's own arrives: the live rate is its sixth speed, the movement
/// block's `+0x9c` (read by the yaw-rate getter), which the constructor zeroes, so π is the
/// server's value and the client keeps no default.
pub(super) const TURN_RATE: f32 = std::f32::consts::PI;

/// The mouse-look pitch clamp, ±89° (on the camera-to-pitch-setter path); the ±π/2 clamp belongs to
/// the pitch-key integrator, whose keys are unbound by default.
pub(crate) const MOUSELOOK_PITCH_CLAMP: f32 = 1.553_343;

/// Once steering stops, the rendered body closes on the aim by `gap × turnRate × 8` radians a
/// frame, clamped to the gap; while steering, only the 90° ceiling moves it.
pub(super) const STATIONARY_CHASE_RATE: f32 = 8.0;

/// The `gap` of [`STATIONARY_CHASE_RATE`]'s sweep, in seconds. `0x73dfa1` reads the millisecond
/// clock against the stamp `0x735fc2` wrote earlier in the same frame (renewed every frame no turn
/// key or mouse turn is held), so the step is the client's own work between the two, in whole
/// milliseconds, never the frame's time: the ease lengthens as the frame rate drops.
/// Deviation: that span depends on the machine, so a fixed gap stands in for it. A 90° lag settles
/// once the spans sum to about 63 ms; the reference measured 0.28–0.43 ms a frame on a fast
/// desktop (about 180 frames) and about 1.7 ms on a slower one (37 frames at 10 fps), kept here.
pub(super) const STATIONARY_CHASE_GAP_SECS: f32 = 0.0017;

// ── Character controller ─────────────────────────────────────────────────────────

/// The movement constructor's collision height, before the reference sets the model's: the depth
/// lines' fallback for a unit whose display id has no `CreatureModelData` row.
pub(crate) const DEFAULT_COLLISION_HEIGHT: f32 = 2.027_777_7;
/// Gravity (yd/s²), the reference's and vmangos's `Movement::gravity`;
/// [`crate::net`] replays relayed jump arcs under it so an observer's arc matches the mover's.
pub(crate) const GRAVITY: f32 = 19.291_105;
/// Terminal fall speed (yd/s), and vmangos's `terminalVelocity`; [`crate::net`]'s arc replay caps
/// at it too.
pub(crate) const TERMINAL_VELOCITY: f32 = 60.148_003;
/// Terminal fall speed under feather fall (yd/s), the whole of Slow Fall: the reference's two fall
/// integrators pick it over [`TERMINAL_VELOCITY`] while `MOVEFLAG_FALLING_SLOW` is set (vmangos's
/// `terminalSavefallVelocity`).
pub(crate) const FEATHER_TERMINAL_VELOCITY: f32 = 7.0;
/// Seconds of stalled streaming before the post-snap hold gives up: the streamer pushes the
/// deadline on while the world is stale or any load counter moves, so only a dead stream hits it.
pub(crate) const SETTLE_TIMEOUT: f32 = 6.0;

/// The run-speed fallback, the stock 7.0 until the server's speeds stream in, or the
/// `$WOW_MOVE_SPEED` dev override (`env_override`), which replaces the server's speeds outright.
#[derive(Resource)]
pub(super) struct MoveSpeed {
    pub(super) value: f32,
    pub(super) env_override: bool,
}

/// The mover modes the server grants, as typed state: the outbound flag word is rebuilt from these
/// every frame, and a mode missing from it is cleared by the server's next echo. Four arrive
/// through the acked [`benilla_protocol::MoveMode`] opcodes, `levitating` unacked in a
/// server-authored move; Levitate (spell 1706) grants three at once.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct MoveModes {
    /// Rooted (`SMSG_FORCE_MOVE_ROOT`): translation and jumps die but turning stays live, since the
    /// input tick's allow-list permits turn, pitch and facing. A stun, which takes the pivot too,
    /// is [`crate::player::UNIT_FLAG_STUNNED`].
    pub(crate) rooted: bool,
    /// A root held off while the body falls (`MOVEFLAG_PENDING_ROOT`): a knockback launches a
    /// rooted body and turns its root into this (`0x6ea01d`), as does a root taken mid-fall off a
    /// spline (`0x98c50d`); the landing makes it the root (`0x9884b8`), and an unroot clears both
    /// (`0x98c556`).
    pub(crate) pending_root: bool,
    /// Water walking (`SMSG_MOVE_WATER_WALK`): the liquid surface is ground. It does not stop the
    /// swim latch; swimming turns it off instead.
    pub(crate) water_walking: bool,
    /// Feather fall (`SMSG_MOVE_FEATHER_FALL`): the terminal velocity drops to
    /// [`FEATHER_TERMINAL_VELOCITY`], and nothing else changes.
    pub(crate) feather_fall: bool,
    /// Hover (`SMSG_MOVE_SET_HOVER`): ground contact sits a yard up and the jump is
    /// refused (the first test in the mover's jump); the acked grant only sets the bit (`0x6f0311`).
    pub(crate) hover: bool,
    /// 3.3.5a's `DISABLE_GRAVITY` (`0x400`, 1.12.1's levitating), from `SMSG_MOVE_GRAVITY_DISABLE`
    /// or merged unacked from a server-authored move: the body neither falls nor jumps while it is
    /// set (`0x9883f0`, `0x6eba60`), and the swim decision does not run.
    pub(crate) levitating: bool,
    /// 3.3.5a's `CAN_FLY` (`SMSG_MOVE_SET_CAN_FLY`, a flying mount or `.gm fly on`): the jump key
    /// takes flight and a fall off a ledge becomes one ([`super::flight`]).
    pub(crate) can_fly: bool,
    /// The mover's second flags word (`+0x48`), which every status it sends carries whole
    /// (`0x987153`): seeded by its create block (`0x6eb904`), replaced by a server move on it, and
    /// its swim-to-fly bit `0x4000` set and cleared by that grant (`0x6ed68d`, `0x6ed6b2`).
    pub(crate) flags2: u16,
}

impl MoveModes {
    /// A unit's own modes when we take it over (`UnitMoveModes`) and its second word: its movement
    /// state is per unit, so a root it took while observed holds once it is ours.
    pub(crate) fn of_unit(word: MoveFlags, flags2: u16) -> Self {
        let mut modes = Self {
            rooted: word.intersects(crate::units::creature_anim::move_flags::ROOT),
            pending_root: word.intersects(crate::units::creature_anim::move_flags::PENDING_ROOT),
            flags2,
            ..Self::default()
        };
        modes.merge_from_wire(word);
        modes
    }

    /// Grant or revoke one acked mode; `levitating` also arrives by the wire merge.
    pub(crate) fn set(&mut self, mode: MoveMode, apply: bool) {
        match mode {
            MoveMode::DisableGravity => self.levitating = apply,
            // An unroot clears a pending root too (`0x98c556`); a root's apply edge, which can be
            // held off, is `super::wire_in`'s.
            MoveMode::Root => {
                self.rooted = apply;
                if !apply {
                    self.pending_root = false;
                }
            }
            MoveMode::WaterWalk => self.water_walking = apply,
            MoveMode::FeatherFall => self.feather_fall = apply,
            MoveMode::Hover => self.hover = apply,
            MoveMode::CanFly => self.can_fly = apply,
            MoveMode::SwimFlyTransition => {
                let bit = benilla_protocol::messages::FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY;
                self.flags2 = if apply {
                    self.flags2 | bit
                } else {
                    self.flags2 & !bit
                };
            }
        }
    }

    /// Every bit [`Self::wire_flags`] can set.
    pub(crate) const WIRE_BITS: MoveFlags = {
        use crate::units::creature_anim::move_flags as f;
        f::ROOT
            .union(f::PENDING_ROOT)
            .union(f::WATERWALKING)
            .union(f::FALLING_SLOW)
            .union(f::HOVER)
            .union(f::DISABLE_GRAVITY)
            .union(f::CAN_FLY)
    };

    /// The granted modes as `MOVEMENTFLAGS` bits, which every outbound packet must carry: the
    /// reference's wire word is its live state (`[cmov+0x40]`), and a mode we drop is cleared by
    /// the server's next echo.
    pub(crate) fn wire_flags(&self) -> MoveFlags {
        use crate::units::creature_anim::move_flags as f;
        let mut flags = MoveFlags::empty();
        if self.rooted {
            flags |= f::ROOT;
        }
        if self.pending_root {
            flags |= f::PENDING_ROOT;
        }
        if self.water_walking {
            flags |= f::WATERWALKING;
        }
        if self.feather_fall {
            flags |= f::FALLING_SLOW;
        }
        if self.hover {
            flags |= f::HOVER;
        }
        if self.levitating {
            flags |= f::DISABLE_GRAVITY;
        }
        if self.can_fly {
            flags |= f::CAN_FLY;
        }
        flags
    }

    /// Lift the granted modes out of a server-authored flag word; the merge mask
    /// `0x77e0_3dff` holds all five. Deviation: root is not merged, because a bare pose unrooting
    /// us while the server still roots us streams motion into `CHEAT_TYPE_ROOT_MOVE`; vmangos keeps
    /// a rooted mover's root bit (`MovementHandler.cpp:1064`), so the reference's merge of it is a
    /// no-op anyway.
    pub(crate) fn merge_from_wire(&mut self, wire: MoveFlags) {
        use crate::units::creature_anim::move_flags as f;
        self.water_walking = wire.intersects(f::WATERWALKING);
        self.feather_fall = wire.intersects(f::FALLING_SLOW);
        self.hover = wire.intersects(f::HOVER);
        self.levitating = wire.intersects(f::DISABLE_GRAVITY);
        self.can_fly = wire.intersects(f::CAN_FLY);
    }
}

/// The precondition both movement-input predicates test first, the reference's shared one. Of its
/// terms, health ([`MoverInput::dead`]), the far-sight latch ([`MoverInput::view_is_out`]) and the
/// vehicle hold ([`MoverInput::vehicle`]) are here; the mover resolving is structural (the
/// controller returns early on `control_lost` and `reseat`), and the Knockdown animation lockout
/// (`0x71b000`) is not built.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MoverInput {
    /// The health term: the driven mover's health is not above 0 (off `[mover+0x110]`). A released
    /// ghost has health 1 from the server, so it passes and keeps every input.
    pub(crate) dead: bool,
    /// The far-sight term, held true while our view is out on a far-sight object and we drive our
    /// own body: the active player's far-sight bit (`0x5fa0ad`), read only when the mover is the
    /// active player.
    pub(crate) view_is_out: bool,
    /// What a vehicle refuses the mover ([`crate::units::vehicle::MoverHold::gates`]).
    pub(crate) vehicle: crate::units::vehicle::VehicleGates,
}

/// The far-sight term: the view is out and the body is our own. Mind Control sets the same field,
/// so without `driving_own_body` it would freeze the victim.
pub(crate) fn view_is_out(driving_own_body: bool, far_sight_engaged: bool) -> bool {
    driving_own_body && far_sight_engaged
}

impl MoverInput {
    /// Over the terms modelled here.
    fn ready(self) -> bool {
        !self.dead && !self.view_is_out && !self.vehicle.held
    }

    /// The gate on the forward/back and strafe emitters: the precondition, no root
    /// (`MOVEMENTFLAGS & 0x1200`) and no vehicle under it; its stand-state-7 term is one vmangos
    /// never sets.
    pub(crate) fn may_translate(self, rooted: bool) -> bool {
        self.ready() && !rooted && !self.vehicle.carried
    }

    /// The gate on the turn and pitch emitters: the precondition, no stun
    /// (`UNIT_FIELD_FLAGS & 0x40000`) and no vehicle seat that stops it. The mouse's gate calls it
    /// first, so a corpse turns by neither keys nor mouse.
    pub(crate) fn may_turn(self, stunned: bool) -> bool {
        self.ready() && !stunned && !self.vehicle.fixed
    }

    /// The gate on the mouse's camera-to-body hand-off: the stun predicate and a standing body. A
    /// right-drag while seated turns only the camera and does not stand you up; `stand_state` is
    /// the predicted one returns.
    pub(crate) fn mouse_may_turn_body(self, stunned: bool, stand_state: u8) -> bool {
        self.may_turn(stunned) && stand_state == 0
    }

    /// The input tick's teardown leg (ending click-to-move and `/follow`), taken only with both
    /// predicates down: death, far sight, or a root and a stun together.
    pub(crate) fn torn_down(self, rooted: bool, stunned: bool) -> bool {
        !self.may_translate(rooted) && !self.may_turn(stunned)
    }
}

/// Our avatar: until `active` the camera free-flies, then we drive the body the server placed.
/// `PartialEq` serves the test that the session end resets the whole of it to `Player::default()`.
#[derive(Resource, Default, PartialEq)]
pub(crate) struct Player {
    pub(crate) active: bool,
    /// The times our reports' transport blocks carry.
    pub(crate) transport_clock: crate::game_world::transport::TransportClock,
    /// The modes the server has granted our mover.
    pub(super) modes: MoveModes,
    /// Autorun: the reference's input bit `0x1000` at `[MOVE+4]`, flipped by `ToggleAutoRun`. The
    /// emitter adds it to the forward axis, but a W or S key-down clears it first
    /// ([`autorun_cancelled`]), so it is not a held W: autorun then S walks backward.
    pub(crate) autorun: bool,
    /// Walk mode, `MOVEFLAG_WALKING` (`0x100`), toggled by `ToggleRun` from the word's current
    /// bit. Observers read our gait off it, and it is in the server-authored merge mask, so a
    /// server move can flip it ([`super::wire_in`]); it owes no ack.
    pub(super) walking: bool,
    /// The auto-move holding forward (`0x72ecf0`), a [`forward_axis`] term. Rewritten each frame by
    /// [`super::follow::steer_follow`] and [`super::approach::steer_approach`] in the world frame's
    /// idle, which the next frame's controller reads.
    pub(super) auto_forward: bool,
    /// The auto-move turning or pitching: input bits `0x1000000` and `0x400000`, Track but no bob.
    pub(super) auto_turning: bool,
    /// A `/follow` with `autoInteract` off: the camera reads its bits as Move (`0x602760`).
    pub(super) auto_as_move: bool,
    /// A teleport landed: the frame's auto-move ends and the loot closes (`0x72aec0(1, 0)`).
    pub(super) teleported: bool,
    /// A teleport whose tail names a transport not in view: applied once it is, as the executor
    /// runs its event then (`0x71c600` at `0x6ef8cc`).
    pub(super) teleport_wait: Option<benilla_session::net::TeleportMessage>,
    /// Free-fly (`F`): the camera moves on its own and the avatar/server position is frozen.
    pub(crate) detached: bool,
    /// The mover setter stored none (`0x729010` with 0): the unit we drove lost its control, us
    /// while feared or mind-controlled, or a possessed unit, which we stay attached to. Unlike a
    /// root, it stops turning too.
    pub(crate) control_lost: bool,
    /// The unit we drive in place of our body (a mind-controlled creature, Eye of Kilrogg), `None`
    /// for our own. Our body must then send nothing: outbound `MSG_MOVE_*` carry no guid, so the
    /// server applies them to whatever we last claimed.
    pub(crate) foreign_mover: Option<u64>,
    /// The driven body changed, and we drive nothing until its streamed pose is adopted, since
    /// `pos` and the facing still describe the last one. Set when the mover guid changes, cleared
    /// at the take-control edge.
    pub(crate) reseat: bool,
    /// Our own body's flight while we drive another unit, given back with the reins.
    pub(super) own_flying: Option<bool>,
    /// Our own body's granted modes while we drive another unit, given back with the reins: each
    /// unit keeps its own movement state, which its own mode changes land in (`0x6eeff0`).
    pub(super) own_modes: Option<MoveModes>,
    /// Mode grants and forced speeds for the mover, held until the driven body is that unit: their
    /// acks carry its pose, which is still the last body's across a hand-over.
    pub(super) held_modes: Vec<benilla_session::net::MoveModeMessage>,
    pub(super) held_speeds: Vec<benilla_session::net::SpeedChangeMessage>,
    /// Collision-height grants (`SMSG_MOVE_SET_COLLISION_HGT`), held with the rest: each is set
    /// and acked as its event runs (`0x6f075f`, `0x6ed6e0`).
    pub(super) held_heights: Vec<super::movement_net::HeightGrant>,
    /// Same-map teleports their handler applied, each queued with the rest in wire order.
    pub(super) held_teleports: Vec<benilla_session::net::TeleportMessage>,
    /// Each server event's time on the movement clock at its handler's step, by its place in the
    /// wire order (`0x86ae20` at `0x7307ab`), which its queued event carries (`0x6ec090`).
    pub(super) received_at: Vec<(u64, u32)>,
    /// Our own body's events while another unit is the mover, acked from its own status at the
    /// movement idle as its own block runs its queue (`0x6ed5bd`, `0x6ed605`).
    pub(super) body_owed: Vec<super::movement_net::OwedAck>,
    /// Our own body's queue while another unit is the mover (`[movement+0x13c]`): each unit keeps
    /// its own, which the movers walk runs as that unit's (`0x6f09f0` at `0x6f147f`).
    pub(super) body_queue: super::move_queue::MoveQueue,
    /// Our own body's path while another unit is the mover (`[movement+0xbc]`), which holds its
    /// queue until it runs out (`0x6f1421`), with the block it moves, both its own across the
    /// mover setter and back.
    pub(super) body_path: Option<(
        benilla_movement::spline::Path,
        benilla_movement::block::MoveBlock,
    )>,
    /// Our own body's block while another unit is the mover and no path of its own runs
    /// (`[movement+0x44]`): its own across the mover setter and back, which its queue's events run
    /// on as its update takes them (`0x6ef860` from `0x6f147f`).
    pub(super) body_block: Option<benilla_movement::block::MoveBlock>,
    /// A move event of our own body while another unit is the mover re-picks its base
    /// ([`super::driven::Driven::repick`]).
    pub(super) body_repick: crate::units::creature_anim::move_event::Repicks,
    /// Our own body's path once it ended while another unit is the mover: a unit we do not move
    /// keeps it marked `0x400` (`0x6eae7c`, the return at `0x6eaecb`), and the incoming mover's
    /// activation stops it and owes its done (`0x6ee8e8` -> `0x6eaf36`).
    pub(super) body_ended: Option<benilla_movement::spline::Path>,
    /// Events with no mover driven to run them (before control is taken, or detached), acked from
    /// the parked status at the movement idle.
    pub(super) undriven_owed: Vec<super::movement_net::OwedAck>,
    /// Feet position in Bevy coords, converted to WoW coords only for the wire.
    pub(crate) pos: Vec3,
    /// Vertical velocity (yd/s, Bevy +Y up), zeroed while grounded.
    pub(super) vel_y: f32,
    /// Horizontal velocity (yd/s): from input while grounded, the frozen take-off momentum while
    /// airborne, bar one the air nudge speed steer after a standstill jump.
    pub(super) horiz_vel: Vec3,
    /// The movement flags we last streamed, against which a root's or a medium's edge is read.
    pub(super) move_flags: MoveFlags,
    /// The facing and pitch of the last movement packet sent, which a facing or pitch report must
    /// leave by 0.1 rad (`0x71ae80`).
    pub(super) reported_angles: super::movement_net::ReportedAngles,
    /// The last movement packet sent said we fall (`[+0xa30] & 0x80`, `0x71f030`), so the next
    /// landing is reported whatever its drop (`0x73d4b8`).
    pub(super) told_falling: bool,
    /// The fall the settle hold defers counts as told once it starts: a login's, whose told bit
    /// 12340 keeps through its own hold (`0x71f01f`), and a same-map teleport's, whose ack says it
    /// (`0x71f030`). A cinematic's hold sets none.
    pub(super) tells_fall: bool,
    /// A full-speed pitcher's deferred pitch report (`0x721ac0`).
    pub(super) deferred_pitch: super::movement_net::DeferredStart,
    /// A full-speed turner's deferred turn report (`0x7219f0`).
    pub(super) deferred_turn: super::movement_net::DeferredStart,
    /// What our body's own sends left on it while another unit is the mover.
    pub(super) own_sent: Option<Sent>,
    /// The exact position floats we last sent (WoW coords). vmangos interrupts a cast on any change
    /// to its stored position (`Player.cpp:6092`), so the resolver's tiny settle after a reported
    /// rest is sent on its own ([`super::movement_net::stream_self_movement`]) before the next
    /// facing change can carry it as a move.
    pub(super) last_pos: [f32; 3],
    /// A stand state committed locally, sent or from `SMSG_STANDSTATE_UPDATE`, whose echo into
    /// `UNIT_FIELD_BYTES_1` has not landed: the reference's predicted cache `[player+0x1920]`.
    pub(super) stand_pending: Option<u8>,
    /// Holding the body still, gravity off, after a teleport, summon or login until the
    /// destination's ground streams in. Released by the terrain streamer on residency or at
    /// [`SETTLE_TIMEOUT`], never by ground contact, which a flyer or a swimmer never makes.
    pub(crate) settling: bool,
    /// When to give up settling (`Time::elapsed_secs`), pushed on while the world is stale or
    /// still loading.
    pub(crate) settle_deadline: f32,
    /// When the current settle hold began (`Time::elapsed_secs`), which the `sett` trace reports.
    pub(crate) settle_since: f32,
    /// The ground under us may still be the map we left: the snap runs a whole `WorldStage`
    /// before the streamer swaps maps. Set at every snap, cleared once the destination is resident;
    /// while set, the streamer judges no release and pushes [`Player::settle_deadline`] on.
    pub(crate) world_stale: bool,
    /// The camera pitch the login seize seats: the saved pose's `cameraPitch` when
    /// [`super::camera_saved`] restored one, else the stock opening pitch.
    pub(super) login_pitch: Option<f32>,
    /// A same-map teleport voided the self server-ride: vmangos ignores the spline-done ack while
    /// the teleport is pending (`MovementHandler.cpp:819`), so `drive_self_ride` drops the ride
    /// without mirroring its stale pose and sends no `CMSG_MOVE_SPLINE_DONE`.
    pub(super) ride_abort: bool,
    /// The paths named on us before we drive, with their arrival time: 12340 builds a path on
    /// arrival (`0x73c8e0`), so a taxi the server resumes at login is built as of then.
    pub(super) held_rides: Vec<(u32, super::server_ride::HeldRide)>,
    /// The deck our create put us on, taken at the login seat: the block starts on it, in its
    /// frame, rather than waiting for its floor to board us (`0x6f1520`).
    pub(super) create_deck: Option<benilla_protocol::TransportPose>,
    /// A `MSG_MOVE_WORLDPORT_ACK` owed at the settle release: the reference sends it only after its
    /// blocking load returns, and vmangos has no load timeout. A riding crossing never settles and
    /// acks at once.
    pub(crate) owes_worldport_ack: bool,
    /// Between a worldport and our create, which the server sends once it has the ack: 12340 has no
    /// body then (`0x403ba7`), so none falls ([`Self::end_settle`], [`Self::teleport_fall`]).
    pub(super) awaits_create: bool,
    /// `Time::elapsed_secs` when we last sent a heartbeat.
    pub(super) last_heartbeat: f32,
    /// The movement tail this frame's stream built, sent or not, which an off-schedule heartbeat
    /// carries ([`super::movement_net::heartbeat_now`]).
    pub(super) wire_tail: super::movement_net::WireTail,
    /// The body's movement block and its frame state ([`super::driven`]).
    pub(crate) driven: super::driven::Driven,
    /// Milliseconds of movement the settle hold skipped, sent as `CMSG_MOVE_TIME_SKIPPED` on the
    /// release edge; fractional because it accrues a frame `dt` at a time.
    pub(super) skipped_ms: f32,
    /// When the current airborne phase began (`Time::elapsed_secs`): the wire `fall_time`, and the
    /// take-off and landing edges that emit `MSG_MOVE_JUMP` and `MSG_MOVE_FALL_LAND`.
    pub(super) airborne_since: Option<f32>,
    /// What started the fall under way, for the animation.
    pub(super) fall: Option<crate::units::creature_anim::FallStart>,
    /// The knockbacks waiting to be flown, in arrival order, queued by `SMSG_MOVE_KNOCK_BACK` and
    /// taken at the take-off site with the jump.
    pub(super) knockback: Vec<PendingKnockback>,
    /// The facing (Bevy yaw, radians): the aim sent as orientation and the basis WASD move in.
    /// Right-drag and movement sync it to the camera, left-drag does not; the body is `model_yaw`.
    pub(super) face_yaw: f32,
    /// Swimming (`MOVEFLAG_SWIMMING`): the water over the feet crossed the swim-enter depth,
    /// latched with hysteresis ([`super::swim::update_swimming`]).
    pub(crate) swimming: bool,
    /// Our own body's swim status, bit `0x200000` of `[unit+0xa30]`, which `IsSwimming`, the
    /// `[swimming]` macro condition, the cast's water refusal and the usable walk's water legs read
    /// (`0x6124c2`, `0x5efa63`, `0x739f7d`, `0x80bbc6`): the swim decision sets it when the block
    /// swims or the water is deep enough for a unit that may swim, before the start applies
    /// ([`super::swim::update_swimming`]).
    /// Written only while we drive our own body; its change runs the usable update (`0x730f1e`).
    pub(crate) swim_status: bool,
    /// The swim decisions on the unit we drive that found it not swimming, in this movement idle;
    /// handed to the splash as it ends ([`super::swim::hand_mover_decisions_on`]).
    pub(crate) dry_decisions: Vec<super::swim::DryDecision>,
    /// Our body was created still, so its constructor made a swim decision over no liquid
    /// (`0x73fb44` -> `0x6eb9a6`, before `0x73fef2`) that the next decision on it makes first: a
    /// silent dry one at depth 0, or the stop of a swimmer.
    pub(crate) created_still: bool,
    /// Flying (3.3.5a `MOVEFLAG_FLYING`): taken off under [`MoveModes::can_fly`], ended by the
    /// landing check, a revoke or the water ([`super::flight`]).
    pub(crate) flying: bool,
    /// When flight last started (`Time::elapsed_secs`), the reference's flight-status timestamp:
    /// the landing check waits 2 s past it (`0x73aa59`).
    pub(super) flight_since: f32,
    /// Our body's collision height, of which every swim depth line is a fraction. The component's
    /// own type, so `Player::default()` gives [`DEFAULT_COLLISION_HEIGHT`] rather than 0, which
    /// would swim on dry land.
    pub(crate) collision_height: crate::units::entities::CollisionHeight,
    /// The level of the liquid over our feet as the last movement tick read it (Bevy Y, the
    /// query's own value: no depth folded in). The camera
    /// asks for its own once the body has moved ([`super::view_subject`]).
    pub(crate) liquid_surface: Option<f32>,
    /// The mover pitch (radians, +up), the movement block's `+0x20`, live in every mode: mouse-look
    /// sets it straight to the camera pitch within ±89° (the pitch setter, which stores before any
    /// swim test), and it holds when unsteered; only stop-swim and teleport zero it. Swimming reads
    /// it for travel, pose and the wire; on land, water walking does.
    pub(super) mover_pitch: f32,
    /// The camera pitch the last pitch push carried: the reference pushes only on mouse motion, so
    /// a push here needs the aim to differ, and a still mouse leaves the drunk wobble and the
    /// stop-swim levelling in place. The vehicle aim's camera route writes it on every sync
    /// (`0x5fbe70` at `0x6025f4`).
    pub(super) aim_pitch_seen: f32,
    /// This frame's flag-derived swim speed (yd/s), 0 without swim input: the stroke's playback
    /// numerator, as the reference divides the current speed by the clip's speed. Stale on land.
    pub(super) swim_stroke_speed: f32,
    /// The rendered body heading (Bevy yaw): eased to the strafe offset while strafing
    /// ([`crate::units::creature_anim::strafe_body_offset`]), snapped to `face_yaw` while otherwise
    /// moving, and chasing at [`STATIONARY_CHASE_RATE`] while standing.
    pub(super) model_yaw: f32,
    /// The rendered swim/fly body pitch, eased ([`crate::units::creature_anim::ease_swim_pitch`]).
    pub(super) swim_body_pitch: f32,
    /// The rendered fly body roll, eased ([`crate::units::creature_anim::ease_swim_roll`]).
    pub(super) swim_body_roll: f32,
    /// Last frame's rendered yaw, the swim matrix's `m_smoothFacing` (`0x719b80`).
    pub(super) swim_smooth_facing: f32,
    /// A server path drives the body (`SMSG_MONSTER_MOVE` for our mover: a charge, a taxi): the
    /// input and the movement stream yield (`0x5fa060`), and its end sends `CMSG_MOVE_SPLINE_DONE`.
    pub(super) server_riding: bool,
    /// The `splineId` of a vehicle seat's path in progress (echoed in `CMSG_MOVE_SPLINE_DONE`).
    pub(super) ride_spline_id: u32,
    /// Standing on a transport, the mover in its frame: attached on a
    /// [`crate::game_world::transport::Transport`] support, kept through deck jumps, detached on
    /// world ground, in water or when the transport despawns.
    pub(super) ride: Option<PlayerRide>,
    /// The vehicle seat our mover is on, whose transport tail every move of ours carries so the
    /// server relays us as a rider.
    pub(crate) seat: Option<SeatHold>,
    /// Each channel's started bit as the last sync left it (`0x10000`-`0x100000` of the input
    /// control's word), which a sync's start tests (`0x5fae70`, `0x5fafb0`, `0x5fb0b0`).
    pub(crate) synced: super::mover_sync::Synced,
}

/// What the move sender leaves on the unit it sends for, a fresh one's facing -10, its pitch the
/// float maximum (`0x73f8bc`), told of no fall (`0x73fb3a`) and with no deferred turn or pitch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sent {
    angles: super::movement_net::ReportedAngles,
    told_falling: bool,
    pitch: super::movement_net::DeferredStart,
    turn: super::movement_net::DeferredStart,
}

/// Our mover's vehicle seat ([`Player::seat`]), its facing held against the vehicle's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeatHold {
    /// The place on the vehicle, as the server gave it.
    pub(crate) pose: benilla_protocol::messages::TransportPose,
    /// The vehicle's facing.
    pub(crate) yaw: f32,
    /// The seat stops its passenger turning (`0x74b900`).
    pub(crate) fixed: bool,
}

impl SeatHold {
    /// The facing in the world of a mover as it was held.
    pub(crate) fn facing(&self) -> f32 {
        super::wrap_pi(self.yaw + self.pose.orientation)
    }

    /// How far a mover now faced `facing` has turned on the seat since it was held.
    pub(crate) fn turned(&self, facing: f32) -> Option<f32> {
        let turn = super::wrap_pi(facing - self.yaw - self.pose.orientation);
        (turn.abs() > 1.0e-4).then_some(turn)
    }

    /// The transport tail of a mover faced `facing`.
    pub(crate) fn tail(&self, facing: f32) -> benilla_protocol::messages::TransportPose {
        let local = self.pose.orientation + self.turned(facing).unwrap_or(0.0);
        benilla_protocol::messages::TransportPose {
            orientation: local.rem_euclid(std::f32::consts::TAU),
            ..self.pose
        }
    }
}

/// The player's attachment to a transport's frame ([`Player::ride`]).
#[derive(PartialEq)]
pub(super) struct PlayerRide {
    /// The transport's entity, whose faces are the support that attached us.
    pub(super) entity: Entity,
    /// The transport's guid, which the wire's transport tail carries.
    pub(super) guid: u64,
    /// Feet in the transport's frame (Bevy axes), snapshotted at frame end; the next frame's carry
    /// recomposes the world position from it before input integrates.
    pub(super) local_pos: Vec3,
    /// The transport's yaw at the snapshot: the carry turns `face_yaw` by its per-frame delta, and
    /// the wire's local orientation is `face_yaw − boat_yaw`.
    pub(super) boat_yaw: f32,
}

/// A knockback aimed at our mover (`SMSG_MOVE_KNOCK_BACK`), queued with its counter and launch
/// until the mover flies it (`0x6ecc80`). The ack is owed only if the launch happened and echoes
/// `launch` as its jump tail: vmangos matches all four floats within 0.01 (`Unit.cpp:7096-7100`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PendingKnockback {
    /// Our mover guid, echoed in the ack as a full u64 (it arrives packed).
    pub(super) guid: u64,
    /// The server's movement counter, echoed or the server rejects the ack.
    pub(super) counter: u32,
    /// The launch: world-XY direction, horizontal speed and vertical speed, down-positive
    /// (negative is up).
    pub(super) launch: JumpInfo,
    /// Its place in the wire order ([`crate::net::ForcedMoveArrivals`]).
    pub(super) arrival: u64,
}

impl Player {
    /// Whether our own body holds a root or a pending one, from its own modes while another unit
    /// is the mover: what refuses a path on it (`0x6eb6a1`).
    pub(crate) fn body_rooted(&self) -> bool {
        let own = match self.foreign_mover {
            Some(_) => self.own_modes.unwrap_or_default(),
            None => self.modes,
        };
        own.rooted || own.pending_root
    }

    /// The body's floor normal (`+0x38`), WoW axes: what tilts the avatar (`0x987490`).
    pub(crate) fn floor_normal(&self) -> benilla_movement::math::Vec3 {
        self.driven.block.floor_normal
    }

    /// Whether a walk (follow, Click to Move) steers our mover forward this frame.
    #[cfg(test)]
    pub(crate) fn auto_forward(&self) -> bool {
        self.auto_forward
    }

    /// The camera's aim pitch the last free-look sync pitched the mover to (the camera pitch plus
    /// its pivot bias), the vehicle aim's camera route included (`0x6023d0`).
    #[cfg(test)]
    pub(crate) fn mouse_aim_pitch(&self) -> f32 {
        self.aim_pitch_seen
    }

    /// The vehicle aim's camera route (`0x5fbe70` at `0x6025f4`) pitches the mover at `pitch`.
    pub(crate) fn note_mouse_aim_pitch(&mut self, pitch: f32) {
        self.aim_pitch_seen = pitch;
    }

    /// Airborne at the last mover step: `AcceptBattlefieldPort`'s falling refusal reads
    /// `MOVEFLAG_FALLING` (`0x54db58`).
    pub(crate) fn is_airborne(&self) -> bool {
        self.airborne_since.is_some()
    }

    /// Whether our mover has a transport guid, a deck's or a vehicle's: the swim decision's test
    /// (`0x730d7c`).
    pub(crate) fn on_transport(&self) -> bool {
        self.ride.is_some() || self.seat.is_some()
    }

    /// A player whose last streamed movement word is `flags`, for the gates that read it.
    #[cfg(test)]
    pub(crate) fn with_move_flags(flags: MoveFlags) -> Self {
        Self {
            move_flags: flags,
            ..Self::default()
        }
    }

    /// The handler's time of the server event at `arrival` in the wire order, taken.
    pub(super) fn take_received_at(&mut self, arrival: u64) -> Option<u32> {
        let i = self.received_at.iter().position(|e| e.0 == arrival)?;
        Some(self.received_at.swap_remove(i).1)
    }

    /// Whether the driven body is being put somewhere it did not move to: a teleport, the settle hold
    /// until its place is there (which a cinematic holds too), or the wait for a new mover's pose.
    pub(super) fn put_elsewhere(&self) -> bool {
        self.teleported || self.settling || self.reseat
    }

    /// Take the queued knockbacks, oldest first, each launched and acked by the executor
    /// (`0x6f027e`). Deviation: the settle hold, benilla's own wait for the ground with
    /// no reference counterpart, keeps them queued until it ends, where the reference would launch
    /// at once.
    pub(super) fn take_knockbacks(&mut self) -> Vec<PendingKnockback> {
        if self.settling {
            return Vec::new();
        }
        std::mem::take(&mut self.knockback)
    }

    /// Turn the facing by `radians` from outside the move, as a server's pose writes it: the block
    /// takes it as it is at the next control, with no set queued.
    #[cfg(test)]
    pub(crate) fn turn_aim(&mut self, radians: f32) {
        self.face_yaw = crate::units::creature_anim::wrap_pi(self.face_yaw + radians);
    }

    /// A facing set on our mover (`0x72ea50` -> `0x6ee3a0`), queued at `time` (`0x6ec090`) on the
    /// block's own frame, the deck's aboard, for the executor to apply at that time; the facing
    /// reads the set at once, so the control's plot carries the camera by none of it: the camera
    /// already holds it (the look, the stand) or the walk turns the body alone.
    pub(crate) fn queue_facing(&mut self, facing: f32, time: u32) {
        self.face_yaw = crate::units::creature_anim::wrap_pi(facing);
        if let Some(w) = self.driven.wrote.as_mut() {
            w.1 = self.face_yaw;
        }
        let local = crate::units::creature_anim::wrap_pi(self.face_yaw - self.transport_yaw());
        self.driven.queue.enqueue(super::move_queue::Queued {
            time,
            event: super::move_queue::MoveEvent::Facing(local),
        });
    }

    /// A facing set queued as [`Self::queue_facing`] does, which the facing takes only when the
    /// executor applies it: the control's plot then turns the camera with it, as the camera's
    /// facing-relative yaw follows the drunk wobble's set (`0x72ea50` at `0x6dec05`).
    pub(crate) fn queue_facing_turn(&mut self, facing: f32, time: u32) {
        let local = crate::units::creature_anim::wrap_pi(facing - self.transport_yaw());
        self.driven.queue.enqueue(super::move_queue::Queued {
            time,
            event: super::move_queue::MoveEvent::Facing(local),
        });
    }

    /// A pitch set on our mover (`0x6ee460`), queued at `time` (`0x6ec090`) for the executor to
    /// apply at that time; the pitch reads the set at once.
    pub(crate) fn queue_pitch(&mut self, pitch: f32, time: u32) {
        self.mover_pitch = pitch;
        self.driven.queue.enqueue(super::move_queue::Queued {
            time,
            event: super::move_queue::MoveEvent::Pitch(pitch),
        });
    }

    /// The scripted dive (`capture::probe_pitch`): a pitch set at `time` under the pitch setter's
    /// ±89° clamp but without its 2^-20 deadband; returns the value set.
    pub(crate) fn aim_pitch(&mut self, radians: f32, time: u32) -> f32 {
        let pitch = radians.clamp(-MOUSELOOK_PITCH_CLAMP, MOUSELOOK_PITCH_CLAMP);
        if pitch != self.mover_pitch {
            self.queue_pitch(pitch, time);
        }
        // Mouse-look sets on a camera-pitch edge; parking the edge here keeps a still camera
        // from overwriting the script next frame.
        self.aim_pitch_seen = pitch;
        pitch
    }

    /// The facing (Bevy yaw) sent as orientation, not the rendered `model_yaw`; the 3D-audio
    /// listener faces it, not the camera.
    pub(crate) fn facing(&self) -> f32 {
        self.face_yaw
    }

    /// Swap what the mover's sends left on it for `sent`.
    pub(super) fn swap_sent(&mut self, sent: Sent) -> Sent {
        use std::mem::replace;
        Sent {
            angles: replace(&mut self.reported_angles, sent.angles),
            told_falling: replace(&mut self.told_falling, sent.told_falling),
            pitch: replace(&mut self.deferred_pitch, sent.pitch),
            turn: replace(&mut self.deferred_turn, sent.turn),
        }
    }

    /// Whether the mover changed and its unit's pose is not taken yet: the pose is the last one's.
    pub(crate) fn reseating(&self) -> bool {
        self.reseat
    }

    /// Face `yaw`, for a test.
    #[cfg(test)]
    pub(crate) fn face_for_test(&mut self, yaw: f32) {
        self.face_yaw = yaw;
        self.model_yaw = yaw;
    }

    /// The rendered heading (Bevy yaw), which chases [`Self::facing`].
    pub(crate) fn model_yaw(&self) -> f32 {
        self.model_yaw
    }

    /// A change of our mover's transport onto one (`0x6ec400`) stops a swim on its block by the raw
    /// verb, with no message of its own (`0x6ec717`-`0x6ec722` -> `0x98bff0`), before the new
    /// transport is stored (`0x6ec778`) and the change's `0x38d` goes out from the block
    /// (`0x6f0cd7`): the latch and the last word lose SWIMMING and the climb, the pitch goes unless
    /// `ALWAYS_ALLOW_PITCHING` keeps it (`0x98bffb`), and a fall the stop starts on a body neither
    /// rooted nor falling nor free goes into the word with its tail at 0 (`0x988370`), so the
    /// change's message carries what 12340's does ([`super::driven::board_stops_swim`]). A change
    /// to none (`onto` 0) stops nothing (`0x6ec647`).
    pub(crate) fn board_stops_swim(&mut self, onto: u64) {
        let swam = self.driven.block.flags & benilla_movement::flags::SWIMMING != 0;
        super::driven::board_stops_swim(&mut self.driven.block, onto);
        if onto == 0 || !(swam || self.swimming) {
            return;
        }
        self.swimming = false;
        if self.move_flags2() & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING == 0 {
            self.mover_pitch = 0.0;
        }
        self.take_swim_stop_word();
    }

    /// Hold our mover on `seat`, or on none, faced `facing`; how far that turns it.
    pub(crate) fn hold_seat(&mut self, seat: Option<SeatHold>, facing: f32) -> f32 {
        self.seat = seat;
        let turn = super::wrap_pi(facing - self.face_yaw);
        if turn != 0.0 {
            self.face_yaw = super::wrap_pi(facing);
            self.model_yaw = super::wrap_pi(self.model_yaw + turn);
        }
        turn
    }

    /// The unit the mover globals name, or named last (`0x729010`): the one possessed, else our own.
    pub(crate) fn mover(&self, self_guid: Option<u64>) -> Option<u64> {
        self.foreign_mover.or(self_guid)
    }

    /// Our mover's vehicle seat stops it turning (`0x74b900`).
    pub(crate) fn seat_fixed(&self) -> bool {
        self.seat.is_some_and(|s| s.fixed)
    }

    /// The mover pitch, the direction's pitch while swimming or flying (`0x987e30`).
    pub(crate) fn mover_pitch(&self) -> f32 {
        self.mover_pitch
    }

    /// The yaw of the deck we ride, 0 off one: the facing less it is the transport-relative facing.
    pub(crate) fn transport_yaw(&self) -> f32 {
        self.ride.as_ref().map_or(0.0, |r| r.boat_yaw)
    }

    /// The stand state this client has committed: its local prediction until the server's echo
    /// of `UNIT_FIELD_BYTES_1` lands, then that byte (`[player+0x1920]`).
    pub(crate) fn committed_stand_state(&self, echoed: u8) -> u8 {
        self.stand_pending.unwrap_or(echoed)
    }

    /// Commit `state` ahead of the server's echo.
    #[cfg(test)]
    pub(crate) fn commit_stand_for_tests(&mut self, state: u8) {
        self.stand_pending = Some(state);
    }

    /// End the settle hold, called by its one release ([`super::PostSnapRelease`]): `resident` is
    /// false when [`SETTLE_TIMEOUT`] fired first, which the `sett` trace records.
    pub(crate) fn end_settle(&mut self, resident: bool, now: f32) {
        self.settling = false;
        // The teleport's fall from rest the hold deferred (`0x6ed06c`). After a worldport we have no
        // body until the server has our ack and sends our create, which starts the fall.
        if !self.awaits_create {
            self.driven.block.start_falling_unless_free();
        }
        let waited = now - self.settle_since;
        super::move_trace::settle(resident, waited, self.pos);
    }

    /// The fall from rest of a teleport with no settle hold, aboard a deck, and the first heartbeat
    /// 500 ms past it: 12340 runs the fall (`0x6ed06c`) and the ack that sets the deadline
    /// (`0x71f1d7`) as one event (`0x6f0682`, `0x6f069f`), so no heartbeat goes ahead of the ack. A
    /// map change aboard leaves both to our create, as [`Self::end_settle`] does.
    pub(super) fn teleport_fall(&mut self, now_ms: u32) {
        if self.settling || self.awaits_create {
            return;
        }
        if self.driven.block.start_falling_unless_free() {
            // The ack, sent after the fall, says it (`0x71f030`).
            self.told_falling = true;
        }
        self.driven.deadline = now_ms.wrapping_add(super::driven::HEARTBEAT_MS);
    }

    /// The movement flags as last streamed; the water foam tests `& 0xf` (translating) and `& 0x30`
    /// (turning) on them, as the reference's ripple driver does.
    pub(crate) fn move_flags(&self) -> MoveFlags {
        self.move_flags
    }

    /// The mover's second flags word, which every status it sends carries (`0x987153`).
    pub(crate) fn move_flags2(&self) -> u16 {
        self.modes.flags2
    }

    /// The pitch a status of the mover carries: its own while swimming, flying or under
    /// `ALWAYS_ALLOW_PITCHING`, the cases the status write puts it on the wire (`0x4f4ed0`).
    pub(crate) fn wire_pitch(&self) -> f32 {
        let pitches = self.swimming
            || self.flying
            || self.modes.flags2 & benilla_protocol::messages::FLAG2_ALWAYS_ALLOW_PITCHING != 0;
        if pitches {
            self.mover_pitch
        } else {
            0.0
        }
    }

    /// Set the streamed flags word, as the mover does each frame.
    #[cfg(test)]
    pub(crate) fn set_move_flags(&mut self, flags: MoveFlags) {
        self.move_flags = flags;
    }

    /// Set the mover's pitch, as a pitch verb does.
    #[cfg(test)]
    pub(crate) fn set_mover_pitch(&mut self, pitch: f32) {
        self.mover_pitch = pitch;
    }

    /// Set the mover's second word, as a status apply does.
    #[cfg(test)]
    pub(crate) fn set_move_flags2(&mut self, flags2: u16) {
        self.modes.flags2 = flags2;
    }

    /// The states on this resource that stop WASD, comma-joined, or `"none"`: an instrument for the
    /// log after a session boundary, not a gate. A stun lives on the descriptor and does not show.
    pub(crate) fn movement_suppressors(&self) -> String {
        let named = [
            (!self.active, "inactive"),
            (self.detached, "free-fly"),
            (self.modes.rooted, "root"),
            (self.control_lost, "control-lost"),
            (self.server_riding, "server-ride"),
            (self.foreign_mover.is_some(), "possession"),
            (self.reseat, "reseat-pending"),
        ];
        let list: Vec<&str> = named
            .into_iter()
            .filter_map(|(set, name)| set.then_some(name))
            .collect();
        if list.is_empty() {
            "none".to_string()
        } else {
            list.join(",")
        }
    }

    /// The commanded planar speed (yd/s), the reference's `[[player+0x118]+0x84]`: exactly 0 with
    /// no direction bit set, and live, not averaged like the weather wind's. The precipitation
    /// slab's tilt reads it.
    pub(crate) fn planar_speed(&self) -> f32 {
        if !self
            .move_flags
            .intersects(crate::units::creature_anim::move_flags::DIRECTIONS)
        {
            return 0.0;
        }
        self.horiz_vel.with_y(0.0).length()
    }

    /// The guid of the transport we stand on, for instruments.
    pub(crate) fn riding(&self) -> Option<u64> {
        self.ride.as_ref().map(|r| r.guid)
    }

    /// The transport we stand on as its entity, whose transform is the deck frame a rider's effects
    /// are stored in (`benilla_world::ride_frame`).
    pub(crate) fn ride_entity(&self) -> Option<Entity> {
        self.ride.as_ref().map(|r| r.entity)
    }

    /// Board `deck`, for the tests of what reads the ride; its guid is a game object transport's.
    #[cfg(test)]
    pub(crate) fn board_for_tests(&mut self, deck: Entity) {
        self.ride = Some(PlayerRide {
            entity: deck,
            guid: 0x1fc0_0000_0000_0006,
            local_pos: Vec3::ZERO,
            boat_yaw: 0.0,
        });
    }

    /// Whether a server spline drives the avatar ([`super::server_ride`]), for instruments. Not
    /// `UnitOnTaxi`, which reads [`crate::player::UNIT_FLAG_TAXI_FLIGHT`].
    pub(crate) fn server_riding(&self) -> bool {
        self.server_riding
    }

    /// A server path on our mover whose flags lack `0x400`, which refuses the camera's body turn
    /// (`0x5fa70a`-`0x5fa721`) and the mover setter's flush (`0x7290c7`-`0x7290d8`). A seat's path
    /// still on the legacy walk keeps no flags to read and holds as one without `0x400` (#1904).
    pub(crate) fn path_holds(&self) -> bool {
        match self.driven.path.as_ref() {
            Some(p) => p.flags & super::controller::SPLINE_TIME_SKIP == 0,
            None => self.server_riding,
        }
    }

    /// Whether input moves the driven body now: ours to move, not rooted and no server spline on
    /// it, for instruments.
    pub(crate) fn steerable(&self) -> bool {
        self.active && !self.control_lost && !self.modes.rooted && !self.server_riding
    }
}

/// The forward/back axis, summed as the reference's emitter sums it: autorun, forward and
/// both-button run +1 each, backward −1; its sign picks the START, and zero is a STOP.
pub(super) fn forward_axis(
    forward: bool,
    backward: bool,
    both_buttons: bool,
    autorun: bool,
) -> i32 {
    i32::from(forward) + i32::from(both_buttons) + i32::from(autorun) - i32::from(backward)
}

/// Whether this frame's input clears autorun: the four of the reference's six writers of `0x1000`
/// with an analog here. `fwd_down` and `back_down` are key-down edges (a release restores nothing),
/// `both_engaged` the edge into both-button run, and `lost_mover` a level, the translate gate down.
/// A jump, a chat box taking focus and a zone change leave autorun on; mounting's effect in the
/// reference is untraced, and here it leaves it on.
pub(super) fn autorun_cancelled(
    fwd_down: bool,
    back_down: bool,
    both_engaged: bool,
    lost_mover: bool,
) -> bool {
    fwd_down || back_down || both_engaged || lost_mover
}

/// Whether the reference's stand-state setter (`0x6dcb40`) refuses this change, returning before
/// the packet is built. A state past 10 is refused, and a body that reads dead either way;
/// otherwise standing up never is. A turning body may not sit or sleep (`0x6dcc3f`), and any
/// other state is refused while it moves, swims, flies, rises, sinks or falls (`0x2e0100f`,
/// `0x6dcc54`). It is the one setter, so the X key, the posture emotes and the AFK sit all go
/// through it.
pub(super) fn stand_state_refused(reads_dead: bool, move_flags: MoveFlags, new_state: u8) -> bool {
    use crate::units::creature_anim::move_flags as f;
    // `0x6dcb49`: eleven states.
    if new_state >= 11 {
        return true;
    }
    // Health <= 0 or `UNIT_FIELD_FLAGS_2 & 0x1` (`0x6dcbac`), a feigner, refuses in both
    // directions, so it comes before the stand-up exit.
    if reads_dead {
        return true;
    }
    if move_flags.intersects(f::LEFT | f::RIGHT) && matches!(new_state, 1 | 3) {
        return true;
    }
    new_state != 0 && move_flags.intersects(f::TURN_LATCH_VOID)
}

#[cfg(test)]
mod stand_state_tests {
    use super::stand_state_refused;
    use crate::units::creature_anim::move_flags as f;
    use crate::units::creature_anim::move_flags::MoveFlags;

    #[test]
    fn a_body_that_reads_dead_can_neither_sit_nor_stand() {
        for state in [0u8, 1, 2, 3, 8] {
            assert!(
                stand_state_refused(true, MoveFlags::empty(), state),
                "stand state {state} refused on a body that reads dead — standing up included, \
                 which is the one case the movement-word gate below would have let through"
            );
        }
        assert!(
            !stand_state_refused(false, MoveFlags::empty(), 1),
            "and the same still body, alive, is granted its sit — the guard is the death, not the \
             standing still"
        );
    }

    #[test]
    fn a_swimmer_cannot_sit_but_can_always_stand() {
        // Floating still: SWIMMING alone refuses.
        assert!(
            stand_state_refused(false, f::SWIMMING, 1),
            "sit refused mid-swim"
        );
        assert!(
            stand_state_refused(false, f::SWIMMING | f::FORWARD, 1),
            "swimming forward too"
        );
        // SIT, SIT_CHAIR and KNEEL.
        for state in [1u8, 2, 8] {
            assert!(
                stand_state_refused(false, f::SWIMMING, state),
                "state {state} refused mid-swim"
            );
        }
        // Standing up (0) skips the word.
        assert!(!stand_state_refused(false, f::SWIMMING | f::FORWARD, 0));
        assert!(!stand_state_refused(false, f::ANY_MOVE | f::SWIMMING, 0));
    }

    /// The turn bits are outside `0x2e0100f`; turning refuses only SIT and SLEEP.
    #[test]
    fn sitting_is_refused_while_translating_and_turning() {
        assert!(
            !stand_state_refused(false, MoveFlags::empty(), 1),
            "standing still: sit granted"
        );
        for bit in [f::FORWARD, f::BACKWARD, f::STRAFE_LEFT, f::STRAFE_RIGHT] {
            assert!(
                stand_state_refused(false, bit, 1),
                "translating: sit refused"
            );
        }
        for bit in [f::LEFT, f::RIGHT] {
            assert!(stand_state_refused(false, bit, 1), "turning: sit refused");
            assert!(stand_state_refused(false, bit, 3), "turning: sleep refused");
            for state in [2u8, 8] {
                assert!(
                    !stand_state_refused(false, bit, state),
                    "turning: state {state} granted"
                );
            }
        }
        // Mode bits are not movement.
        for bit in [f::ROOT, f::WATERWALKING, f::WALKING] {
            assert!(
                !stand_state_refused(false, bit, 1),
                "mode bit {bit:#x} is not a move"
            );
        }
    }

    #[test]
    fn falling_flying_rising_and_sinking_refuse_every_state_but_standing() {
        for bit in [f::FALLING, f::FLYING, f::ASCENDING, f::DESCENDING] {
            for state in [1u8, 2, 3, 8] {
                assert!(stand_state_refused(false, bit, state), "{bit:#x} {state}");
            }
            assert!(!stand_state_refused(false, bit, 0));
        }
        assert!(!stand_state_refused(
            false,
            f::LEFT | f::RIGHT | f::ANY_MOVE | f::SWIMMING | f::FALLING,
            0
        ));
    }

    #[test]
    fn a_state_past_ten_is_refused() {
        assert!(!stand_state_refused(false, MoveFlags::empty(), 10));
        assert!(stand_state_refused(false, MoveFlags::empty(), 11));
    }
}

#[cfg(test)]
mod knockback_tests {
    use super::{PendingKnockback, Player};

    /// A knockback that lands during the settle hold waits for it, and is then taken with any
    /// later one, oldest first.
    #[test]
    fn the_settle_hold_keeps_knockbacks_queued() {
        let knock = |counter| PendingKnockback {
            guid: 0x405,
            counter,
            launch: benilla_protocol::JumpInfo::default(),
            arrival: counter as u64,
        };
        let mut player = Player {
            settling: true,
            ..Default::default()
        };
        player.knockback.push(knock(8));
        assert!(player.take_knockbacks().is_empty(), "held while settling");
        player.settling = false;
        player.knockback.push(knock(9));
        let taken: Vec<u32> = player.take_knockbacks().iter().map(|k| k.counter).collect();
        assert_eq!(taken, vec![8, 9]);
        assert!(player.knockback.is_empty());
    }

    /// A teleport, the settle hold and a new mover's wait each put the driven body somewhere else.
    #[test]
    fn a_body_is_put_elsewhere_until_it_stands_there() {
        assert!(!Player::default().put_elsewhere());
        for mark in 0..3 {
            let player = Player {
                teleported: mark == 0,
                settling: mark == 1,
                reseat: mark == 2,
                ..Default::default()
            };
            assert!(player.put_elsewhere(), "mark {mark}");
        }
    }

    /// The teleport's fall from rest waits out the settle hold, so no ack sent during it carries
    /// FALLING, and starts at its end (`0x6ed06c`).
    #[test]
    fn the_settle_hold_ends_with_the_teleport_s_fall() {
        use benilla_movement::flags as mf;
        let mut player = Player {
            settling: true,
            ..Default::default()
        };
        assert_eq!(player.driven.block.flags & mf::FALLING, 0);
        player.end_settle(true, 1.0);
        assert!(!player.settling);
        assert_ne!(player.driven.block.flags & mf::FALLING, 0);
    }

    /// A teleport with no hold falls at once, its first heartbeat 500 ms off (`0x6ed06c`,
    /// `0x71f1d7`). Under the hold, or ahead of our create, it leaves both alone.
    #[test]
    fn a_teleport_with_no_hold_falls_at_once() {
        use benilla_movement::flags as mf;
        for (settling, awaits_create, falls) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut p = Player {
                settling,
                awaits_create,
                ..Default::default()
            };
            p.driven.deadline = 7;
            p.teleport_fall(9000);
            let got = (p.driven.block.flags & mf::FALLING != 0, p.driven.deadline);
            let want = (falls, if falls { 9500 } else { 7 });
            assert_eq!(got, want, "settling {settling}, awaits {awaits_create}");
            assert_eq!(p.told_falling, falls, "told, as the ack says it");
        }
    }
}

#[cfg(test)]
mod autorun_tests {
    use super::{autorun_cancelled, forward_axis};

    /// The reference's axis table.
    #[test]
    fn the_axis_reproduces_the_verified_state_table() {
        // Autorun alone: +1.
        assert_eq!(forward_axis(false, false, false, true), 1);
        // Autorun, then W: the key-down cleared the bit, so the axis sees W alone; nothing is sent.
        assert_eq!(forward_axis(true, false, false, false), 1);
        // W, then autorun: 2; only the sign is consumed.
        assert_eq!(forward_axis(true, false, false, true), 2);
        // Autorun, then S: the key-down cleared the bit, so -1.
        assert_eq!(forward_axis(false, true, false, false), -1);
        // S, then autorun: the toggle skips the clear and both stay live, so 0.
        assert_eq!(forward_axis(false, true, false, true), 0);
    }

    #[test]
    fn the_two_orders_differ_and_only_one_resumes() {
        // Autorun, then S.
        let mut autorun = true;
        if autorun_cancelled(false, true, false, false) {
            autorun = false;
        }
        assert_eq!(
            forward_axis(false, true, false, autorun),
            -1,
            "walks backward"
        );
        // Releasing S restores no bit.
        assert_eq!(
            forward_axis(false, false, false, autorun),
            0,
            "stops, does not resume"
        );

        // S held, then autorun: the toggle is not a directional set, so nothing clears it.
        let autorun = true;
        assert!(!autorun_cancelled(false, false, false, false));
        assert_eq!(
            forward_axis(false, true, false, autorun),
            0,
            "STOP with S still held"
        );
        // Releasing S resumes: the bit survived.
        assert_eq!(
            forward_axis(false, false, false, autorun),
            1,
            "resumes forward"
        );
    }

    #[test]
    fn both_button_run_shares_the_axis() {
        assert_eq!(forward_axis(false, false, true, false), 1);
        assert_eq!(
            forward_axis(false, true, true, false),
            0,
            "S nets the both-button run to a stop"
        );
        // Engaging both-button run clears autorun.
        assert!(autorun_cancelled(false, false, true, false));
    }

    #[test]
    fn a_jump_or_a_chat_line_is_not_in_the_cancel_set() {
        assert!(!autorun_cancelled(false, false, false, false));
        // Losing the mover clears it, as a level.
        assert!(autorun_cancelled(false, false, false, true));
    }
}

#[cfg(test)]
mod move_mode_tests {
    use super::{
        view_is_out, MoveModes, MoverInput, FEATHER_TERMINAL_VELOCITY, GRAVITY, TERMINAL_VELOCITY,
    };
    use crate::units::creature_anim::move_flags as f;
    use benilla_protocol::MoveMode;

    #[test]
    fn each_granted_mode_rides_the_wire_word_as_its_own_bit() {
        for (mode, bit) in [
            (MoveMode::Root, f::ROOT),
            (MoveMode::WaterWalk, f::WATERWALKING),
            (MoveMode::FeatherFall, f::FALLING_SLOW),
            (MoveMode::Hover, f::HOVER),
        ] {
            let mut modes = MoveModes::default();
            assert!(modes.wire_flags().is_empty());
            modes.set(mode, true);
            assert_eq!(
                modes.wire_flags(),
                bit,
                "{mode:?} must ride the wire as {bit:#x}"
            );
            assert_eq!(
                mode.flag(),
                bit,
                "{mode:?}: our bit and the protocol's agree"
            );
            modes.set(mode, false);
            assert!(modes.wire_flags().is_empty(), "{mode:?} revokes cleanly");
        }
    }

    /// Levitate (spell 1706) grants feather fall, hover and water walk at once.
    #[test]
    fn levitate_carries_its_three_modes_at_once() {
        let mut modes = MoveModes::default();
        for mode in [MoveMode::FeatherFall, MoveMode::Hover, MoveMode::WaterWalk] {
            modes.set(mode, true);
        }
        assert_eq!(
            modes.wire_flags(),
            f::FALLING_SLOW | f::HOVER | f::WATERWALKING
        );
        modes.set(MoveMode::Hover, false);
        assert_eq!(modes.wire_flags(), f::FALLING_SLOW | f::WATERWALKING);
    }

    #[test]
    fn the_wire_merge_never_unroots_us() {
        let mut modes = MoveModes {
            rooted: true,
            ..Default::default()
        };
        modes.merge_from_wire(f::MoveFlags::empty()); // a pose claiming no modes at all
        assert!(modes.rooted, "only the ack'd opcode may unroot");
        assert!(!modes.hover && !modes.feather_fall && !modes.water_walking && !modes.levitating);

        // The other four follow the wire both ways, which is how `.cheat fly` arrives.
        modes.merge_from_wire(f::FALLING_SLOW | f::HOVER | f::WATERWALKING | f::DISABLE_GRAVITY);
        assert!(modes.hover && modes.feather_fall && modes.water_walking && modes.levitating);
        assert!(modes.rooted, "still ours alone");
    }

    /// Feather fall swaps the terminal velocity and leaves gravity alone.
    #[test]
    fn feather_fall_caps_the_descent_without_softening_gravity() {
        let dt = 1.0 / 60.0;
        let step = |v: f32, terminal: f32| (v - GRAVITY * dt).max(-terminal);

        assert_eq!(
            step(0.0, FEATHER_TERMINAL_VELOCITY),
            step(0.0, TERMINAL_VELOCITY),
            "the first frame of a slow fall is an ordinary fall"
        );

        let settle = |terminal: f32| {
            let mut v = 0.0;
            for _ in 0..600 {
                v = step(v, terminal);
            }
            v
        };
        assert_eq!(
            settle(FEATHER_TERMINAL_VELOCITY),
            -FEATHER_TERMINAL_VELOCITY
        );
        assert_eq!(settle(TERMINAL_VELOCITY), -TERMINAL_VELOCITY);

        // The cap is reached at t = 7.0 / 19.291105 ≈ 0.363 s.
        let mut v = 0.0f32;
        let mut frames = 0;
        while v > -FEATHER_TERMINAL_VELOCITY {
            v = step(v, FEATHER_TERMINAL_VELOCITY);
            frames += 1;
        }
        assert!(
            (frames as f32 * dt - 0.363).abs() < 0.02,
            "capped after {frames} frames ({:.3} s), expected ≈0.363 s",
            frames as f32 * dt
        );
    }

    #[test]
    fn the_mode_constants_are_the_verified_ones() {
        assert_eq!(FEATHER_TERMINAL_VELOCITY, 7.0); //
        assert_eq!(TERMINAL_VELOCITY, 60.148_003); //
    }

    /// Feather fall is the slower cap.
    const _: () = assert!(FEATHER_TERMINAL_VELOCITY < TERMINAL_VELOCITY);

    /// The stun is `UNIT_FIELD_FLAGS` bit 18 (vmangos `UnitDefines.h:563`, the reference's
    /// `shr eax, 0x12`), not a movement flag.
    #[test]
    fn a_stun_is_not_a_root() {
        assert_eq!(crate::player::UNIT_FLAG_STUNNED, 1 << 18);
        assert_eq!(crate::player::UNIT_FLAG_STUNNED, 0x0004_0000);
        for mode in [
            MoveMode::Root,
            MoveMode::WaterWalk,
            MoveMode::FeatherFall,
            MoveMode::Hover,
        ] {
            assert_ne!(
                mode.flag().bits(),
                crate::player::UNIT_FLAG_STUNNED,
                "{mode:?} is a MOVEMENTFLAGS bit; the stun gate is a descriptor bit"
            );
        }
        // A root alone is only the movement bit.
        let mut modes = MoveModes::default();
        modes.set(MoveMode::Root, true);
        assert_eq!(
            modes.wire_flags(),
            crate::units::creature_anim::move_flags::ROOT
        );
    }

    /// Stand states 1-6: sitting, the chairs (the client's 2, the server's 4, 5 and 6) and sleep.
    #[test]
    fn a_seated_body_refuses_the_mouse_turn_and_keeps_the_keyboard_one() {
        let m = MoverInput {
            dead: false,
            ..Default::default()
        };
        for seated in [1u8, 2, 3, 4, 5, 6] {
            assert!(
                !m.mouse_may_turn_body(false, seated),
                "stand state {seated}: the mouse hand-off is refused"
            );
            assert!(
                m.may_turn(false),
                "stand state {seated}: the keyboard turn is not refused — it stands the body"
            );
        }
        assert!(
            m.mouse_may_turn_body(false, 0),
            "standing: the hand-off runs"
        );
        assert!(
            !m.mouse_may_turn_body(true, 0),
            "stunned: refused through the stun test before the stand state is even read"
        );
        assert!(
            !MoverInput {
                dead: true,
                ..Default::default()
            }
            .mouse_may_turn_body(false, 0),
            "dead: refused through the shared precondition"
        );
    }

    #[test]
    fn death_drops_both_movement_input_predicates() {
        // (dead, rooted, stunned) -> (may_translate, may_turn)
        let gate = |dead, rooted, stunned| {
            let m = MoverInput {
                dead,
                ..Default::default()
            };
            (m.may_translate(rooted), m.may_turn(stunned))
        };

        assert_eq!(
            gate(false, false, false),
            (true, true),
            "alive and free: both predicates pass and every input applies"
        );
        assert_eq!(
            gate(false, true, false),
            (false, true),
            "a PURE root (Frost Nova) takes translation and leaves the pivot — alone"
        );
        assert_eq!(
            gate(false, false, true),
            (true, false),
            "a stun takes the pivot and, by itself, nothing else — alone"
        );
        assert_eq!(
            gate(true, false, false),
            (false, false),
            "DEAD, with neither a root nor a stun granted anywhere: both predicates fail their \
             shared precondition on health. The turn half is the bug — a \
             corpse is stunned as far as the input tick is concerned, so it cannot be spun with \
             the turn keys or a right-drag, and it does not need the server's root to say so."
        );
        assert_eq!(
            gate(true, true, true),
            (false, false),
            "and death is not additive with either: it is already both"
        );
    }

    /// The teardown leg.
    #[test]
    fn only_both_predicates_down_tears_the_follow_down() {
        assert!(
            !MoverInput::default().torn_down(true, false),
            "a PURE root does NOT end a follow — translate is down, the turn is still up"
        );
        assert!(
            !MoverInput::default().torn_down(false, true),
            "and neither does a pure stun — the emitter never consults"
        );
        assert!(
            MoverInput {
                dead: true,
                ..Default::default()
            }
            .torn_down(false, false),
            "DEATH ends it, with nothing granted: it takes both predicates down by itself"
        );
        assert!(
            MoverInput::default().torn_down(true, true),
            "and so does Ice Block, which is root and stun at once"
        );
    }

    /// A vehicle seat that stops its passenger turning refuses the turn and the mouse alone
    /// (`0x74b900`), so with the seat's root it ends a follow.
    #[test]
    fn a_seat_that_stops_turning_refuses_the_turn_alone() {
        let m = on_vehicle(crate::units::vehicle::VehicleGates {
            fixed: true,
            ..Default::default()
        });
        assert!(m.may_translate(false));
        assert!(!m.may_turn(false) && !m.mouse_may_turn_body(false, 0));
        assert!(!m.torn_down(false, false) && m.torn_down(true, false));
    }

    fn on_vehicle(vehicle: crate::units::vehicle::VehicleGates) -> MoverInput {
        MoverInput {
            vehicle,
            ..Default::default()
        }
    }

    /// A passenger moves with its vehicle alone and turns still (`0x74b8b0`); a change of seats
    /// holds both (`0x74ba40`).
    #[test]
    fn a_vehicle_refuses_its_passengers_moves_and_a_seat_change_everything() {
        let m = on_vehicle(crate::units::vehicle::VehicleGates {
            carried: true,
            ..Default::default()
        });
        assert!(!m.may_translate(false) && m.may_turn(false));
        let m = on_vehicle(crate::units::vehicle::VehicleGates {
            held: true,
            ..Default::default()
        });
        assert!(!m.may_translate(false) && !m.may_turn(false) && m.torn_down(false, false));
    }

    /// The reference's far-sight term, read only when the mover is the active player.
    #[test]
    fn far_sight_freezes_your_own_body_but_never_a_possessed_one() {
        let driving = |driving_own_body, far_sight_engaged| {
            let m = MoverInput {
                dead: false,
                view_is_out: view_is_out(driving_own_body, far_sight_engaged),
                ..Default::default()
            };
            (m.may_translate(false), m.may_turn(false))
        };

        assert_eq!(
            driving(true, false),
            (true, true),
            "my own body, no far sight: the ordinary frame, both predicates pass"
        );
        assert_eq!(
            driving(true, true),
            (false, false),
            "MIND VISION — my view is out and the body is mine, so the shared precondition fails \
             and takes the walk and the turn together, exactly as death does"
        );
        assert_eq!(
            driving(false, true),
            (true, true),
            "MIND CONTROL — the latch is engaged (possession sets the same field), but the mover \
             is not the active player, so the far-sight term returns the conjunct satisfied and \
             the victim stays drivable. Dropping the active-player half freezes it."
        );
        assert!(
            MoverInput {
                view_is_out: true,
                ..Default::default()
            }
            .torn_down(false, false),
            "and it ends a follow, with neither a root nor a stun anywhere — needs both \
             predicates down, and a term in the precondition they SHARE is both by construction. \
             Engaging Mind Vision mid-follow stops you following, for the same reason dying does."
        );
    }
}
