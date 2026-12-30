//! The pure animation selection: the reference selector's gait picks, the one-shot tables, the rate
//! math.

use benilla_assets::{AnimClip, ModelAnimations};
use bevy::prelude::*;

use crate::net::{RemoteMotion, Spline};

/// Walk speed (yd/s) for a unit whose movement block has none; Run starts above 2×.
pub(crate) const DEFAULT_WALK_SPEED: f32 = 2.5;

/// Whether a unit at `speed` walks rather than runs (`0x716fa0`): up to twice its walk speed.
pub(crate) fn walks(speed: f32, walk_speed: f32) -> bool {
    speed <= 2.0 * walk_speed
}

/// At or above this speed (yd/s) a unit plays Sprint (143) over Run.
const FAST_RUN_SPEED: f32 = 11.0;
/// Run, which stands for any gait to the split test.
pub(super) const RUN: u16 = 5;

/// Below this ground speed (yd/s) a streamed mover counts as standing still.
const MOVING_EPSILON: f32 = 0.1;

pub(super) const STAND: u16 = 0;

pub(super) const DEATH: u16 = 1;
/// DeathStart, whose presence on the model picks the bracketed dead pose (`0x71dfc0`).
pub(super) const DEATH_START: u16 = 466;
/// DeathEnd, the impact, which a landing plays while the fall bit is set (`0x73d300`-`0x73d315`).
pub(super) const DEATH_END: u16 = 468;

/// ShuffleLeft (11): once armed it plays out its clip, not ending with the turn.
pub(super) const SHUFFLE_LEFT: u16 = 11;
/// See [`SHUFFLE_LEFT`].
pub(super) const SHUFFLE_RIGHT: u16 = 12;

/// Fall (40), the fall stage's loop and a seat exit's in the air.
pub(super) const FALL: u16 = 40;
/// SwimIdle (41), a seat exit's in the water too.
pub(super) const SWIM_IDLE: u16 = 41;

/// StealthWalk (119), gated with [`STEALTH_STAND`] on `UNIT_FIELD_BYTES_1` byte 3's CREEP bit,
/// ahead of the whole speed tail and not rate-scaled. Translucency is the stealth aura's own kit
/// (CharProc 14); this flag is only the pose.
pub(super) const STEALTH_WALK: u16 = 119;

/// StealthStand (120), from the chain's last resolver, so every other one outranks it.
pub(super) const STEALTH_STAND: u16 = 120;

/// Mount (91), the unit's starting mount animation (`0x73f660`): a mount aura's state kit `AnimID`
/// replaces it (`0x724820`), and benilla pins it in the gait slot while the locomotion plays on the mount.
pub(crate) const MOUNT: u16 = 91;

/// Loot (50), the kneel while a loot window is open: the loot leg (`0x724280`), after locomotion
/// and ahead of the cast pin and the Ready idle, declining when mounted or without the `[+0xa38] &
/// 0x40` enable. It needs a session (the loot latch; remote, [`UNIT_FLAG_LOOTING`]) and a kneelable
/// target (the target's kind; remote, [`UNIT_FLAG_LOOT_SUPPRESS`] clear).
pub(super) const LOOT: u16 = 50;

/// `UNIT_FLAG_LOOTING` (`0x400`), a remote unit's loot-kneel predicate. vmangos sets it for corpse
/// loot only (`Player.cpp:8148`), so others never see a chest kneel.
pub(super) const UNIT_FLAG_LOOTING: u32 = 0x400;

/// `UNIT_FIELD_FLAGS` bit `0x1000_0000`, which must be clear for a remote unit's loot kneel; its
/// name and role are inferred. vmangos never sets it (`UNIT_FLAG_UNK_28`).
pub(super) const UNIT_FLAG_LOOT_SUPPRESS: u32 = 0x1000_0000;

/// Birth (127), a CREATE_OBJECT2 creature's first animation when its model has it.
pub(super) const BIRTH: u16 = 127;

/// The stand state byte for `UNIT_SUBMERGED` (9).
const UNIT_SUBMERGED: u8 = 9;
/// Submerge (201): entering stand state 9.
pub(super) const SUBMERGE: u16 = 201;
/// Submerged (202): holding stand state 9.
pub(super) const SUBMERGED: u16 = 202;
/// Emerge (224): leaving stand state 9 when the model owns it.
pub(super) const EMERGE: u16 = 224;

/// `0x71dff0`'s submerge stage for a base pick with mask bit `0x2`: a held Birth or Submerge
/// claims the pick with no id (`0x71dffc`); without the `0x40` bit or mounted it declines
/// (`0x71e00d`, `0x71e015`); standing submerged enters Submerge (201) and holding it picks
/// Submerged (202) (`0x71e07b`); leaving it picks Emerge (224) when the model owns the sequence
/// (`0x825ee0`), else Birth (127) (`0x71e03e`-`0x71e053`). `Some(None)` claims the pick and holds
/// what is playing (`0x71e08f`); `None` declines it. A decline claims only for a mask with no
/// bit past `0x3` (`0x71e068`, `0x71e0b0`), and every chooser call passes -1 (`0x73ac51`,
/// `0x737c85`). The `0x40` bit is clear only inside the mount model's end call (`0x73c06a`-
/// `0x73c083`), where the unit is mounted, so that decline matches the mounted one.
pub(super) fn submerge_pick(
    anims: &ModelAnimations,
    hold: &super::driver::play::BaseArm,
    prev_stand: u8,
    stand: u8,
    torso: Option<u16>,
    mounted: bool,
) -> Option<Option<u16>> {
    if hold.holds() {
        return Some(None);
    }
    if !hold.stand_edge() || mounted {
        return None;
    }
    let submerge = if stand == UNIT_SUBMERGED {
        if prev_stand == UNIT_SUBMERGED {
            SUBMERGED
        } else {
            SUBMERGE
        }
    } else if prev_stand == UNIT_SUBMERGED {
        if anims.owns(EMERGE) {
            EMERGE
        } else {
            BIRTH
        }
    } else {
        return None;
    };
    // `0x71e05f`: a model without the sequence declines.
    if !anims.owns(submerge) {
        return None;
    }
    Some((torso != Some(submerge)).then_some(submerge))
}

/// Whether a submerge-stage pick arms as a one-shot clip: Submerge (201), Emerge (224) and the
/// Birth (127) it falls back to; only Submerged (202) loops.
pub(super) fn is_submerge_oneshot(id: u16) -> bool {
    matches!(id, SUBMERGE | EMERGE | BIRTH)
}

/// MountSpecial (94), the mount rearing: a one-shot on the mount model.
pub(crate) const MOUNT_SPECIAL: u16 = 94;

/// Knockdown (121), with [`LIFT_OFF`] and [`LAND`] the ids whose arm takes the base-animation lock:
/// the unit's animation play refuses every base request while one holds.
pub(crate) const KNOCKDOWN: u16 = 121;
/// See [`KNOCKDOWN`]: the taxi pair takes the same lock under the reference's other bit.
pub(crate) const LIFT_OFF: u16 = 192;
/// See [`KNOCKDOWN`].
pub(crate) const LAND: u16 = 200;
/// ToFly (458), ToHover (459), ToGround (460): the tier-transition behavior range that sets
/// `0x2000000` in `0x737ef0` and locks base plays in `0x7385c0` until `0x73bbd0` clears it.
pub(crate) const TO_FLY: u16 = 458;
/// See [`TO_FLY`].
pub(crate) const TO_GROUND: u16 = 460;
/// FlyToGround (463), whose `AnimationData` BehaviorID is [`TO_GROUND`] and whose length times a
/// landing (`0x73c8e0`).
pub(crate) const FLY_TO_GROUND: u16 = 463;
/// Settle (464), which a tier transition's end plays (`0x73b98c`).
pub(super) const SETTLE: u16 = 464;

use move_flags::MoveFlags;

/// The client's `MOVEMENTFLAGS` bits (the block's word at `unit+0x7cc`), tested as the binary
/// tests them.
pub(crate) mod move_flags {
    pub use benilla_protocol::messages::move_flags::*;

    /// The bits a server-authored move packet owns, the reference's merge mask. [`ON_TRANSPORT`] is
    /// outside it: a server pose relocates a rider but never boards or deboards them. 3.3.5a's
    /// masks (`0x6eb730`: `0x77fffdff`, our own `0x77e00dff`) differ in the pending bits and in
    /// [`FALLING`] and [`FALLING_FAR`].
    pub const SERVER_AUTHORED: MoveFlags = MoveFlags::from_bits(0x77e0_3dff);

    /// Merge a server-authored packet's flags under [`SERVER_AUTHORED`], for our mover and every
    /// watched one: all thirty relay opcodes take this mask.
    pub const fn merge_server_authored(local: MoveFlags, wire: MoveFlags) -> MoveFlags {
        local
            .difference(SERVER_AUTHORED)
            .union(MoveFlags::from_bits(wire.bits() & SERVER_AUTHORED.bits()))
    }

    /// Any horizontal direction bit: the client's `[unit+0x7cc] & 0xf` gate (`0x73d36d`).
    pub const ANY_MOVE: MoveFlags = DIRECTIONS;

    /// The low byte: forward, back, strafe, turn and pitch, the loot response's test.
    pub const STEERING: MoveFlags = MoveFlags::from_bits(0xff);

    /// The bits that get a mover integrated at all, 3.3.5a's `0xc010ff` (`0x6eb730`, and the
    /// kernel's moving set `0x987b50`): without one a mover keeps its last packet's pose. Swim,
    /// flight and the mode bits are not among them.
    pub const INTEGRATED: MoveFlags = STEERING.union(FALLING).union(ASCENDING).union(DESCENDING);

    /// The split test's move word for an upper-set id, `0x2e000ff` (`0x723f44`).
    pub const SPLIT_MOVE: MoveFlags = STEERING
        .union(SWIMMING)
        .union(ASCENDING)
        .union(DESCENDING)
        .union(FLYING);

    /// The split test's move word for a held cast, `0x2e0000f` (`0x723fe0`).
    pub const SPLIT_CAST_MOVE: MoveFlags = ANY_MOVE
        .union(SWIMMING)
        .union(ASCENDING)
        .union(DESCENDING)
        .union(FLYING);

    /// The bits that keep the turn latch off, `0x2e0100f`.
    pub const TURN_LATCH_VOID: MoveFlags = SPLIT_CAST_MOVE.union(FALLING);

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_masks_are_the_references_words() {
            assert_eq!(INTEGRATED.bits(), 0xc0_10ff);
            assert_eq!(SPLIT_MOVE.bits(), 0x2e0_00ff);
            assert_eq!(SPLIT_CAST_MOVE.bits(), 0x2e0_000f);
            assert_eq!(TURN_LATCH_VOID.bits(), 0x2e0_100f);
            assert!(!SERVER_AUTHORED.intersects(ON_TRANSPORT));
        }
    }
}

/// The rate (/s) the strafing yaw eases at. Not built: 12340's own turn, damped at rate 20
/// (`0x719660`) and blended out as the strafe ends (`0x73de0f`).
const STRAFE_BLEND_RATE: f32 = 17.26;

/// Ease the rendered yaw toward `aim + offset` through the aim-relative offset, which swings round
/// the front where the absolute shortest arc ties at the ±90° strafe flip.
pub(crate) fn ease_strafe_yaw(current_yaw: f32, aim: f32, offset: f32, dt: f32) -> f32 {
    let cur = super::wrap_pi(current_yaw - aim);
    let eased = cur + (offset - cur) * (1.0 - (-STRAFE_BLEND_RATE * dt).exp());
    super::wrap_pi(aim + eased)
}

/// The strafe body heading's offset from the aim: ±π/2, ±π/4 with forward or back, left positive,
/// mirrored while backpedaling. Both strafe bits give 0, as they cancel to no lateral motion, where
/// the client's fold keys on the left bit alone: an unobservable edge.
pub(crate) fn strafe_body_offset(flags: MoveFlags) -> f32 {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    let left = flags.intersects(move_flags::STRAFE_LEFT);
    let right = flags.intersects(move_flags::STRAFE_RIGHT);
    if left == right {
        return 0.0;
    }
    let diagonal = flags.intersects(move_flags::FORWARD | move_flags::BACKWARD);
    let magnitude = if diagonal { FRAC_PI_4 } else { FRAC_PI_2 };
    let back = flags.intersects(move_flags::BACKWARD);
    if left != back {
        magnitude
    } else {
        -magnitude
    }
}

/// The swim body pitch for every mover with a reported pitch: the reference's `Rz(facing)·Ry(2π −
/// pitch)` is `Ry(yaw)·Rx(pitch)` here, nose up positive, and only SWIMMING or FLYING with forward
/// or back pitches (the model animate, `0x71fd80`).
pub(crate) fn swim_body_rotation(yaw: f32, flags: MoveFlags, pitch: f32) -> Quat {
    if flags.intersects(move_flags::SWIMMING | move_flags::FLYING)
        && flags.intersects(move_flags::FORWARD | move_flags::BACKWARD)
    {
        Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch)
    } else {
        Quat::from_rotation_y(yaw)
    }
}

/// The active mover's swim/fly target pitch (`0x719b80`): a climb or dive is ±π/4, back inverted.
fn swim_pitch_target(flags: MoveFlags, pitch: f32) -> f32 {
    use std::f32::consts::FRAC_PI_4;
    if !flags.intersects(move_flags::FORWARD | move_flags::BACKWARD)
        || flags.intersects(move_flags::STRAFE_LEFT | move_flags::STRAFE_RIGHT)
    {
        return 0.0;
    }
    let back = if flags.intersects(move_flags::BACKWARD) {
        -1.0
    } else {
        1.0
    };
    if flags.intersects(move_flags::ASCENDING) {
        back * FRAC_PI_4
    } else if flags.intersects(move_flags::DESCENDING) {
        -back * FRAC_PI_4
    } else {
        pitch
    }
}

/// One frame of the active mover's eased swim/fly pitch (`0x719b80`, reset by `0x715810`).
pub(crate) fn ease_swim_pitch(smoothed: f32, flags: MoveFlags, pitch: f32, dt: f32) -> f32 {
    if !flags.intersects(move_flags::SWIMMING | move_flags::FLYING) {
        return 0.0;
    }
    let target = swim_pitch_target(flags, pitch);
    let gap = target - smoothed;
    if gap.abs() < 0.01 {
        return target;
    }
    smoothed + gap * dt.clamp(1.0 / 90.0, 0.05) * 4.0 * std::f32::consts::PI
}

/// The active mover's swim/fly body rotation: the reference's `Rz(facing)·Ry(2π − pitch)·Rx(roll)`
/// (`0x719b80`) is `Ry(yaw)·Rx(pitch)·Rz(−roll)` here, as its forward `+X` is `−Z`.
pub(crate) fn smoothed_swim_rotation(yaw: f32, pitch: f32, roll: f32) -> Quat {
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch) * Quat::from_rotation_z(-roll)
}

/// One frame of the active mover's eased fly bank (`0x719b80`): turn rate times −0.15, at
/// `elapsed * π/2` (×4 with no forward or back), clamped ±π/4, for a flyer alone. With no forward
/// or back it runs only while the bank or the pitch (`pitch_easing`) is unsettled, else it is
/// zeroed (`0x71fd80`, `0x715810`). `facing_delta` is this frame's wrapped yaw step.
pub(crate) fn ease_swim_roll(
    smoothed: f32,
    flags: MoveFlags,
    facing_delta: f32,
    dt: f32,
    pitch_easing: bool,
) -> f32 {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    if !flags.intersects(move_flags::FLYING) {
        return 0.0;
    }
    let hover = !flags.intersects(move_flags::FORWARD | move_flags::BACKWARD);
    if hover && smoothed == 0.0 && !pitch_easing {
        return 0.0;
    }
    let elapsed = dt.clamp(1.0 / 90.0, 0.05);
    let target = facing_delta / elapsed * -0.15;
    let mut rate = elapsed * FRAC_PI_2;
    if hover {
        rate *= 4.0;
    }
    let roll = (smoothed + (target - smoothed) * rate.clamp(0.0, 1.0)).clamp(-FRAC_PI_4, FRAC_PI_4);
    if hover && !pitch_easing && (roll - target).abs() <= 0.01 {
        return 0.0;
    }
    roll
}

/// The per-frame movement state the selector reads.
#[derive(Component, Clone, Copy, Default)]
#[component(storage = "SparseSet")]
#[require(crate::net::MoveEventCue)]
pub(crate) struct MovementState {
    /// Live directional speed (yd/s); for a swimmer the flag-scalar swim speed whatever its pitch.
    pub(crate) speed: f32,
    /// The speed the flags move the unit at (`0x987570`), what the gait picks and rates by; `None`
    /// where `speed` is already that.
    pub(crate) base_speed: Option<f32>,
    /// Vertical speed (yd/s, up).
    pub(crate) vertical_speed: f32,
    /// What the movement block says of the air; `None` where no block moves the unit.
    pub(crate) air: Option<AirState>,
    /// `MOVEMENTFLAGS` ([`move_flags`]).
    pub(crate) flags: MoveFlags,
    /// `UNIT_FIELD_BYTES_1` byte 0: 0 Stand, 1 Sit, 3 Sleep, 4/5/6 chair low/medium/high, 8 Kneel.
    pub(crate) stand_state: u8,
    /// The CREEP bit, stamped from the unit's own descriptor every frame, self included.
    pub(crate) stealthed: bool,
    /// On a flying server spline (a taxi): the selector plays Fly 135 on its Flying bit 0x200;
    /// [`unify`] stamps it from the live [`Spline`].
    pub(crate) flying: bool,
    /// What started the fall under way, `None` for a step-off or on the ground. The landing itself is
    /// told ([`super::move_event::Landed`]).
    pub(crate) fall: Option<FallStart>,
    /// A path walk's or a watched creature's own moves and swim, which no packet announces: a change
    /// is its start, its end (`0x6eb1f5`) or the swim's (`0x73ede4`, `0x73ef06`); `None` off one.
    pub(crate) path: Option<MoveFlags>,
}

/// What a movement block says of a unit in the air, past its flags.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct AirState {
    /// The fall stage reads the unit falling (`0x723350`).
    pub(crate) falls: bool,
    /// Gravity is off, by the flag, the second word or a flying path (`0x71c733`-`0x71c75f`).
    pub(crate) gravity_off: bool,
}

impl AirState {
    pub(crate) fn of(b: &benilla_movement::block::MoveBlock) -> Self {
        Self {
            falls: b.airborne(),
            gravity_off: b.gravity_off(),
        }
    }

    /// The state with gravity off by `more` too: a flying path or a granted flag the block lacks.
    fn lifted(self, more: bool) -> Self {
        Self {
            gravity_off: self.gravity_off || more,
            ..self
        }
    }
}

/// The flags with a base speed (`0x98757c`): the directions, the ascent and the descent.
const BASE_MOVING: MoveFlags = MoveFlags::from_bits(0x00c0_000f);

impl MovementState {
    /// The base speed (`0x987570`): the flags' speed slot or the path's speed, never what a slope or a
    /// wall leaves of it.
    pub(super) fn base_speed(&self) -> f32 {
        self.base_speed.unwrap_or(self.speed)
    }

    /// The base speed a locomotion play is rated by, `None` with no moving bit (`0x7388d6`).
    pub(super) fn rated_speed(&self) -> Option<f32> {
        self.flags
            .intersects(BASE_MOVING)
            .then(|| self.base_speed())
    }

    /// Whether the unit moves at a walking pace (`0x716fa0`): twice its `walk` speed is not below
    /// its base speed, an unordered compare counting as below.
    pub(super) fn walk_paced(&self, walk: f32) -> bool {
        2.0 * walk >= self.base_speed()
    }

    /// The air state; where no block says, a fall that started with a vertical speed (`0x723363`) or
    /// is far falls.
    pub(crate) fn air(&self) -> AirState {
        self.air.unwrap_or_else(|| AirState {
            falls: self.flags.intersects(move_flags::FALLING)
                && (self.fall.is_some() || self.flags.intersects(move_flags::FALLING_FAR)),
            gravity_off: self.flying || self.flags.intersects(move_flags::DISABLE_GRAVITY),
        })
    }

    /// Whether the unit is held off the ground (`0x71c6c0`): gravity off or hovering.
    pub(super) fn hovers(&self) -> bool {
        self.air().gravity_off || self.flags.intersects(move_flags::HOVER)
    }

    /// Whether the unit is off the ground (`0x71c720`): held off it, swimming or flying.
    pub(crate) fn off_the_ground(&self) -> bool {
        self.hovers()
            || self
                .flags
                .intersects(move_flags::SWIMMING | move_flags::FLYING)
    }
}

/// What started a fall that began with a vertical speed, which its animations follow.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FallStart {
    /// The jump event, which plays JumpStart 37 (`0x73ed7b`), told apart by its time or its
    /// path's id.
    Jump(u32),
    /// A knockback's launch, which plays Fall 40 at once (`0x73eda7`), told apart by its time or its
    /// path's id.
    Knockback(u32),
    /// A speed with no event, as on a unit first seen in mid-jump: the pose holds, and the landing
    /// still plays its pick (`0x73d320`).
    Speed,
}

impl FallStart {
    /// The start of the fall `b` is in after its moves, a parabolic path's arc one too (`0x7233a1`),
    /// `held` being what their events left.
    pub(crate) fn of(held: Option<Self>, b: &benilla_movement::block::MoveBlock) -> Option<Self> {
        if b.flags & benilla_movement::flags::FALLING == 0 && !b.on_parabola() {
            return None;
        }
        held.or_else(|| b.falls_with_speed().then_some(Self::Speed))
    }
}

/// A bracketed animation state: an enter one-shot, then a loop. A pose's way up is [`stand_pick`]'s.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Special {
    /// JumpStart (37), armed directly by `MSG_MOVE_JUMP`, then the Jump (38) hang once 37's clip
    /// ends; a step-off fall never enters here.
    Jump,
    /// The Fall (40) loop from the tick FALLING_FAR latches, with no enter one-shot.
    Fall,
    /// A stand-state pose (1 Sit, 3 Sleep, 8 Kneel): down, loop, up.
    Pose(u8),
}

impl Special {
    /// Whether it is a time in the air, which a landing ends.
    pub(super) fn is_arc(self) -> bool {
        matches!(self, Self::Jump | Self::Fall)
    }

    /// The entry one-shot; Fall has none, so its arm here is unreachable.
    pub(super) fn enter(self) -> u16 {
        match self {
            Special::Jump => 37,
            Special::Fall => 40,
            Special::Pose(1) => 96,
            Special::Pose(3) => 99,
            Special::Pose(8) => 114,
            Special::Pose(_) => STAND,
        }
    }
    /// The looping middle.
    pub(super) fn loop_id(self) -> u16 {
        match self {
            Special::Jump => 38,
            Special::Fall => 40,
            Special::Pose(1) => 97,
            Special::Pose(3) => 100,
            Special::Pose(8) => 115,
            Special::Pose(_) => STAND,
        }
    }
}

/// The landing one-shot at touchdown (`0x73d358`-`0x73d3c1`): JumpEnd 39 stopped, none swimming,
/// flying, backpedaling, walking or at a walking pace, else JumpLandRun 187. A root lands in 39: one
/// taken in a fall waits for its end (`0x98c50d`) and drops the moves ahead of the landing
/// (`0x9884b8`); one on a path is set at once (`0x98c504`), and the path's stop lands (`0x6eae9c`).
pub(super) fn jump_land_pick(state: &MovementState, walk: f32) -> Option<u16> {
    use move_flags::*;
    let flags = state.flags;
    if flags.intersects(SWIMMING | FLYING) {
        None
    } else if !flags.intersects(ANY_MOVE) {
        Some(39)
    } else if !flags.intersects(BACKWARD | WALKING) && !state.walk_paced(walk) {
        Some(187)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mode {
    /// Cross-faded ground/swim gaits + idle.
    Gait,
    /// Playing a Special's enter one-shot; settles into its loop when the one-shot finishes.
    Entering(Special),
    /// Looping a Special until its condition clears.
    Looping(Special),
    /// The jump landing ([`jump_land_pick`]): JumpLandRun (187) sets no hold bit, so any re-pick
    /// event (`0x73ac30`) cuts it; JumpEnd (39) cuts on a `0x40f` change, an approximation of
    /// its hold bit `0x4` (`0x7380c2`; #2060). It plays through to Gait when its clip ends.
    Land { id: u16, flags: MoveFlags },
    /// An action one-shot full-body on bone 0 (standing, or a mid-air cast or emote); `under` is
    /// the Special it replaced. Its end (`0x73ba72`) and a move event (`0x73ed10`) re-pick, mid-air to
    /// Fall 40 (`0x724266`).
    Swing { id: u16, under: Option<Special> },
}

/// The ids a unit in [`Mode::Gait`] tries, most specific first: the chain without its Special
/// states. `ready` is the engaged idle, which locomotion outranks.
///
/// The pick without a state emote, which [`base_candidates`] adds.
pub(super) fn gait_candidates(
    state: &MovementState,
    walk_speed: f32,
    ready: Option<u16>,
    ranged_load: Option<u16>,
) -> &'static [u16] {
    claimed_candidates(state, walk_speed, ready, ranged_load)
        .unwrap_or_else(|| idle_fallback(state))
}

/// What the base picks: a fixed candidate list, or the unit's emote state's loop, Stand behind it.
pub(super) enum BaseCands {
    Fixed(&'static [u16]),
    State([u16; 2]),
}

impl BaseCands {
    pub(super) fn as_slice(&self) -> &[u16] {
        match self {
            Self::Fixed(c) => c,
            Self::State(c) => c,
        }
    }
}

/// The full pick of the chain in its byte order: the resolvers [`claimed_candidates`] covers, then
/// the state-emote resolver, then the idle fallback. `state_anim` is the resolver's verdict
/// ([`state_emote_anim`]); a set state claims the base over the swim idle, the prowl idle and
/// Stand, so `/stand`'s state 26 holds Stand against both until the unit moves.
pub(super) fn base_candidates(
    state: &MovementState,
    walk_speed: f32,
    ready: Option<u16>,
    ranged_load: Option<u16>,
    state_anim: Option<u16>,
) -> BaseCands {
    if let Some(c) = claimed_candidates(state, walk_speed, ready, ranged_load) {
        return BaseCands::Fixed(c);
    }
    match state_anim {
        Some(anim) => BaseCands::State([anim, STAND]),
        None => BaseCands::Fixed(idle_fallback(state)),
    }
}

/// The idle fallback, the chain's last resolver (`0x71e340`): the swim idle on `SWIMMING` or
/// `FLYING`, else the prowl idle, else Hover (193) for a body held off the ground
/// ([`MovementState::hovers`]), else Stand.
pub(super) fn idle_fallback(state: &MovementState) -> &'static [u16] {
    if state
        .flags
        .intersects(move_flags::SWIMMING | move_flags::FLYING)
    {
        &[41, 0]
    } else if state.stealthed {
        &[STEALTH_STAND, STAND]
    } else if state.hovers() {
        &[HOVER, STAND]
    } else {
        &[STAND]
    }
}

/// `0x71dcc0`: whether a latched special idle holds a caster's missiles: a spell-cast behavior
/// (Spell, SpellCast, SpellCastArea, SpellCastDirected, SpellCastOmni, `0x71d380`) or a ranged
/// attack's (AttackBow, AttackRifle, AttackThrown), read off the row's BehaviorID.
pub(crate) fn is_special_idle_anim(
    id: u16,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
) -> bool {
    let behavior = catalog.and_then(|c| c.behavior(id)).unwrap_or(id);
    matches!(behavior, 2 | 32 | 33 | 53 | 54 | 46 | 49 | 107)
}

/// Hover (193), the idle of a body held off the ground.
pub(crate) const HOVER: u16 = 193;

/// The resolvers ahead of the state-emote resolver, `None` where none claims the base. The
/// locomotion resolver (`0x717050`) runs on `[unit+0x7cc] & 0xf` alone, so a stationary swimmer is
/// not its: it falls through the standing resolvers to the swim idle in [`idle_fallback`].
fn claimed_candidates(
    state: &MovementState,
    walk_speed: f32,
    ready: Option<u16>,
    ranged_load: Option<u16>,
) -> Option<&'static [u16]> {
    use move_flags::*;
    let f = state.flags;
    // A flyer is a swimmer to every arm here (`0x717050`); a flying mount's flight cycles sit in
    // the swim slots.
    let swimming = f.intersects(SWIMMING | FLYING);
    // Swimming locomotion: strafe, then backward, then forward, whatever the turn (`0x7170ab`).
    if swimming && f.intersects(ANY_MOVE) {
        return Some(if f.intersects(STRAFE_LEFT) {
            &[43, 42, 41, 0]
        } else if f.intersects(STRAFE_RIGHT) {
            &[44, 42, 41, 0]
        } else if f.intersects(BACKWARD) {
            &[45, 41, 0]
        } else {
            &[42, 41, 0]
        });
    }
    // A flying spline, the taxi: Fly 135 ahead of backward and speed, with a move set (`0x71705d`).
    if state.flying && f.intersects(ANY_MOVE) {
        return Some(&[135, 0]);
    }
    // Backward dominates strafe (`[unit+0x7cc] & 2` → WalkBackwards 13).
    if f.intersects(BACKWARD) {
        return Some(&[13, 4, 0]);
    }
    // Stealthed and moving, the prowl; Walk is row 119's AnimationData fallback.
    if state.stealthed && f.intersects(ANY_MOVE) {
        return Some(&[STEALTH_WALK, 4, 0]);
    }
    // Ground gaits by the base speed (`0x717150`-`0x717187`): Sprint at 11 and above, Run above twice
    // walk, else Walk. Strafe takes these too: the reference has no ground strafe branch.
    if f.intersects(ANY_MOVE) {
        let s = state.base_speed();
        return Some(if s >= FAST_RUN_SPEED {
            &[143, 5, 4, 0]
        } else if !walks(s, walk_speed) {
            &[5, 4, 0]
        } else {
            &[4, 0]
        });
    }
    // Standing and engaged: the Ready idle, gated on engagement, not the sheath; a swimmer's is the
    // swim idle (`0x71e0d0`). A hovering body whose pick lands on ReadyUnarmed (25) hovers instead
    // (`0x738cc7` -> `0x71df30`). It outranks the shuffle (`0x7245f7` ahead of `0x72460b`).
    if let Some(r) = ready {
        let hovers = state.hovers();
        return Some(match r {
            _ if swimming => &[41, 0],
            26 if hovers => &[26, self::HOVER, STAND],
            27 if hovers => &[27, self::HOVER, STAND],
            28 if hovers => &[28, self::HOVER, STAND],
            _ if hovers => &[self::HOVER, STAND],
            26 => &[26, 25, 0],
            27 => &[27, 25, 0],
            28 => &[28, 25, 0],
            _ => &[25, 0],
        });
    }
    // Turning in place, behind the Ready idle (`0x7245f7`, then `0x72460b`): the shuffle (11 left, 12
    // right), on the ground alone (`0x71deae`).
    if !state.off_the_ground() && f.intersects(LEFT) {
        return Some(&[SHUFFLE_LEFT, STAND]);
    }
    if !state.off_the_ground() && f.intersects(RIGHT) {
        return Some(&[SHUFFLE_RIGHT, STAND]);
    }
    // Auto-repeat in the ranged stance, ahead of the chair loops.
    if let Some(l) = ranged_load {
        // A finished Load becomes its Hold through the completion dispatch; each Hold falls back to
        // its Load, so a model without it holds full draw.
        return Some(match l {
            105 => &[105, 25, 0],
            106 => &[106, 25, 0],
            109 => &[109, 105, 25, 0],
            110 => &[110, 106, 25, 0],
            111 => &[111, 25, 0],
            112 => &[112, 25, 0],
            _ => &[25, 0],
        });
    }
    // Standing: a chair loop (4/5/6); state 2 (`SIT_CHAIR`) writes no override in the reference
    // (its row declines), so it falls through.
    match state.stand_state {
        4 => Some(&[102, 0]),
        5 => Some(&[103, 0]),
        6 => Some(&[104, 0]),
        _ => None,
    }
}

/// The stand-state stage (`0x71e1f0`) from the state `prev` the last pick stored, `torso` playing:
/// `None` where it does not claim the pick, `Some(None)` where it claims it with no anim.
pub(super) fn stand_pick(
    prev: u8,
    stand: u8,
    torso: Option<u16>,
    swimming: bool,
    has_death_start: bool,
) -> Option<Option<u16>> {
    let from_stand = prev == 0;
    Some(Some(match stand {
        // `0x71e2d3`: the way up.
        0 => match prev {
            1 => 98,
            3 => 101,
            8 => 116,
            _ => return None,
        },
        1 if from_stand || torso == Some(96) => 96, // `0x71e22a`
        1 => 97,
        3 => 99 + u16::from(!from_stand),    // `0x71e24d`
        4..=6 => 98 + u16::from(stand),      // `0x71e27a`-`0x71e288`
        7 if prev == 7 => return Some(None), // `0x71e29f`
        7 if swimming => 132,
        7 if has_death_start => 472,
        7 => 6,
        8 => 114 + u16::from(!from_stand), // `0x71e28f`
        _ => return None,
    }))
}

/// Whether a stand-state pick is a way down or up or a fall dead, played once.
pub(super) fn is_stand_change(id: u16) -> bool {
    matches!(id, 6 | 96 | 98 | 99 | 101 | 114 | 116 | 132 | 472)
}

/// The local auto-repeat standing idle by the ranged item's subclass (`0x714f90`).
pub(super) fn ranged_load_anim(ranged: Option<(u8, u8)>) -> u16 {
    match ranged {
        Some((2, 2)) => 105,           // Bow → LoadBow
        Some((2, 3) | (2, 18)) => 106, // Gun / Crossbow → LoadRifle
        Some((2, 16)) => 112,          // Thrown → LoadThrown
        Some((2, 19)) => 111,          // Wand → HoldThrown
        _ => 25,                       // no/odd ranged item → ReadyUnarmed
    }
}

/// Whether `id` is a ranged Load clip, played once to full draw rather than looped.
pub(super) fn is_ranged_load(id: u16) -> bool {
    matches!(id, 105 | 106 | 112)
}

/// The Hold a finished ranged Load becomes, unconditionally; the `[+0xa38] & 0x400` test
/// (`0x73b85d`, `0x73b89e`) is the Hold's own re-arm. The Hold alone in the cycle is authored as a
/// loop.
pub(super) fn ranged_hold_anim(load: u16) -> u16 {
    match load {
        105 => 109,       // LoadBow → HoldBow
        106 => 110,       // LoadRifle → HoldRifle
        112 | 111 => 111, // LoadThrown → HoldThrown; the wand's hold re-arms itself
        other => other,
    }
}

/// Whether the drawn ranged idle owns the standing pose: the reference's ranged-idle resolver
/// claims on sheath CUR == 2 and the auto-repeat bit `[+0xa38] & 0x200` (`0x714fa6`) alone, a bit
/// only the local cast-send sets. `0x400` ([`super::RangedHold`]) is not tested here, only by the
/// completion dispatcher's Hold sustain.
pub(super) fn ranged_idle_gate(auto_repeat: bool, sheath_cur: Option<u8>) -> bool {
    sheath_cur == Some(2) && auto_repeat
}

/// The victim's defense reaction (`$CPP`). A parry (`0x73b050`) picks by the mainhand weapon
/// through the table at `0x73b128`: ParryUnarmed with none in hand or the unit's sheath byte at 0,
/// a two-hander's Parry1H beside anything in the off hand, and no clip for a ranged subclass.
pub(super) fn defense_anim(
    victim_state: u32,
    main: Option<(u8, u8)>,
    off: Option<(u8, u8)>,
    drawn: bool,
) -> Option<u16> {
    match victim_state {
        2 | 8 => Some(30), // DODGE / DEFLECTS → Dodge
        5 => Some(24),     // BLOCKS → ShieldBlock
        3 => match main {
            Some((2, sub)) if drawn => match sub {
                0 | 4 | 7 | 0xb | 0xe | 0xf | 0x14 => Some(21), // 1H, misc, dagger, fishing pole
                1 | 5 | 8 | 0xc if off.is_some() => Some(21),
                1 | 5 | 8 | 0xc => Some(22), // 2H family
                6 | 0xa | 0x11 => Some(23),  // polearm / staff / spear
                0xd => Some(20),             // fist → ParryUnarmed
                _ => None,
            },
            _ => Some(20),
        },
        _ => None,
    }
}

/// The animation play's Special remap (`0x7385c0`, `0x73870a`): Special1H/2H (57/58) becomes
/// SpecialUnarmed (118) with both hands empty, Special2H with a two-handed mainhand and an empty
/// offhand, else Special1H.
pub(super) fn special_anim(id: u16, main: Option<(u8, u8)>, off: Option<(u8, u8)>) -> u16 {
    if !matches!(id, 57 | 58) {
        return id;
    }
    match (main, off) {
        (None, None) => 118,
        (Some(m), None) if is_two_handed(m) => 58,
        _ => 57,
    }
}

/// A two-handed weapon (`0x714c80`, byte table `0x714cc0`): 2H axe, 2H mace, polearm, 2H sword,
/// staff, 2H exotic, spear and fishing pole.
fn is_two_handed((class, subclass): (u8, u8)) -> bool {
    class == 2 && matches!(subclass, 1 | 5 | 6 | 8 | 10 | 12 | 17 | 20)
}

/// The melee swing one-shot ids, the only clips the whiff slow-down touches on the overlay.
pub(super) fn is_swing_id(id: u16) -> bool {
    matches!(id, 16..=19 | 85 | 87 | 88 | 117)
}

/// The melee set (`0x71d590`): a combat clip requested over another is not armed; the playing
/// one's rate doubles and the request defers.
pub(super) fn is_combat_anim(id: u16) -> bool {
    matches!(id, 10 | 16..=24 | 30 | 36 | 57..=59 | 85..=88 | 95 | 117 | 118 | 170..=179 | 212)
}

/// The client's CAST classifier (`0x71d380`); with [`is_combat_anim`] it is the transplant test: a
/// locomotion request lifts such a bone-0 clip to the key bone, not replacing it.
pub(super) fn is_cast_anim(id: u16) -> bool {
    matches!(id, 2 | 32 | 33 | 53 | 54)
}

/// The emotes (`0x71d940`), by BehaviorID.
pub(super) fn is_emote_anim(behavior: u16) -> bool {
    matches!(behavior,
        60..=74 | 76..=78 | 80..=84 | 113 | 136..=138 | 178 | 185 | 186 | 195)
}

/// The Ready idles (`0x71dae0`), by BehaviorID.
pub(super) fn is_ready_anim(behavior: u16) -> bool {
    matches!(behavior, 25..=29)
}

/// The precast holds (`0x71d410`), by BehaviorID.
pub(super) fn is_precast_anim(behavior: u16) -> bool {
    matches!(behavior, 51 | 52)
}

/// Whether the key bone's `torso` goes down to bone 0 in place of the unsplit `request`: a melee or a
/// Ready anim for a Ready idle or Stand (`0x739020`-`0x739038`), a cast or a precast for those and a
/// precast (`0x73903a`-`0x739061`).
pub(super) fn goes_down(
    torso: u16,
    request: u16,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
) -> bool {
    let (on, asked) = (behavior_of(torso, catalog), behavior_of(request, catalog));
    let idles = request == STAND || is_ready_anim(asked);
    (is_combat_anim(on) || is_ready_anim(on)) && idles
        || (is_cast_anim(on) || is_precast_anim(on)) && (idles || is_precast_anim(asked))
}

/// The state-emote resolver's verdict (`0x7171c0`): the row's `AnimID` for the unit's
/// `UNIT_NPC_EMOTESTATE`, `None` when it passes over. A state with no row passes over, a row whose
/// `AnimID` is 0 claims the base for Stand (stores `row+8` as it is), and the current interact NPC
/// passes over a row whose `EmoteFlags` carry `EMOTE_FLAG_INTERACTION`, so a vendor stops hammering
/// while his window is open.
pub(super) fn state_emote_anim(
    state: u32,
    anim: Option<u32>,
    flags: Option<u32>,
    interacting: bool,
) -> Option<u16> {
    if state == 0 || (interacting && flags? & benilla_formats::EMOTE_FLAG_INTERACTION != 0) {
        return None;
    }
    anim.map(|a| a as u16)
}

/// The mainhand swing id; anything but an equipped melee weapon swings unarmed (16).
pub(super) fn swing_anim_main(wielded: Option<(u8, u8)>) -> u16 {
    match wielded {
        Some((2, sub)) => match sub {
            0x0 | 0x4 | 0x7 | 0xb | 0xe => 17, // Attack1H: 1H axe/mace/sword/exotic/misc
            0x1 | 0x5 | 0x8 | 0xc => 18,       // Attack2H: 2H axe/mace/sword/exotic
            0x6 | 0xa | 0x11 | 0x14 => 19,     // Attack2HL: polearm/staff/spear/fishing pole
            0xf => 85,                         // Attack1HPierce: dagger
            _ => 16,                           // AttackUnarmed: fist/ranged/wand/obsolete/unknown
        },
        _ => 16,
    }
}

/// The offhand swing id (HitInfo bit `0x4`): dagger 88, any other weapon 87, otherwise 117.
pub(super) fn swing_anim_off(wielded: Option<(u8, u8)>) -> u16 {
    match wielded {
        Some((2, 0xf)) => 88,
        Some((2, _)) => 87,
        _ => 117,
    }
}

/// The draw/stow clip by sheath type: HipSheath 90 for 3 and 7, else 89.
pub(super) fn sheath_clip(sheath_type: u8) -> u16 {
    if (1u32 << (sheath_type & 0x1f)) & 0x88 != 0 {
        90
    } else {
        89
    }
}

/// The ranged anims no weapon flag moves while ranged-drawn (`0x71d2e0`, its table at `0x71d334`).
const SHEATH_RANGED_EXEMPT: [u16; 10] = [46, 49, 105, 106, 107, 108, 109, 110, 111, 112];

/// A clip's WeaponFlags under a play that keeps the weapons out: no `& 4` stow, and no `& 0x10`
/// stow unless ranged-drawn (`0x738180`).
pub(super) fn kept_weapon_flags(weapon_flags: u32, cur: u8, keeps: bool) -> u32 {
    match (keeps, cur) {
        (false, _) => weapon_flags,
        (true, 2) => weapon_flags & !4,
        (true, _) => weapon_flags & !(4 | 0x10),
    }
}

/// The per-animation sheath reconcile: the state the clip's WeaponFlags force, first match winning,
/// each a snap. `& 4` stows; mounted stows on every recompute and dismount restores nothing
/// (inferred); `& 0x10` stows and `& 0x20` draws melee (`0x7382bf`, `0x7382c7`), bar the ranged
/// exemptions while ranged-drawn; engaged draws melee unless ranged-drawn; else a remote unit takes
/// the server's byte, unless ranged-drawn too: that leg ends without reading it (`0x73825c`,
/// `0x738437`).
pub(super) fn reconcile_sheath(
    cur: u8,
    anim: u16,
    weapon_flags: u32,
    engaged: bool,
    local: bool,
    server_byte: u8,
    mounted: bool,
) -> Option<u8> {
    if weapon_flags & 4 != 0 {
        return Some(0);
    }
    if mounted {
        return Some(0);
    }
    if cur == 2 {
        if !SHEATH_RANGED_EXEMPT.contains(&anim) {
            if weapon_flags & 0x10 != 0 {
                return Some(0);
            }
            if weapon_flags & 0x20 != 0 {
                return Some(1);
            }
        }
        return None;
    }
    if weapon_flags & 0x10 != 0 {
        return Some(0);
    }
    if engaged || weapon_flags & 0x20 != 0 {
        return Some(1);
    }
    if !local && cur != server_byte {
        return Some(server_byte);
    }
    None
}

/// Whether a base arm's classifiers hold (`0x737f00`-`0x737f4f`): an auto-attack target, a cast or
/// channel held, or a cast or precast (`0x71dc70`), melee or ready (`0x71dd30`) clip leaving.
pub(super) fn arm_forces_head(engaged: bool, casting: bool, outgoing: u16) -> bool {
    engaged
        || casting
        || is_cast_anim(outgoing)
        || is_combat_anim(outgoing)
        || matches!(outgoing, 25..=29 | 51 | 52)
}

/// Whether an arm of `id` takes the head variation: under the classifiers, a Stand or a
/// ready-behaviour (25 to 29) id only; every other arm rolls (`0x737f51`-`0x737f83`).
pub(super) fn takes_head(
    relaxed: bool,
    id: u16,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
) -> bool {
    !relaxed && (id == 0 || (25..=29).contains(&behavior_of(id, catalog)))
}

/// The anims a kit lays as a flinch (`0x71d510`), by BehaviorID: 8 to 10.
pub(super) fn is_wound_anim(id: u16, catalog: Option<&benilla_formats::AnimDataCatalog>) -> bool {
    matches!(behavior_of(id, catalog), 8..=10)
}

/// The wound flinch (`0x736640`): crit CombatCritical, engaged CombatWound, else StandWound.
pub(super) fn wound_anim(hit_info: u32, engaged: bool) -> u16 {
    if hit_info & benilla_protocol::messages::hit_info::CRIT != 0 {
        10 // CombatCritical
    } else if engaged {
        9 // CombatWound
    } else {
        8 // StandWound
    }
}

/// Whether the wound overlay takes the full body rather than the upper body (`0x736640`): any id
/// over Stand or a ready stance (25–29) on bone 0 (`0x7366c6`-`0x7366d8`; `base_anim` is the armed
/// id, so mid-swing it masks), or StandWound (8) on a unit that [`wound_stands`].
pub(super) fn wound_full_body(id: u16, base_anim: u16, stands: bool) -> bool {
    matches!(base_anim, STAND | 25..=29) || (id == 8 && stands)
}

/// StandWound's own full-body test (`0x73673f`-`0x736784`): unmounted, none of the move, fall,
/// swim, fly, ascend and descend bits (`0x2e0100f`), not hovering, and neither sitting nor in a
/// chair (`0x716190`).
pub(super) fn wound_stands(state: &MovementState, mounted: bool) -> bool {
    !mounted
        && !state
            .flags
            .intersects(move_flags::SPLIT_CAST_MOVE | move_flags::FALLING)
        && !state.hovers()
        && !matches!(state.stand_state, 1 | 4..=6)
}

/// The wound overlay's amplitude λ₀, `+0x108 = 0.75` on op4's `linkFlag = 0` path: the flinch peaks
/// at 75%, never fully replacing the pose.
pub(super) const WOUND_AMPLITUDE: f32 = 0.75;

/// The wound overlay's graph weight: the client blends by `λ = (3 − 2t)·t² · λ₀`, `t` the fraction
/// of the window left, and Bevy's normalized blend lands on λ at `w = others · λ/(1 − λ)`, `others`
/// the weight of the rest of the subtree (so `w ≤ 3·others`).
pub(super) fn wound_weight(remaining_frac: f32, others: f32) -> f32 {
    let t = remaining_frac.clamp(0.0, 1.0);
    let lambda = (3.0 - 2.0 * t) * t * t * WOUND_AMPLITUDE;
    others * lambda / (1.0 - lambda)
}

/// The client's per-bone blend weight at amplitude 1, `t` the fraction left: the 150 ms
/// fade-to-rest and the blended re-arm.
///
/// 12340 has one cross-fade, per bone, for every model in every scene, a world unit's and a model
/// frame's alike: each frame the bone's animate sets `λ = (3 − 2t)·t²·λ₀`, `t` the window left
/// `(end − now)·rate` clamped to `[0, 1]` (`0x82f71e`-`0x82f771`, into `[blk+0xa8]`), and `λ = 0`
/// once the window ran out or the secondary track is the primary's own (`0x82f70a`-`0x82f71c`).
pub(crate) fn blend_lambda(remaining_frac: f32) -> f32 {
    let t = remaining_frac.clamp(0.0, 1.0);
    (3.0 - 2.0 * t) * t * t
}

/// Whether a blended arm leaves a running cross-fade as it is: the arm computes the running
/// window's λ and, above one half, keeps the old secondary and its window, so only the primary
/// changes; at or below one half the live primary is copied into the secondary and a new window
/// opens over the incoming sequence's `blendTime` (`0x826c95`-`0x826d45`, the same test in
/// `0x832a06`-`0x832a17`). Every arm that cross-fades meets this one rule.
pub(crate) fn keeps_running_fade(lambda: f32) -> bool {
    lambda > 0.5
}

/// The engaged idle (`0x714dd0`) by the mainhand weapon, else the offhand one: fist, dagger and
/// fishing pole ready as 1H, and so does a two-hander beside anything in the off hand (`0x714e20`).
pub(super) fn ready_anim(main: Option<(u8, u8)>, off: Option<(u8, u8)>) -> u16 {
    match main.filter(|w| w.0 == 2).or(off) {
        Some((2, sub)) => match sub {
            0x0 | 0x4 | 0x7 | 0xb | 0xd | 0xe | 0xf | 0x14 => 26, // Ready1H
            0x1 | 0x5 | 0x8 | 0xc if off.is_some() => 26,
            0x1 | 0x5 | 0x8 | 0xc => 27, // Ready2H
            0x6 | 0xa | 0x11 => 28,      // Ready2HL
            _ => 25,                     // ReadyUnarmed: ranged/obsolete/unknown
        },
        _ => 25,
    }
}

/// The unit's Special: airborne (`0x724200`), Fall once FALLING_FAR latches or from a knockback's
/// launch, else Jump from a jump event (any other fall keeps its gait); still and sitting, sleeping
/// or kneeling, a Pose.
pub(super) fn current_special(mv: &MovementState) -> Option<Special> {
    if mv.flags.intersects(move_flags::FALLING) {
        match mv.fall {
            _ if mv.flags.intersects(move_flags::FALLING_FAR) => Some(Special::Fall),
            Some(FallStart::Knockback(_)) => Some(Special::Fall),
            Some(FallStart::Jump(_)) => Some(Special::Jump),
            Some(FallStart::Speed) | None => None,
        }
    } else if !mv.flags.intersects(move_flags::ANY_MOVE) && matches!(mv.stand_state, 1 | 3 | 8) {
        Some(Special::Pose(mv.stand_state))
    } else {
        None
    }
}

/// Where a requested one-shot is routed this play (the route flag `esi`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum OneShotRoute {
    /// The SpineLow overlay ([`AnimClip::upper_node`]): the torso plays it, the legs keep the base.
    Masked,
    /// The base track (bone 0): the clip replaces the base, legs included, as authored.
    FullBody,
}

/// The BehaviorID a resolved id routes by (`AnimationData` `row+0x18`, `0x7176b0`), so a tier
/// variant routes as its base id; the id itself until `AnimationData.dbc` loads.
pub(super) fn behavior_of(id: u16, catalog: Option<&benilla_formats::AnimDataCatalog>) -> u16 {
    catalog.and_then(|c| c.behavior(id)).unwrap_or(id)
}

/// The airborne anims (`0x71dc20`), by BehaviorID: 37-40 and 467.
pub(super) fn is_airborne(behavior: u16) -> bool {
    matches!(behavior, 37..=40 | 467)
}

/// The upper set (`0x71d800`), the BehaviorIDs that may play on the key bone.
pub(super) fn is_upper_set(behavior: u16) -> bool {
    matches!(behavior,
        2 | 8..=10 | 14..=36 | 46..=49 | 51..=74 | 76..=78 | 80..=90 | 105..=113 | 117 | 118
        | 122..=125 | 128..=130 | 133 | 134 | 136..=138 | 153..=156 | 185 | 186 | 195
        | 213..=222 | 225)
}

/// The full set (`0x71d6b0`), the BehaviorIDs a mounted rider's request sends to the mount model.
fn is_full_set(behavior: u16) -> bool {
    matches!(behavior,
        0 | 1 | 3..=6 | 8..=13 | 37..=45 | 92..=95 | 119 | 120 | 127 | 131 | 132 | 135 | 143 | 187
        | 193)
}

/// Where a request goes while the unit has a mount model: a full-set id to the mount; only an id
/// outside the full set and inside the upper set takes the rider's key bone (`0x738b07`-`0x738b1b`);
/// anything else goes nowhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct MountedRoute {
    pub(super) mount: bool,
    pub(super) rider_upper: bool,
}

pub(super) fn route_mounted(behavior: u16) -> MountedRoute {
    let mount = is_full_set(behavior);
    MountedRoute {
        mount,
        rider_upper: !mount && is_upper_set(behavior),
    }
}

/// A dead or dying anim by its row's BehaviorID (`0x71dde0`); an id with no row is neither.
pub(super) fn is_dead_or_dying(
    id: u16,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
) -> bool {
    catalog
        .and_then(|c| c.behavior(id))
        .is_some_and(is_death_behavior)
}

/// The death set (`0x71dde0`), by BehaviorID.
pub(super) fn is_death_behavior(behavior: u16) -> bool {
    matches!(behavior, 1 | 6 | 131 | 132 | 466..=468 | 472)
}

/// The birth set (`0x71db20`), by BehaviorID: Birth, Submerge and Submerged.
pub(super) fn is_birth_behavior(behavior: u16) -> bool {
    matches!(behavior, BIRTH | SUBMERGE | SUBMERGED)
}

/// The first dying kit flagged `0x4` names the dead pose, played raw (`0x724185`); its other bits
/// never leave the pick.
pub(super) fn raw_death_kit(kits: &[super::KitAnim]) -> Option<u16> {
    kits.iter()
        .find(|k| k.play.0 & super::AnimPlayFlags::RAW != 0)
        .map(|k| k.anim_id)
}

/// A display swap's replay flags (`0x73e7c6`): the dying kits' bits gathered up to the first
/// flagged `0x4` or `0x8`, passed only when one is; otherwise none.
pub(super) fn replay_flags(kits: &[super::KitAnim]) -> super::AnimPlayFlags {
    use super::AnimPlayFlags as P;
    let mut flags = 0;
    for k in kits {
        flags |= k.play.0;
        if flags & (P::RAW | P::NO_TIER) != 0 {
            return P(flags);
        }
    }
    P(0)
}

/// Drown, the death a swimmer plays.
pub(super) const DROWN: u16 = 131;

/// The death play a unit runs when it turns dead (`0x73af80`): Drown while swimming (`0x73afab`)
/// or as a spline flyer bound under liquid, DeathStart otherwise, which the fallback walk takes to
/// Death on a model without it.
pub(super) fn death_play(flags: MoveFlags, spline_drowns: bool) -> u16 {
    if flags.intersects(move_flags::SWIMMING) || spline_drowns {
        DROWN
    } else {
        DEATH_START
    }
}

/// The clip that follows a dead unit's finished one, by its BehaviorID: DeathStart and the fall
/// loop go to the loop while the unit's fall bit is set, else to the impact (`0x73b9a4`), the
/// impact to DeathEndHold (`0x73b9f9`), Death to Dead (`0x73b717`), Drown to Drowned (`0x73b769`).
pub(super) fn death_follow(behavior: u16, falls: bool) -> Option<u16> {
    match behavior {
        466 | 467 => Some(if falls { 467 } else { DEATH_END }),
        DEATH_END => Some(472),
        1 => Some(6),
        131 => Some(132),
        _ => None,
    }
}

/// The death poses that keep the variation of the dead or dying anim they follow (`0x71dbc0`).
pub(super) fn keeps_death_variation(behavior: u16) -> bool {
    matches!(behavior, 6 | 132 | 467 | 468 | 472)
}

/// The fall bit a death play leaves (`[unit+0xa38] & 0x4000000`): set by arming 466-468 or 472 on a
/// unit at anim tier 3 that falls, swims or flies (`0x738108`-`0x738129`), cleared by any other arm.
pub(super) fn arms_death_fall(behavior: u16, tier: u8, flags: MoveFlags) -> bool {
    matches!(behavior, 466..=468 | 472)
        && tier == 3
        && flags.intersects(move_flags::FALLING | move_flags::SWIMMING | move_flags::FLYING)
}

/// The dead pose the base pick chooses past the raw kit (`0x724060`): a model with DeathStart
/// (466) holds it in a fall and DeathEndHold (472) otherwise; else Dead (6), Drowned (132) when
/// swimming, unless a far fall or a dying anim plays. `None` keeps what plays.
pub(super) fn choose_death_pose(
    flags: MoveFlags,
    torso: Option<u16>,
    has_death_start: bool,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
) -> Option<u16> {
    let falling = flags.intersects(move_flags::FALLING);
    if has_death_start {
        return Some(if falling { DEATH_START } else { 472 });
    }
    let far = falling && flags.intersects(move_flags::FALLING_FAR);
    if far || torso.is_some_and(|t| is_dying(t, catalog)) {
        return None;
    }
    Some(if flags.intersects(move_flags::SWIMMING) {
        132
    } else {
        6
    })
}

/// A dying anim, the fall and not the lying pose (`0x71dd80`).
pub(super) fn is_dying(id: u16, catalog: Option<&benilla_formats::AnimDataCatalog>) -> bool {
    catalog
        .and_then(|c| c.behavior(id))
        .is_some_and(|b| matches!(b, 1 | 131 | 466 | 467))
}

/// The special attacks (`0x71d550`).
fn is_special_attack(behavior: u16) -> bool {
    matches!(behavior, 57 | 58 | 118)
}

/// The BehaviorIDs forced full-body whatever the state: dead or dying (`0x71dde0`) and the special
/// attacks.
pub(super) fn is_forced_full_body(behavior: u16) -> bool {
    matches!(behavior, 1 | 6 | 131 | 132 | 466..=468 | 472) || is_special_attack(behavior)
}

/// EmoteEat, the `/eat` and `/drink` loop.
pub(super) const EMOTE_EAT: u16 = 61;

/// EmoteWork, which takes the key bone while swimming or flying, split or not (`0x738b9a`).
pub(super) const EMOTE_WORK: u16 = 62;

/// One unit's inputs to the split test.
#[derive(Clone, Copy, Default)]
pub(super) struct SplitState {
    /// `MOVEMENTFLAGS` ([`move_flags`]).
    pub(super) flags: MoveFlags,
    pub(super) stand_state: u8,
    /// `[unit+0xa38] & 0x1800`, the model catching up with a facing change.
    pub(super) turn_latch: bool,
    /// Falling (`0x723350`): the FALLING bit with FALLING_FAR or a vertical speed.
    pub(super) falling: bool,
    /// A cast's precast anim holds ([`super::CastHold`]), `[unit+0xa38] & 0x400`.
    pub(super) cast_anim: bool,
    pub(super) channeling: bool,
    /// An auto-attack target ([`super::Engaged`]).
    pub(super) attacking: bool,
    /// A seated passenger whose seat has a ride lower anim
    /// ([`crate::vehicle::SeatPose::seated_lower`]).
    pub(super) seated_lower: bool,
}

impl SplitState {
    /// A fight or cast turning with neither strafe bit plays full body (`0x724014`-`0x724046`).
    fn turns_full_body(&self) -> bool {
        use move_flags as f;
        (self.cast_anim || self.channeling || self.attacking)
            && (self.turn_latch || self.flags.intersects(f::LEFT | f::RIGHT))
            && !self.flags.intersects(f::STRAFE_LEFT | f::STRAFE_RIGHT)
    }
}

/// The torso split test (`0x723e30`). Its first test splits every one-shot of a seated passenger
/// whose seat has a ride lower anim, so a vehicle rider's swing never stands him up in the saddle.
/// Its vehicle-host arms are the seat pose's; its jump arm reads a jump request over a melee clip,
/// which never reaches here (the jump is [`Special`]).
fn split_torso(behavior: u16, s: &SplitState) -> bool {
    use move_flags as f;
    if s.seated_lower {
        return true;
    }
    let casting = s.cast_anim && !s.channeling;
    let upper = is_upper_set(behavior)
        && (s.turn_latch || s.flags.intersects(f::SPLIT_MOVE) || s.falling || s.stand_state != 0);
    let melee_airborne = is_combat_anim(behavior) && s.flags.intersects(f::FALLING);
    let moving_cast = casting && s.flags.intersects(f::SPLIT_CAST_MOVE);
    let is_land = matches!(behavior, 39 | 187);
    // Fishing keeps the split only in a standing or seated state (`0x715880`).
    let fishing_clear = matches!(behavior, 133 | 134) && !matches!(s.stand_state, 0 | 1 | 4..=6);
    (upper || melee_airborne || moving_cast) && !is_land && !fishing_clear && !s.turns_full_body()
}

/// Whether the base play of the locomotion or jump `request` splits (`0x723e30`), `playing` the torso's
/// live anim: split, it leaves a live torso alone (`0x738c71`); unsplit, a cast or melee clip on the
/// base goes up over it (`0x738ff0`-`0x739017`).
pub(super) fn lift_splits(request: u16, playing: u16, s: &SplitState) -> bool {
    let fights = is_combat_anim(playing) || is_ready_anim(playing);
    // A jump over a melee (`0x723fac`-`0x723fba`), a landing's anim aside (`0x723ff0`).
    let jumps = matches!(request, 37 | 38) && fights && !s.turns_full_body();
    jumps || split_torso(request, s)
}

/// Route an unmounted one-shot by live state, `id` the resolved id and `behavior` its BehaviorID:
/// the key bone when the split test passes, else bone 0, so one Attack1H is full-body standing and
/// masked running.
pub(super) fn route_oneshot(id: u16, behavior: u16, state: &SplitState) -> OneShotRoute {
    let swimming_or_flying = state
        .flags
        .intersects(move_flags::SWIMMING | move_flags::FLYING);
    if id == EMOTE_EAT || (id == EMOTE_WORK && swimming_or_flying) {
        return OneShotRoute::Masked;
    }
    // A seated passenger's base is its seat's lower anim, so a special attack forced onto the
    // base moves to the torso (`0x738e47`).
    if state.seated_lower && is_special_attack(behavior) {
        return OneShotRoute::Masked;
    }
    if !is_forced_full_body(behavior) && split_torso(behavior, state) {
        OneShotRoute::Masked
    } else {
        OneShotRoute::FullBody
    }
}

/// The ids whose rate the client scales by speed, also its LOCOMOTION set (`0x714e80`).
const RATE_SCALED: &[u16] = &[
    4, 5, 11, 12, 13, 37, 38, 39, 42, 43, 44, 45, 119, 135, 143, 187, 223,
];

/// Whether a requested clip is locomotion to the transplant tests. Fall (40) and SwimIdle (41) are
/// not: a FALLING_FAR latch mid-cast replaces the cast on bone 0.
pub(super) fn is_locomotion(id: u16) -> bool {
    RATE_SCALED.contains(&id)
}

/// Whether this state's gait pick is locomotion, deciding if a flag-change re-arm transplants the
/// bone-0 clip or overwrites it; the standing idles cannot change the answer. A root wipes the
/// direction bits, the pick is Stand, and a cast on bone 0 is overwritten.
pub(super) fn gait_is_locomotion(state: &MovementState, walk_speed: f32) -> bool {
    gait_candidates(state, walk_speed, None, None)
        .first()
        .is_some_and(|id| is_locomotion(*id))
}

/// A clip's rate, the reference's `speed / |moveSpeed · ‖row0‖|` (`0x7388f3`-`0x738902`), 1× with no
/// moving bit ([`MovementState::rated_speed`]), a zero divisor (`0x7388c1`) or an id off the scaled
/// set. `‖row0‖` is the rendered scale of the model playing it (`unit+0x90`, `OBJECT_FIELD_SCALE_X`,
/// times a mount's display scale `+0x9c`), the mount's model when mounted; the spell-visual factor
/// `+0x94` (`[0.75, 2.0]`) has no producer yet and must join here.
pub(super) fn playback_rate(clip: &AnimClip, speed: Option<f32>, model_scale: f32) -> f32 {
    speed
        .and_then(|s| scaled_rate(clip, s, model_scale))
        .unwrap_or(1.0)
}

/// [`playback_rate`], `Some` only where both guards pass, so the per-frame write spares clips
/// other producers own (the combat 2×, the whiff 0.5×, an airborne 0×). An authored backwards gait
/// has a negative `moveSpeed`, whose size alone rates it (`0x738900`).
pub(super) fn scaled_rate(clip: &AnimClip, speed: f32, model_scale: f32) -> Option<f32> {
    let divisor = (clip.move_speed * model_scale).abs();
    (divisor != 0.0 && RATE_SCALED.contains(&clip.anim_id)).then(|| speed / divisor)
}

/// The unified movement view, first present winning: the controller's [`MovementState`], a
/// remote's relayed flags ([`RemoteMotion`]), a creature's spline, else still.
/// `creature_swimming` supplies the `SWIMMING` the wire never sends for a creature; `modes`, the
/// word a create or movement block seeds and the `SMSG_SPLINE_MOVE_*` grants change, join the
/// remote and creature flags (one word in the reference). `path` is a server-moved body's walk on
/// its live path, which outranks the spline's own speed, or by its own word
/// ([`crate::net::path_gait`]).
pub(crate) fn unify(
    movement: Option<&MovementState>,
    remote: Option<&RemoteMotion>,
    spline: Option<&Spline>,
    path: Option<crate::net::PathGait>,
    creature_swimming: bool,
    modes: Option<&crate::net::UnitMoveModes>,
) -> MovementState {
    // Every leg reads the flying spline live, as the selector does at select time.
    let flying = spline.is_some_and(|s| !s.grounded);
    if let Some(m) = movement {
        // Our own arc on a server's path is a fall to its events (`0x73ed7f`, `0x73edab`), its word
        // without `FALLING`.
        let arcs = m.fall.is_some() && m.air.is_some_and(|a| a.falls);
        return MovementState {
            flags: m.flags
                | if arcs {
                    move_flags::FALLING
                } else {
                    MoveFlags::empty()
                },
            flying,
            air: m.air.map(|a| a.lifted(flying)),
            ..*m
        };
    }
    let granted = modes.map_or(MoveFlags::empty(), |m| m.0);
    if let Some(r) = remote {
        return MovementState {
            speed: r.speed,
            base_speed: r.base_speed,
            flags: r.flags | granted,
            vertical_speed: r.vertical_velocity,
            fall: r.fall,
            air: r
                .air
                .map(|a| a.lifted(flying || granted.intersects(move_flags::DISABLE_GRAVITY))),
            flying,
            ..default()
        };
    }
    let mut mv = unify_path(spline, path, creature_swimming, granted);
    mv.path = Some(mv.flags & (move_flags::DIRECTIONS | move_flags::SWIMMING));
    mv
}

/// [`unify`] for a body no controller and no relay moves: its path's walk over its `granted` word.
fn unify_path(
    spline: Option<&Spline>,
    path: Option<crate::net::PathGait>,
    creature_swimming: bool,
    granted: MoveFlags,
) -> MovementState {
    let flying = spline.is_some_and(|s| !s.grounded);
    let swim = if creature_swimming {
        move_flags::SWIMMING
    } else {
        MoveFlags::empty()
    };
    // The move pick reads the unit's own word on a path or not (`0x717057`).
    if let Some(p) = path.filter(|p| spline.is_none() && !p.own.is_empty()) {
        return MovementState {
            speed: p.speed,
            flags: granted | swim | p.own,
            flying,
            ..default()
        };
    }
    let path = path.filter(|p| p.own.is_empty());
    // A falling path falls until it lands, as the fall start the install calls means to set
    // (`0x98c872` -> `0x988370`: FALLING, swim/ascend/descend/fly cleared), though 12340 skips it
    // there (`0x98838a`; docs/DEVIATIONS.md). A deck path is on a transport, which it refuses.
    if let Some(s) = spline.filter(|s| s.fall_from.is_some() && s.deck.is_none()) {
        let kept = granted
            & !(move_flags::SWIMMING
                | move_flags::ASCENDING
                | move_flags::DESCENDING
                | move_flags::FLYING);
        let vz = s.fall_vertical_speed(std::time::Instant::now());
        // A body's own path says when the fall is over.
        let falls = path.map_or(vz.is_some(), |p| p.falls);
        return MovementState {
            vertical_speed: vz.filter(|_| falls).unwrap_or(0.0),
            // A falling path falls (`0x723385`) and keeps gravity on (`0x71c735`).
            air: Some(AirState { falls, ..default() }),
            flags: kept
                | if falls {
                    move_flags::FALLING
                } else {
                    MoveFlags::empty()
                },
            flying,
            ..default()
        };
    }
    // A parabolic spline in flight falls (`0x6e96c0`): a knockback (fixed facing, no delay) enters
    // Fall 40 at once (`0x6e9735`, `0x73eda7`), any other raises the jump event (`0x6e9769`), a
    // delayed one whatever its facing (`0x6e9cfb`); its end stops the unit before the landing pick, so a knockback lands in JumpEnd 39 (`0x6eb0b0`,
    // `0x73d383`).
    if let Some((s, arc)) = spline.and_then(|s| Some((s, s.arc.as_ref()?))) {
        // A body's own path says when it is in the air (`0x72338d`-`0x7233a6`), past the arc's end
        // for one a root holds.
        let vz = s.airborne(std::time::Instant::now());
        let up = path.map_or(vz, |p| p.arcs.then(|| vz.unwrap_or(0.0)));
        if let Some(vz) = up {
            let knocked = s.facing_fixed && arc.effect_start_ms == 0;
            return MovementState {
                vertical_speed: vz,
                // In the air on its arc (`0x7233a1`).
                air: Some(AirState {
                    falls: true,
                    gravity_off: flying || granted.intersects(move_flags::DISABLE_GRAVITY),
                }),
                flags: granted | swim | move_flags::FALLING,
                fall: Some(if knocked {
                    FallStart::Knockback(s.id)
                } else {
                    FallStart::Jump(s.id)
                }),
                flying,
                ..default()
            };
        }
        if path.is_none() && s.elapsed_frac() >= 1.0 {
            return MovementState {
                flags: granted | swim,
                flying,
                ..default()
            };
        }
    }
    // A body walks at its block's speed (`0x987570`), backward on a backward path (`0x98c770`).
    let backward = spline.and(path).is_some_and(|p| p.backward);
    let s = spline
        .map(|s| path.map_or_else(|| s.speed(), |p| p.speed))
        .filter(|s| *s > MOVING_EPSILON);
    MovementState {
        speed: s.unwrap_or(0.0),
        flags: granted
            | swim
            | match (s.is_some(), backward) {
                (false, _) => MoveFlags::empty(),
                (true, false) => move_flags::FORWARD,
                (true, true) => move_flags::BACKWARD,
            },
        flying,
        ..default()
    }
}

#[cfg(test)]
mod tests;
