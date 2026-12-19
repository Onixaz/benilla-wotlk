//! The mover's aim pitch: the movement layer owns it. The pitch set (`0x5fb3a0`) clamps a
//! requested pitch to the vehicle record's limits and, for a mover whose extra flags pitch at full
//! speed (`0x10`), queues a pitch-to-angle event (`0x6ef490`, event `0x36`), else the pitch set
//! (`0x6ee460`, event `0x14`). The held pitch keys (`0x5fb1a0`) queue their start through the
//! unit's start (`0x6f1310`): a record with `0x40` turns that into the pitch-to-angle event at its
//! limit, any other into the start-pitch event (`0xe`, `0xf`); the executor queues the stop at the
//! limit (`0x6ef7a0`, event `0x33`). A set into a record with `0x400` reports its angle at once
//! (`0x5fa910`); the per-frame report (`0x5fab70` -> `0x5fa910`) reads the pitching mover each
//! frame.

use crate::creature_anim::move_flags::{MoveFlags, FLYING, SWIMMING};
use crate::player::move_queue::{MoveEvent, Queued};
use crate::player::Player;
use bevy::prelude::*;

use benilla_formats::VehicleRec;
use benilla_protocol::messages::opcode;

use crate::net::{ClientCommand, VehicleCommand};

/// `MOVEMENTFLAG2_FULL_SPEED_PITCHING`: a pitch request queues the pitch-to-angle turn
/// (`0x5fb422`) rather than a pitch set.
const FLAG2_FULL_SPEED_PITCHING: u16 = 0x10;
/// `MOVEMENTFLAG2_ALWAYS_ALLOW_PITCHING`, the extra flag `0x5fa790` tests before the row's camera
/// bit.
const FLAG2_CAN_PITCH: u16 = 0x20;

/// A unit's 3.3.5a extra movement flags, from its create block.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MoveFlags2(pub(crate) u16);

/// The mover's aim input, which the aim verbs set and the movement layer turns.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct VehicleAim {
    /// The pitch keys down, up and down (the input control's bits `0x400`, `0x800`).
    pub(crate) keys: [bool; 2],
    /// The full-speed pitch target the input control holds (`[input+0x4c]` set, `[input+0x50]`
    /// its pitch), cleared when the pitch-to-angle stop runs (`0x5fb510`).
    pub(crate) stored: Option<f32>,
    /// `VehicleAimGetNormPower`, the launch power a trajectory cast reads.
    pub(crate) power: f32,
    /// A pitch was set since the aim preview last looked: the pitch setter's closing mark
    /// (`0x6fbf80`), which the preview reads and clears.
    pub(crate) pitched: bool,
    /// The camera aim pitch mouselook last pitched the mover from, `None` while it does not.
    pub(crate) mouse_seen: Option<f32>,
}

impl VehicleAim {
    /// `0x5fb510`: the input control's stored pitch target ends.
    pub(crate) fn clear_stored(&mut self) {
        self.stored = None;
    }
}

/// The pitch limits a record sets: its own under `flags & 0x40`, else ±π/2.
pub(super) fn limits(rec: &VehicleRec) -> (f32, f32) {
    if rec.flags & 0x40 != 0 {
        (rec.pitch_min, rec.pitch_max)
    } else {
        (-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2)
    }
}

/// The pitch clamped to the record's limits (`0x5fb3bf`: its `0x40` pair at `0x5fb3c5`, else
/// ±π/2 at `0x5fb3f2`).
fn clamp(rec: Option<&VehicleRec>, pitch: f32) -> f32 {
    match rec.map(limits) {
        Some((min, _)) if pitch < min => min,
        Some((_, max)) if max <= pitch => max,
        _ => pitch,
    }
}

/// The mover's pose for a pitch set on another unit (`set_unit_pitch`).
pub(super) struct MoverPose {
    pub(super) guid: u64,
    pub(super) flags: MoveFlags,
    pub(super) flags2: u16,
    pub(super) pos: [f32; 3],
    pub(super) orientation: f32,
}

impl MoverPose {
    fn send(&self, net: &crate::net::NetCommands, opcode: u16, flags: MoveFlags, pitch: f32) {
        let _ = net.0.send(ClientCommand::Vehicle(VehicleCommand::Pitch {
            opcode,
            mover: self.guid,
            flags,
            flags2: self.flags2,
            pos: self.pos,
            orientation: self.orientation,
            pitch,
        }));
    }
}

/// The `VEHICLE_ANGLE_UPDATE`s a step owes, in order: each the normalised pitch and the pitch, for
/// the caller to raise at its step.
pub(super) type Angles = Vec<[f32; 2]>;

/// `0x5fb3a0` on the mover: clamp the pitch, then queue the movement event — a full-speed pitcher
/// the pitch-to-angle target (`0x6ef490`, event `0x36`), any other the pitch set (`0x6ee460`,
/// event `0x14`), reporting the angle at once for a record with `0x400` (`0x5fb494`).
pub(super) fn set_pitch(
    aim: &mut VehicleAim,
    player: &mut Player,
    rec: Option<&VehicleRec>,
    pitch: f32,
    time: u32,
    angles: &mut Angles,
) {
    let pitch = clamp(rec, pitch);
    // Marked on both arms: the reference's mark closes the function.
    aim.pitched = true;
    if player.move_flags2() & FLAG2_FULL_SPEED_PITCHING != 0 {
        // `0x5fb428`-`0x5fb45f`: the same target while one is stored queues nothing.
        if aim.stored != Some(pitch) {
            player.driven.queue.enqueue(Queued {
                time,
                event: MoveEvent::PitchToAngle(pitch),
            });
        }
        aim.stored = Some(pitch);
        return;
    }
    player.queue_pitch(pitch, time);
    if let Some(rec) = rec.filter(|r| r.flags & 0x400 != 0) {
        angles.push(super::control::angle_update(rec, pitch));
    }
}

/// `0x5fb3a0` on an aim unit other than the mover (`0x5f9d20`: the vehicle the mover sits in a
/// control seat of): the pitch clamped by its record, set on its own movement and reported under
/// its guid (`0x6ee460`), the angle update normalised by the mover's record (`0x5fa910`). A unit
/// that pitches at full speed turns over frames (`0x72d470`), which only the mover's drive runs:
/// `None`, nothing set.
pub(super) fn set_unit_pitch(
    unit: &MoverPose,
    rec: Option<&VehicleRec>,
    mover_rec: Option<&VehicleRec>,
    pitch: f32,
    net: &crate::net::NetCommands,
    angles: &mut Angles,
) -> Option<f32> {
    if unit.flags2 & FLAG2_FULL_SPEED_PITCHING != 0 {
        return None;
    }
    let pitch = clamp(rec, pitch);
    unit.send(net, opcode::MSG_MOVE_SET_PITCH, unit.flags, pitch);
    if let (Some(_), Some(mover_rec)) = (rec.filter(|r| r.flags & 0x400 != 0), mover_rec) {
        angles.push(super::control::angle_update(mover_rec, pitch));
    }
    Some(pitch)
}

/// The mouse's say in the aim this frame.
pub(super) struct MouseAim {
    /// Mouselook syncs the mover's facing to the camera (`0x5fa110`).
    pub(super) syncing: bool,
    /// The camera may pitch the mover (`0x5fa790`).
    pub(super) can_pitch: bool,
    /// The row aims with the mouse's vertical motion, the camera's pitch held (`0x5fba60`).
    pub(super) held: bool,
    /// The camera's aim pitch, for the camera route.
    pub(super) camera_pitch: f32,
    /// The held look's pitch motion since the last frame, for the motion route.
    pub(super) delta: f32,
}

/// Mouselook's two routes to the pitch setter. A row that holds the camera's pitch takes the
/// mouse's vertical motion onto the held aim (`0x5fba60`); any other takes the camera's pitch
/// past the row's `MouseLookOffsetPitch` as it syncs the facing (`0x6023d0`, `0x5fbe70`). This
/// pitch's sign is the reference's camera pitch negated, as the mover pitch takes it. Each route
/// queues its pitch set at the clock the sync read (`0x86ae20` at `0x6025aa`).
pub(super) fn mouse_aim(
    aim: &mut VehicleAim,
    player: &mut Player,
    rec: &VehicleRec,
    mouse: &MouseAim,
    time: u32,
    angles: &mut Angles,
) {
    if !mouse.syncing {
        aim.mouse_seen = None;
        return;
    }
    if !mouse.can_pitch {
        return;
    }
    if mouse.held {
        if mouse.delta != 0.0 {
            let from = aim.stored.unwrap_or(player.driven.block.pitch);
            set_pitch(aim, player, Some(rec), from + mouse.delta, time, angles);
            player.synced.clear_pitch_started();
        }
        return;
    }
    if aim.mouse_seen != Some(mouse.camera_pitch) {
        aim.mouse_seen = Some(mouse.camera_pitch);
        let pitch = rec.mouse_look_offset_pitch + mouse.camera_pitch;
        set_pitch(aim, player, Some(rec), pitch, time, angles);
        player.synced.clear_pitch_started();
    }
}

/// The row aims with the mouse's motion and holds the camera's pitch: `flags & 0x40040000` is
/// `0x40000`, off water and out of flight (`0x756f00`).
pub(super) fn holds_camera_pitch(rec: &VehicleRec, move_flags: MoveFlags) -> bool {
    !move_flags.intersects(SWIMMING | FLYING) && rec.flags & 0x4004_0000 == 0x4_0000
}

/// `0x5fa790`'s mover terms: alive, not stunned, standing, and, for a mover whose extra flags
/// pitch it (`0x20`) on land, a row that lets the camera pitch it (`0x40000`).
pub(super) fn camera_may_pitch(
    rec: Option<&VehicleRec>,
    move_flags: MoveFlags,
    flags2: u16,
    alive_and_standing: bool,
) -> bool {
    if !alive_and_standing {
        return false;
    }
    if flags2 & FLAG2_CAN_PITCH != 0 && !move_flags.intersects(SWIMMING | FLYING) {
        return rec.is_some_and(|r| r.flags & 0x4_0000 != 0);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mover() -> Player {
        let mut p = Player::default();
        p.driven.block.pitch_rate = std::f32::consts::PI;
        p
    }

    fn rec() -> VehicleRec {
        VehicleRec {
            flags: 0x40 | 0x400,
            pitch_min: -0.5,
            pitch_max: 1.0,
            ..Default::default()
        }
    }

    fn queued(p: &Player) -> Vec<(u32, MoveEvent)> {
        p.driven.queue.timed()
    }

    /// A plain mover queues the clamped pitch set and reports an aiming record's angle at once;
    /// a record without `0x400` reports nothing there.
    #[test]
    fn a_pitch_set_queues_within_the_limits_and_reports_an_aiming_record() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        let mut angles = Vec::new();
        set_pitch(&mut aim, &mut p, Some(&rec()), 2.0, 100, &mut angles);
        assert!(aim.pitched, "the preview sees the pitch");
        assert_eq!(p.mover_pitch(), 1.0, "the clamped pitch");
        assert_eq!(queued(&p), [(100, MoveEvent::Pitch(1.0))]);
        assert_eq!(angles, [super::super::control::angle_update(&rec(), 1.0)]);
        let plain = VehicleRec {
            flags: 0x40,
            ..rec()
        };
        let mut angles = Vec::new();
        set_pitch(&mut aim, &mut p, Some(&plain), 0.5, 200, &mut angles);
        assert!(angles.is_empty(), "no 0x400, no immediate angle");
        assert_eq!(
            queued(&p),
            [(100, MoveEvent::Pitch(1.0)), (200, MoveEvent::Pitch(0.5))]
        );
    }

    /// A full-speed mover queues the pitch-to-angle event (`0x5fb428`'s stored target rule): the
    /// same target while one is held queues nothing and no angle is reported at the set.
    #[test]
    fn a_full_speed_pitch_queues_the_pitch_to_angle_event_once() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        p.set_move_flags2(FLAG2_FULL_SPEED_PITCHING);
        let mut angles = Vec::new();
        set_pitch(&mut aim, &mut p, Some(&rec()), 0.5, 100, &mut angles);
        assert!(angles.is_empty(), "the full-speed arm reports no angle");
        assert_eq!(queued(&p), [(100, MoveEvent::PitchToAngle(0.5))]);
        assert_eq!(aim.stored, Some(0.5));
        set_pitch(&mut aim, &mut p, Some(&rec()), 0.5, 200, &mut angles);
        assert_eq!(
            queued(&p).len(),
            1,
            "the stored target queues nothing again"
        );
        set_pitch(&mut aim, &mut p, Some(&rec()), 0.8, 300, &mut angles);
        assert_eq!(queued(&p).last().unwrap().1, MoveEvent::PitchToAngle(0.8));
        assert_eq!(aim.stored, Some(0.8));
        aim.clear_stored();
        set_pitch(&mut aim, &mut p, Some(&rec()), 0.8, 400, &mut angles);
        assert_eq!(
            queued(&p).len(),
            3,
            "a cleared target queues the same pitch again"
        );
    }

    fn mouse(syncing: bool, held: bool, camera_pitch: f32, delta: f32) -> MouseAim {
        MouseAim {
            syncing,
            can_pitch: true,
            held,
            camera_pitch,
            delta,
        }
    }

    /// The camera route: the camera's aim pitch past the row's offset, once per change, queued
    /// at the sync's clock, and a fresh start after mouselook ends.
    #[test]
    fn mouselook_queues_the_vehicle_pitch_by_the_camera_past_its_offset() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        let rec = VehicleRec {
            mouse_look_offset_pitch: 0.25,
            ..rec()
        };
        let mut angles = Vec::new();
        mouse_aim(
            &mut aim,
            &mut p,
            &rec,
            &mouse(true, false, 0.25, 0.0),
            100,
            &mut angles,
        );
        assert_eq!(p.mover_pitch(), 0.5);
        assert!(aim.pitched, "the preview sees the pitch");
        assert_eq!(angles, [super::super::control::angle_update(&rec, 0.5)]);
        assert_eq!(queued(&p), [(100, MoveEvent::Pitch(0.5))]);
        mouse_aim(
            &mut aim,
            &mut p,
            &rec,
            &mouse(true, false, 0.25, 0.0),
            200,
            &mut Vec::new(),
        );
        assert_eq!(queued(&p).len(), 1, "a still camera queues nothing more");
        mouse_aim(
            &mut aim,
            &mut p,
            &rec,
            &mouse(false, false, 0.25, 0.0),
            300,
            &mut Vec::new(),
        );
        assert_eq!(aim.mouse_seen, None, "mouselook ended");
        mouse_aim(
            &mut aim,
            &mut p,
            &rec,
            &mouse(true, false, 0.25, 0.0),
            400,
            &mut Vec::new(),
        );
        assert_eq!(
            queued(&p).len(),
            2,
            "the next mouselook takes the camera at once"
        );
    }

    /// The motion route: the held aim moves by the mouse's pitch motion from the stored target or
    /// the mover's pitch, the camera's pitch untouched.
    #[test]
    fn a_held_camera_pitch_aims_by_the_mouse_motion() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        p.driven.block.pitch = 0.25;
        mouse_aim(
            &mut aim,
            &mut p,
            &rec(),
            &mouse(true, true, 0.9, 0.125),
            100,
            &mut Vec::new(),
        );
        assert_eq!(p.mover_pitch(), 0.375);
        mouse_aim(
            &mut aim,
            &mut p,
            &rec(),
            &mouse(true, true, 0.9, 0.0),
            200,
            &mut Vec::new(),
        );
        assert_eq!(queued(&p), [(100, MoveEvent::Pitch(0.375))]);
        aim.stored = Some(0.5);
        mouse_aim(
            &mut aim,
            &mut p,
            &rec(),
            &mouse(true, true, 0.9, 0.125),
            300,
            &mut Vec::new(),
        );
        assert_eq!(p.mover_pitch(), 0.625, "the held target is the base");
    }

    /// No pitch while mouselook may not pitch the mover, or does not sync its facing.
    #[test]
    fn a_gated_mouse_does_not_pitch() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        let gated = MouseAim {
            can_pitch: false,
            ..mouse(true, false, 0.5, 0.0)
        };
        mouse_aim(&mut aim, &mut p, &rec(), &gated, 100, &mut Vec::new());
        mouse_aim(
            &mut aim,
            &mut p,
            &rec(),
            &mouse(false, true, 0.0, 0.5),
            200,
            &mut Vec::new(),
        );
        assert!(queued(&p).is_empty());
    }

    /// A pitch on a unit other than the mover snaps on its own movement and reports over the
    /// mover's record for a `0x400` unit.
    #[test]
    fn an_aim_unit_pitch_snaps_and_reports_by_the_mover_record() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = crate::net::NetCommands(tx);
        let unit = MoverPose {
            guid: 0xF150_0000_0000_0001,
            flags: MoveFlags::empty(),
            flags2: 0,
            pos: [0.0; 3],
            orientation: 0.0,
        };
        let mut angles = Vec::new();
        let set = set_unit_pitch(&unit, Some(&rec()), Some(&rec()), 2.0, &net, &mut angles);
        assert_eq!(set, Some(1.0));
        assert_eq!(
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::Vehicle(VehicleCommand::Pitch { opcode, pitch, .. }) => {
                        Some((opcode, pitch))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(opcode::MSG_MOVE_SET_PITCH, 1.0)]
        );
        assert_eq!(angles, [super::super::control::angle_update(&rec(), 1.0)]);
    }

    /// The row's two bits pick the mouse route, on land; `0x20` movers need the row's camera bit.
    #[test]
    fn the_row_picks_the_mouse_route() {
        let with = |flags| VehicleRec {
            flags,
            ..Default::default()
        };
        assert!(holds_camera_pitch(&with(0x4_0000), MoveFlags::empty()));
        assert!(!holds_camera_pitch(&with(0x4004_0000), MoveFlags::empty()));
        assert!(!holds_camera_pitch(&with(0x4_0000), SWIMMING));
        assert!(camera_may_pitch(
            Some(&with(0)),
            MoveFlags::empty(),
            0,
            true
        ));
        assert!(!camera_may_pitch(
            Some(&with(0)),
            MoveFlags::empty(),
            FLAG2_CAN_PITCH,
            true
        ));
        assert!(camera_may_pitch(
            Some(&with(0x4_0000)),
            MoveFlags::empty(),
            FLAG2_CAN_PITCH,
            true
        ));
        assert!(camera_may_pitch(
            Some(&with(0)),
            FLYING,
            FLAG2_CAN_PITCH,
            true
        ));
        assert!(!camera_may_pitch(
            Some(&with(0x4_0000)),
            MoveFlags::empty(),
            0,
            false
        ));
    }
}
