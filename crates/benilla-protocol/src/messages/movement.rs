//! The `MovementInfo` body every `MSG_MOVE_*` carries, its flag bits, and the movement verbs.

use crate::messages::move_flags as mf;
use std::io::{self, Read};

use crate::wire::{read_f32_le, read_u32_le, Vector3d};

use super::MoveFlags;

/// The flags a launch leaves (`0x6f0e30`): a swim or flight ends, the root becomes a pending root
/// (`0x6ea01d`), `CAN_FLY` clears, and the unit falls.
pub(super) fn launch_flags(flags: MoveFlags) -> MoveFlags {
    let ended = mf::SWIMMING | mf::FLYING | mf::ROOT | mf::CAN_FLY;
    let pending = if flags.contains(mf::ROOT) {
        mf::PENDING_ROOT
    } else {
        mf::NONE
    };
    flags.difference(ended) | pending | mf::FALLING
}

/// `MSG_MOVE_TIME_SKIPPED` inbound: a packed guid and the ms that mover's client skipped. Our own
/// `CMSG_MOVE_TIME_SKIPPED` has the same shape.
pub(super) fn read_move_time_skipped(r: &mut &[u8]) -> io::Result<(u64, u32)> {
    let guid = crate::wire::read_packed_guid(r)?;
    let lag_ms = read_u32_le(r)?;
    Ok((guid, lag_ms))
}

/// `MovementFlags2`: the transport tail carries a second time.
const FLAG2_INTERPOLATED_MOVEMENT: u16 = 0x400;
/// `MovementFlags2`: pitch is on the wire without swimming or flying (`0x4f4ed0`).
pub const FLAG2_ALWAYS_ALLOW_PITCHING: u16 = 0x20;
/// `MovementFlags2`: a flyer may pass into swimming; without it the flight collision query adds
/// facet flag `0x20000` (`0x75e441`). [`MovementInfo::flags2`] carries it.
pub const FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY: u16 = 0x4000;

/// 3.3.5a's `MovementInfo` (AzerothCore `Unit::BuildMovementPacket`): `u32` flags, `u16` extra
/// flags, time, position, facing; with `ONTRANSPORT` a packed transport guid, its local pose, a
/// `u32` transport time, the `i8` seat, and a second time under `INTERPOLATED_MOVEMENT`; pitch when
/// swimming, flying or `ALWAYS_ALLOW_PITCHING`; fall time; the jump under `FALLING` as `zspeed,
/// sin, cos, xyspeed`; the spline elevation. Both flag words come back raw; the transport time is
/// read and dropped.
pub(crate) fn read_movement_info_wotlk(r: &mut impl Read) -> io::Result<MovementInfo> {
    use crate::wire::{read_packed_guid, read_u16_le, read_u8};
    let flags = MoveFlags::from_bits(read_u32_le(r)?);
    let flags2 = read_u16_le(r)?;
    let timestamp = read_u32_le(r)?;
    let position = Vector3d::read(r)?;
    let orientation = read_f32_le(r)?;
    let transport = if flags.contains(mf::ON_TRANSPORT) {
        let guid = read_packed_guid(r)?;
        let pos = Vector3d::read(r)?;
        let orientation = read_f32_le(r)?;
        let _transport_time = read_u32_le(r)?;
        let pose = TransportPose {
            guid,
            pos,
            orientation,
            seat: read_u8(r)? as i8,
            time: TransportTime::default(),
        };
        if flags2 & FLAG2_INTERPOLATED_MOVEMENT != 0 {
            let _transport_time_2 = read_u32_le(r)?;
        }
        Some(pose)
    } else {
        None
    };
    let pitch = if flags.intersects(mf::SWIMMING | mf::FLYING)
        || flags2 & FLAG2_ALWAYS_ALLOW_PITCHING != 0
    {
        read_f32_le(r)?
    } else {
        0.0
    };
    let fall_time = read_u32_le(r)?;
    let jump = if flags.contains(mf::FALLING) {
        let zspeed = read_f32_le(r)?;
        let cos_angle = read_f32_le(r)?;
        let sin_angle = read_f32_le(r)?;
        Some(JumpInfo {
            zspeed,
            cos_angle,
            sin_angle,
            xy_speed: read_f32_le(r)?,
        })
    } else {
        None
    };
    let spline_elevation = if flags.contains(mf::SPLINE_ELEVATION) {
        read_f32_le(r)?
    } else {
        0.0
    };
    Ok(MovementInfo {
        flags,
        flags2,
        timestamp,
        position,
        orientation,
        transport,
        pitch,
        fall_time,
        jump,
        spline_elevation,
    })
}

// --- movement vocabulary ---

/// A mover speed, each with its own force-change opcode pair; the order is AzerothCore's
/// `UnitMoveType`, the `LIVING` block's nine with the turn rate after the flight pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedKind {
    Walk,
    Run,
    RunBack,
    Swim,
    SwimBack,
    TurnRate,
    Flight,
    FlightBack,
    PitchRate,
}

impl SpeedKind {
    /// The `CMSG_FORCE_*_SPEED_CHANGE_ACK` opcode answering this kind's SMSG.
    pub fn ack_opcode(self) -> u16 {
        use super::opcode;
        match self {
            SpeedKind::Walk => opcode::CMSG_FORCE_WALK_SPEED_CHANGE_ACK,
            SpeedKind::Run => opcode::CMSG_FORCE_RUN_SPEED_CHANGE_ACK,
            SpeedKind::RunBack => opcode::CMSG_FORCE_RUN_BACK_SPEED_CHANGE_ACK,
            SpeedKind::Swim => opcode::CMSG_FORCE_SWIM_SPEED_CHANGE_ACK,
            SpeedKind::SwimBack => opcode::CMSG_FORCE_SWIM_BACK_SPEED_CHANGE_ACK,
            SpeedKind::TurnRate => opcode::CMSG_FORCE_TURN_RATE_CHANGE_ACK,
            SpeedKind::Flight => opcode::CMSG_FORCE_FLIGHT_SPEED_CHANGE_ACK,
            SpeedKind::FlightBack => opcode::CMSG_FORCE_FLIGHT_BACK_SPEED_CHANGE_ACK,
            SpeedKind::PitchRate => opcode::CMSG_FORCE_PITCH_RATE_CHANGE_ACK,
        }
    }
}

/// A mode the server grants the controlling client, one `MOVEMENTFLAGS` bit each (vmangos
/// `MovementInfo.h:28-62`). Root stops translation and falling but not turning; water walk makes
/// liquid walkable (aura 104); feather fall caps the fall at 7 yd/s instead of 60.148 (aura 105);
/// hover lifts ground contact by 1.0 yd (aura 106). Levitate (spell 1706) grants the last three at
/// once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveMode {
    Root,
    WaterWalk,
    FeatherFall,
    Hover,
    /// 3.3.5a's `CAN_FLY`: the mover may take flight, and `SMSG_MOVE_UNSET_CAN_FLY` ends a flight
    /// in progress (`0x6ef860` event 48 calls the flight stop `0x98c240`).
    CanFly,
    /// 3.3.5a's `DISABLE_GRAVITY`: `apply` turns gravity off
    /// (`SMSG_MOVE_GRAVITY_DISABLE`), and the two directions ack on their own opcodes.
    DisableGravity,
    /// The second flags word's swim-to-fly bit (`0x4000`, set `0x6ed68d`, cleared `0x6ed6b2`), by
    /// `SMSG_MOVE_SET/UNSET_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY`; it has no `MOVEMENTFLAGS` bit.
    SwimFlyTransition,
}

impl MoveMode {
    /// This mode's `MOVEMENTFLAGS` bit; none for [`MoveMode::SwimFlyTransition`], whose bit is in
    /// the second word.
    pub fn flag(self) -> MoveFlags {
        match self {
            MoveMode::Root => mf::ROOT,
            MoveMode::WaterWalk => mf::WATERWALKING,
            MoveMode::FeatherFall => mf::FALLING_SLOW,
            MoveMode::Hover => mf::HOVER,
            MoveMode::CanFly => mf::CAN_FLY,
            MoveMode::DisableGravity => mf::DISABLE_GRAVITY,
            MoveMode::SwimFlyTransition => mf::NONE,
        }
    }

    /// The `CMSG_*_ACK` answering this mode's SMSG. Only root acks apply and remove on different
    /// opcodes (vmangos routes both to `HandleMoveRootAck`).
    pub fn ack_opcode(self, apply: bool) -> u16 {
        use super::opcode;
        match (self, apply) {
            (MoveMode::Root, true) => opcode::CMSG_FORCE_MOVE_ROOT_ACK,
            (MoveMode::Root, false) => opcode::CMSG_FORCE_MOVE_UNROOT_ACK,
            (MoveMode::WaterWalk, _) => opcode::CMSG_MOVE_WATER_WALK_ACK,
            (MoveMode::FeatherFall, _) => opcode::CMSG_MOVE_FEATHER_FALL_ACK,
            (MoveMode::Hover, _) => opcode::CMSG_MOVE_HOVER_ACK,
            (MoveMode::CanFly, _) => opcode::CMSG_MOVE_SET_CAN_FLY_ACK,
            (MoveMode::DisableGravity, true) => opcode::CMSG_MOVE_GRAVITY_DISABLE_ACK,
            (MoveMode::DisableGravity, false) => opcode::CMSG_MOVE_GRAVITY_ENABLE_ACK,
            // Both directions ack on `0x340` (`0x6ed6ab`, `0x6ed6d0`).
            (MoveMode::SwimFlyTransition, _) => {
                opcode::CMSG_MOVE_SET_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY_ACK
            }
        }
    }

    /// Whether the ack ends in the `f32` apply value, 1.0 or 0.0: not root's or gravity's
    /// (`0x7151f0`, written after the info by `0x71ef80`).
    pub fn ack_carries_apply(self) -> bool {
        !matches!(self, MoveMode::Root | MoveMode::DisableGravity)
    }
}

/// A mode set on a unit we do not control, by the twelve `SMSG_SPLINE_MOVE_*`: a bare packed guid,
/// no counter, no ack (any unit). vmangos sends the four shared modes only for units no player
/// moves, and walk/run always. Walk mode and swimming have no acked form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplineMode {
    Root,
    WaterWalk,
    FeatherFall,
    Hover,
    /// `WALKING` (`0x100`); `apply` is the flag's direction, so `SET_WALK_MODE` applies
    /// and `SET_RUN_MODE` removes (the reference feeds `SetRunMode`).
    WalkMode,
    /// `SWIMMING` (`0x20_0000`), by `START_SWIM`/`STOP_SWIM`. The reference handles them;
    /// vmangos never sends them (`Opcodes.cpp:888`).
    Swimming,
    /// 3.3.5a's `FLYING`, by `SMSG_SPLINE_MOVE_SET_FLYING`/`UNSET_FLYING` (`0x740ba0`): the set
    /// takes only on a unit already `CAN_FLY` (`0x989890`); the receiver applies it.
    Flying,
    /// 3.3.5a's `DISABLE_GRAVITY`, by `SMSG_SPLINE_MOVE_GRAVITY_DISABLE`/`ENABLE` (`0x740ba0`).
    DisableGravity,
}

impl SplineMode {
    /// This mode's `MOVEMENTFLAGS` bit, in the same word as [`MoveMode::flag`].
    pub fn flag(self) -> MoveFlags {
        match self {
            SplineMode::Root => mf::ROOT,
            SplineMode::WaterWalk => mf::WATERWALKING,
            SplineMode::FeatherFall => mf::FALLING_SLOW,
            SplineMode::Hover => mf::HOVER,
            SplineMode::WalkMode => mf::WALKING,
            SplineMode::Swimming => mf::SWIMMING,
            SplineMode::Flying => mf::FLYING,
            SplineMode::DisableGravity => mf::DISABLE_GRAVITY,
        }
    }
}

/// What a relayed move's opcode means beyond its pose. The 23 `[packed guid][MovementInfo]` relays
/// share one reference handler, and for most the opcode adds nothing the flags word does not say.
/// The variants beyond `Pose` name the opcodes a receiver tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RelayVerb {
    /// A start or stop of a move, a strafe, a turn, a swim or an ascent.
    #[default]
    Pose,
    /// `MSG_MOVE_SET_RUN_MODE` and `MSG_MOVE_SET_WALK_MODE` (`0x6f10d0`).
    RunMode,
    /// A relay that is its status alone: the pitch starts and stop, the facing and pitch sets, the
    /// fall landing, the slow fall and the knockback.
    Status,
    /// `MSG_MOVE_JUMP`: the relay's jump (`0x6f0dd0`) starts the jump on the unit.
    Jump,
    /// `MSG_MOVE_HEARTBEAT`, the periodic mid-move pulse. Both reference blends apply to it; the
    /// tag they skip, `0x26`, is only pushed for a teleport.
    Heartbeat,
    /// `MSG_MOVE_TELEPORT`, an observed near-teleport (Blink, `.tele`): the one relay the client
    /// never smooths toward (tag `0x26`). It also re-bases the mover, zeroes its interpolation and
    /// past 30 yd re-anchors the world.
    Teleport,
    /// `MSG_MOVE_ROOT` (`true`) / `MSG_MOVE_UNROOT` (`false`): the opcode, not the flags word,
    /// decides. The client then roots (also wiping motion) or unroots the mover unconditionally;
    /// vmangos's flags already agree (`MovementHandler.cpp:1064`).
    Root(bool),
    /// `MSG_MOVE_SET_*_SPEED` and `MSG_MOVE_SET_COLLISION_HGT`: the value rides its own event, and
    /// the active mover takes that value alone, never the pose (`0x7406da`, `0x74072c`).
    /// It owes no ack (`0x6edb80` for the run speed, `0x6ee7b0` for the height). The speed it
    /// sets, `None` for the height.
    Value(Option<SpeedKind>),
    /// `MSG_MOVE_UPDATE_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY`: the second flags word's swim-to-fly
    /// bit, set or cleared on the unit (`0x6ef1f5`-`0x6ef20a`).
    SwimFlyTransition(bool),
    /// `MSG_MOVE_HOVER`: a hover on jumps, off falls (`0x6eef60`).
    Hover,
    /// `MSG_MOVE_WATER_WALK`: water walk off starts a fall (`0x6eede0`).
    WaterWalk,
    /// `MSG_MOVE_GRAVITY_CHNG`: the anchors move and the gravity change runs (`0x6ee700`).
    Gravity,
    /// `MSG_MOVE_UPDATE_CAN_FLY`: can-fly off ends a flight (`0x6ef0d0`).
    CanFly,
}

impl RelayVerb {
    /// The verb a relay opcode carries, with its second flags word.
    pub fn of(opcode: u16, flags2: u16) -> Self {
        use super::opcode as op;
        match opcode {
            op::MSG_MOVE_HEARTBEAT => Self::Heartbeat,
            op::MSG_MOVE_JUMP => Self::Jump,
            op::MSG_MOVE_TELEPORT => Self::Teleport,
            op::MSG_MOVE_ROOT => Self::Root(true),
            op::MSG_MOVE_UNROOT => Self::Root(false),
            op::MSG_MOVE_HOVER => Self::Hover,
            op::MSG_MOVE_WATER_WALK => Self::WaterWalk,
            op::MSG_MOVE_GRAVITY_CHNG => Self::Gravity,
            op::MSG_MOVE_UPDATE_CAN_FLY => Self::CanFly,
            op::MSG_MOVE_UPDATE_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY => {
                Self::SwimFlyTransition(flags2 & FLAG2_CAN_TRANSITION_BETWEEN_SWIM_AND_FLY != 0)
            }
            op::MSG_MOVE_SET_RUN_MODE | op::MSG_MOVE_SET_WALK_MODE => Self::RunMode,
            op::MSG_MOVE_START_FORWARD
            | op::MSG_MOVE_START_BACKWARD
            | op::MSG_MOVE_STOP
            | op::MSG_MOVE_START_STRAFE_LEFT
            | op::MSG_MOVE_START_STRAFE_RIGHT
            | op::MSG_MOVE_STOP_STRAFE
            | op::MSG_MOVE_START_TURN_LEFT
            | op::MSG_MOVE_START_TURN_RIGHT
            | op::MSG_MOVE_STOP_TURN
            | op::MSG_MOVE_START_SWIM
            | op::MSG_MOVE_STOP_SWIM
            | op::MSG_MOVE_START_SWIM_CHEAT
            | op::MSG_MOVE_STOP_SWIM_CHEAT
            | op::MSG_MOVE_START_ASCEND
            | op::MSG_MOVE_STOP_ASCEND
            | op::MSG_MOVE_START_DESCEND => Self::Pose,
            _ => Self::Status,
        }
    }
}

/// The jump tail: `zspeed, cos, sin, xyspeed` in 3.3.5a's `MovementInfo` under `FALLING`, the
/// direction's x before its y (read `0x4f4e82`-`0x4f4eab`, written from the direction at
/// `0x987269`). AzerothCore names the second float `sinAngle`. The launch is `(cos, sin) *
/// xy_speed` in world XY, frozen at take-off, so a receiver can replay the arc under
/// `g = 19.291105` (vmangos `ExtrapolateMovement`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct JumpInfo {
    /// Take-off vertical speed (yd/s), down-positive: the 1.12 client sends `-7.955547` for a
    /// rising jump, so the up-speed is `-zspeed`.
    pub zspeed: f32,
    pub cos_angle: f32,
    pub sin_angle: f32,
    /// Horizontal launch speed (yd/s); the frozen ground speed at take-off.
    pub xy_speed: f32,
}

/// The `ON_TRANSPORT` tail of `MovementInfo` and of a `LIVING` block: the transport guid, then
/// position and facing in the transport's own frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportPose {
    /// The transport's guid: a GameObject (`HIGH_MO_TRANSPORT`, `HIGH_TRANSPORT`), or a vehicle
    /// or player the rider sits on.
    pub guid: u64,
    pub pos: Vector3d,
    pub orientation: f32,
    /// The vehicle seat, `-1` (`0xff`) for none; a seated passenger's slot in its vehicle
    /// (`0x6ea1d0` reads it with the guid).
    pub seat: i8,
    /// Filled as we send (`0x987140`); an incoming block's are read and dropped.
    pub time: TransportTime,
}

/// The times of a transport block: the ridden transport's path clock, not the movement clock.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TransportTime {
    pub now: u32,
    /// The value before `now`, on the wire under `INTERPOLATED_MOVEMENT` (`0x400`).
    pub previous: Option<u32>,
}

/// The body of every `MSG_MOVE_*`, in both directions, and of the teleport ack.
pub struct MovementInfo {
    pub flags: MoveFlags,
    /// 3.3.5a's extra flags, raw: `ALWAYS_ALLOW_PITCHING` (`0x20`) carries the pitch outside a
    /// swim or a flight, as a vehicle aims.
    pub flags2: u16,
    pub timestamp: u32,
    pub position: Vector3d,
    pub orientation: f32,
    /// `Some` iff `ON_TRANSPORT` is set: the sender's pose in the transport's frame.
    pub transport: Option<TransportPose>,
    /// Pitch in radians, up-positive; on the wire only while swimming or flying or under
    /// `ALWAYS_ALLOW_PITCHING`, else `0.0`.
    pub pitch: f32,
    /// Milliseconds airborne, a `u32` (vmangos `MovementInfo::fallTime`): the jump arc's clock.
    pub fall_time: u32,
    /// `Some` iff `JUMPING` is set: the launch an observer replays the arc from.
    pub jump: Option<JumpInfo>,
    /// The spline elevation, on the wire iff `SPLINE_ELEVATION` is set, else `0.0`.
    pub spline_elevation: f32,
}

impl MovementInfo {
    /// `[packed mover guid][MovementInfo]` in 3.3.5a's layout, the shape every client movement
    /// packet opens with and [`read_movement_info_wotlk`] reads back after the guid. AzerothCore
    /// drops a packet whose guid is not the mover (`MovementHandler.cpp`, `HandleMovementOpcodes`).
    /// Both flag words go out as held, but `INTERPOLATED_MOVEMENT`, which the transport block's
    /// second time sets (`0x987140`).
    pub(super) fn write(&self, mover: u64, w: &mut Vec<u8>) {
        crate::wire::write_packed_guid(mover, w).expect("a Vec write cannot fail");
        self.write_body(w);
    }

    /// The `MovementInfo` alone, as an ack carries it after its own guid and counter.
    pub(super) fn write_body(&self, w: &mut Vec<u8>) {
        let flags = self.flags;
        let second = self
            .transport
            .filter(|_| flags.contains(mf::ON_TRANSPORT))
            .and_then(|t| t.time.previous);
        let mut flags2 = self.flags2 & !FLAG2_INTERPOLATED_MOVEMENT;
        if second.is_some() {
            flags2 |= FLAG2_INTERPOLATED_MOVEMENT;
        }
        w.extend_from_slice(&flags.bits().to_le_bytes());
        w.extend_from_slice(&flags2.to_le_bytes());
        w.extend_from_slice(&self.timestamp.to_le_bytes());
        w.extend_from_slice(&self.position.x.to_le_bytes());
        w.extend_from_slice(&self.position.y.to_le_bytes());
        w.extend_from_slice(&self.position.z.to_le_bytes());
        w.extend_from_slice(&self.orientation.to_le_bytes());
        // Each conditional tail must travel with its flag or the server's reader desyncs.
        if flags.contains(mf::ON_TRANSPORT) {
            let t = self.transport.unwrap_or(TransportPose {
                guid: 0,
                pos: Vector3d {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                orientation: 0.0,
                seat: -1,
                time: TransportTime::default(),
            });
            crate::wire::write_packed_guid(t.guid, w).expect("a Vec write cannot fail");
            w.extend_from_slice(&t.pos.x.to_le_bytes());
            w.extend_from_slice(&t.pos.y.to_le_bytes());
            w.extend_from_slice(&t.pos.z.to_le_bytes());
            w.extend_from_slice(&t.orientation.to_le_bytes());
            w.extend_from_slice(&t.time.now.to_le_bytes());
            w.push(t.seat as u8);
            if let Some(previous) = second {
                w.extend_from_slice(&previous.to_le_bytes());
            }
        }
        if flags.intersects(mf::SWIMMING | mf::FLYING)
            || self.flags2 & FLAG2_ALWAYS_ALLOW_PITCHING != 0
        {
            w.extend_from_slice(&self.pitch.to_le_bytes());
        }
        w.extend_from_slice(&self.fall_time.to_le_bytes());
        if flags.contains(mf::FALLING) {
            let j = self.jump.unwrap_or_default();
            w.extend_from_slice(&j.zspeed.to_le_bytes());
            w.extend_from_slice(&j.cos_angle.to_le_bytes());
            w.extend_from_slice(&j.sin_angle.to_le_bytes());
            w.extend_from_slice(&j.xy_speed.to_le_bytes());
        }
        if flags.contains(mf::SPLINE_ELEVATION) {
            w.extend_from_slice(&self.spline_elevation.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Vector3d;

    const MOVER: u64 = 0x0000_0000_0000_03e9;

    fn info(flags: MoveFlags) -> MovementInfo {
        MovementInfo {
            flags,
            timestamp: 12345,
            position: Vector3d {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            orientation: 0.5,
            transport: None,
            pitch: -0.7,
            fall_time: 42,
            jump: None,
            flags2: 0,
            spline_elevation: 0.0,
        }
    }

    /// Write, then read back the way the server does: the packed guid, then 3.3.5a's info.
    fn round_trip(mi: &MovementInfo) -> (u64, MovementInfo, usize) {
        let mut bytes = Vec::new();
        mi.write(MOVER, &mut bytes);
        let mut r = &bytes[..];
        let guid = crate::wire::read_packed_guid(&mut r).expect("guid");
        let back = read_movement_info_wotlk(&mut r).expect("parse");
        assert!(r.is_empty(), "the reader consumes every byte written");
        (guid, back, bytes.len())
    }

    /// A walk report: the mover's packed guid (mask 0x03: two bytes), the forward bit, a zero
    /// `u16` extra-flags word, then the 3.3.5a body: 3 + 4 + 2 + 4 + 16 + 4 = 33 bytes.
    #[test]
    fn a_walk_report_is_the_packed_mover_then_the_wotlk_body() {
        let mut bytes = Vec::new();
        info(mf::FORWARD).write(MOVER, &mut bytes);
        #[rustfmt::skip]
        let want: &[u8] = &[
            0x03, 0xe9, 0x03,       // packed guid 0x3e9
            0x01, 0x00, 0x00, 0x00, // flags: FORWARD
            0x00, 0x00,             // extra flags
            0x39, 0x30, 0x00, 0x00, // timestamp 12345
            0x00, 0x00, 0x80, 0x3F, // x = 1.0
            0x00, 0x00, 0x00, 0x40, // y = 2.0
            0x00, 0x00, 0x40, 0x40, // z = 3.0
            0x00, 0x00, 0x00, 0x3F, // orientation = 0.5
            0x2a, 0x00, 0x00, 0x00, // fall time 42
        ];
        assert_eq!(bytes, want);
    }

    /// A deck report: the block's own time, not the packet's, between the facing and the seat, and
    /// the previous one behind the seat under `INTERPOLATED_MOVEMENT` (`0x4f4f96`-`0x4f4fbb`).
    #[test]
    fn a_deck_report_carries_the_transports_times_and_the_second_under_its_flag() {
        let mut mi = info(mf::ON_TRANSPORT);
        mi.transport = Some(TransportPose {
            guid: 0x1f,
            pos: Vector3d {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            orientation: 0.5,
            seat: -1,
            time: TransportTime {
                now: 7000,
                previous: Some(6983),
            },
        });
        let mut bytes = Vec::new();
        mi.write(MOVER, &mut bytes);
        #[rustfmt::skip]
        let want: &[u8] = &[
            0x03, 0xe9, 0x03,       // packed guid 0x3e9
            0x00, 0x02, 0x00, 0x00, // flags: ON_TRANSPORT
            0x00, 0x04,             // extra flags: INTERPOLATED_MOVEMENT
            0x39, 0x30, 0x00, 0x00, // timestamp 12345
            0x00, 0x00, 0x80, 0x3F, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x40, 0x40,
            0x00, 0x00, 0x00, 0x3F, // orientation
            0x01, 0x1f,             // packed transport guid
            0x00, 0x00, 0x80, 0x3F, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x40, 0x40,
            0x00, 0x00, 0x00, 0x3F, // transport facing
            0x58, 0x1b, 0x00, 0x00, // transport time 7000
            0xff,                   // seat
            0x47, 0x1b, 0x00, 0x00, // second time 6983
            0x2a, 0x00, 0x00, 0x00, // fall time 42
        ];
        assert_eq!(bytes, want);

        // No second time: the extra flag is clear and the block ends at the seat.
        mi.transport.as_mut().unwrap().time.previous = None;
        let mut one = Vec::new();
        mi.write(MOVER, &mut one);
        assert_eq!(&one[7..9], &[0, 0]);
        assert_eq!(one.len(), want.len() - 4);
    }

    /// The word goes out and comes back as held: no bit is remapped.
    #[test]
    fn every_flag_bit_round_trips_as_is() {
        for bit in 0..31 {
            let flags = MoveFlags::from_bits(1 << bit);
            let mut bytes = Vec::new();
            info(flags).write(MOVER, &mut bytes);
            assert_eq!(&bytes[3..7], &(1u32 << bit).to_le_bytes(), "bit {bit}");
        }
    }

    /// An ascending swimmer's report carries both bits in 3.3.5a's places, and the pitch tail.
    #[test]
    fn an_ascending_swimmer_round_trips() {
        let (_, back, _) = round_trip(&info(mf::SWIMMING | mf::ASCENDING));
        assert_eq!(back.flags, mf::SWIMMING | mf::ASCENDING);
        assert_eq!(back.pitch, -0.7);
        let mut bytes = Vec::new();
        info(mf::SWIMMING | mf::DESCENDING).write(MOVER, &mut bytes);
        assert_eq!(
            &bytes[3..7],
            &0x00a0_0000u32.to_le_bytes(),
            "SWIMMING | DESCENDING"
        );
    }

    /// A flyer's report carries CAN_FLY and FLYING in 3.3.5a's places, and the pitch tail.
    #[test]
    fn a_flyer_round_trips_with_its_pitch() {
        let (_, back, len) = round_trip(&info(mf::CAN_FLY | mf::FLYING));
        let (_, _, grounded) = round_trip(&info(mf::CAN_FLY));
        assert_eq!(back.flags, mf::CAN_FLY | mf::FLYING);
        assert_eq!(back.pitch, -0.7);
        assert_eq!(len - grounded, 4, "the pitch rides FLYING, not CAN_FLY");
        let mut bytes = Vec::new();
        info(mf::CAN_FLY | mf::FLYING).write(MOVER, &mut bytes);
        assert_eq!(&bytes[3..7], &0x0300_0000u32.to_le_bytes());
    }

    #[test]
    fn swim_pitch_round_trips_when_swimming() {
        let (guid, back, _) = round_trip(&info(mf::SWIMMING));
        assert_eq!(guid, MOVER);
        assert_eq!(back.flags, mf::SWIMMING);
        assert_eq!(back.pitch, -0.7, "the swim pitch survives the round-trip");
        assert_eq!(back.orientation, 0.5);
        assert_eq!(back.fall_time, 42, "fall_time still lands after the pitch");
    }

    #[test]
    fn transport_tail_round_trips_when_riding() {
        let mut riding = info(mf::ON_TRANSPORT);
        riding.transport = Some(TransportPose {
            guid: 0x1FC0_0000_0000_2B10, // a HIGH_MO_TRANSPORT-shaped guid
            pos: Vector3d {
                x: -5.5,
                y: 2.25,
                z: 8.0,
            },
            orientation: 1.5,
            seat: 2,
            time: Default::default(),
        });
        let (_, back, len) = round_trip(&riding);
        let (_, _, walking) = round_trip(&info(mf::NONE));
        assert_eq!(
            len - walking,
            5 + 16 + 4 + 1,
            "packed guid (mask + 4 bytes), the pose, transport time and seat"
        );
        assert_eq!(back.flags, mf::ON_TRANSPORT);
        let t = back.transport.expect("transport pose survives");
        assert_eq!(t.guid, 0x1FC0_0000_0000_2B10);
        assert_eq!((t.pos.x, t.pos.y, t.pos.z), (-5.5, 2.25, 8.0));
        assert_eq!(t.orientation, 1.5);
        assert_eq!(back.fall_time, 42, "fall_time lands after the tail");
    }

    #[test]
    fn the_jump_tail_rides_falling_in_cos_sin_order() {
        let mut jumping = info(mf::FALLING);
        jumping.jump = Some(JumpInfo {
            zspeed: -7.955547,
            cos_angle: 0.6,
            sin_angle: 0.8,
            xy_speed: 7.0,
        });
        let mut bytes = Vec::new();
        jumping.write(MOVER, &mut bytes);
        assert_eq!(&bytes[3..7], &0x1000u32.to_le_bytes(), "FALLING is 0x1000");
        let tail = &bytes[bytes.len() - 16..];
        assert_eq!(&tail[4..8], &0.6f32.to_le_bytes(), "cos before sin");
        let (_, back, _) = round_trip(&jumping);
        assert_eq!(back.jump, jumping.jump);
    }

    /// `0x4f4ed0`: `ALWAYS_ALLOW_PITCHING` writes the pitch for a mover neither swimming nor
    /// flying, the extra flags go out as held, and a mover with none writes `0` and no pitch.
    #[test]
    fn always_allow_pitching_writes_the_pitch_on_the_ground() {
        let mut aiming = info(mf::FORWARD);
        aiming.flags2 = FLAG2_ALWAYS_ALLOW_PITCHING | 0x3;
        let mut bytes = Vec::new();
        aiming.write(MOVER, &mut bytes);
        assert_eq!(&bytes[7..9], &0x23u16.to_le_bytes(), "the word as held");
        let (_, back, len) = round_trip(&aiming);
        let (_, plain, bare) = round_trip(&info(mf::FORWARD));
        assert_eq!((back.flags2, back.pitch), (0x23, -0.7));
        assert_eq!(len - bare, 4, "one f32 of pitch");
        assert_eq!((plain.flags2, plain.pitch), (0, 0.0));
    }

    #[test]
    fn no_pitch_tail_when_not_swimming() {
        let (_, _, swimming) = round_trip(&info(mf::SWIMMING));
        let (_, back, dry) = round_trip(&info(mf::NONE));
        assert_eq!(
            swimming - dry,
            4,
            "the pitch adds one f32, and only when swimming"
        );
        assert_eq!(back.pitch, 0.0, "a dry packet parses a level (0) pitch");
        assert_eq!(back.fall_time, 42);
    }
}
