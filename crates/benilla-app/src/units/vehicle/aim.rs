//! The mover's aim pitch: the movement layer owns it. The pitch set (`0x5fb3a0`) clamps a
//! requested pitch to the vehicle record's limits and, for a mover whose extra flags pitch at full
//! speed (`0x10`), queues a pitch-to-angle event (`0x6ef490`, event `0x36`), else the pitch set
//! (`0x6ee460`, event `0x14`). The held pitch keys (`0x5fb1a0`) queue their start through the
//! unit's start (`0x6f1310`): a record with `0x40` turns that into the pitch-to-angle event at its
//! limit, any other into the start-pitch event (`0xe`, `0xf`); the executor queues the stop at the
//! limit (`0x6ef7a0`, event `0x33`). A set into a record with `0x400` reports its angle at once
//! (`0x5fa910`); the per-frame report (`0x5fab70` -> `0x5fa910`) reads the pitching mover each
//! frame. Mouselook's pitch sets run inside the relative move (`0x5fba60` at `0x512ce7`), each at
//! that move's own clock (`0x5fbb94`, `0x6025aa`).

use crate::player::move_queue::{MoveEvent, Queued};
use crate::player::{Player, MOUSELOOK_PITCH_CLAMP};
use crate::units::creature_anim::move_flags::{MoveFlags, FLYING, SWIMMING};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_formats::VehicleRec;
use benilla_protocol::messages::opcode;

use benilla_session::net::{ClientCommand, VehicleCommand};

/// `MOVEMENTFLAG2_FULL_SPEED_PITCHING`: a pitch request queues the pitch-to-angle turn
/// (`0x5fb422`) rather than a pitch set.
pub(super) const FLAG2_FULL_SPEED_PITCHING: u16 = 0x10;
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
}

impl VehicleAim {
    /// `0x5fb510`: the input control's stored pitch target ends.
    pub(crate) fn clear_stored(&mut self) {
        self.stored = None;
    }
}

/// The vehicle record's pitch fields a set reads (`0x5fb3a0`: the `0x40` limits and the `0x400`
/// angle report; `0x5fbe70`: the mouse-look offset at `0x5fbee8`), copied so a relative move keeps
/// no table borrow across its own writes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct AimRow {
    flags: u32,
    pitch_min: f32,
    pitch_max: f32,
    mouse_look_offset_pitch: f32,
}

impl AimRow {
    pub(crate) fn of(rec: &VehicleRec) -> Self {
        Self {
            flags: rec.flags,
            pitch_min: rec.pitch_min,
            pitch_max: rec.pitch_max,
            mouse_look_offset_pitch: rec.mouse_look_offset_pitch,
        }
    }

    /// The pitch limits a record sets: its own under `flags & 0x40`, else ±π/2.
    fn limits(&self) -> (f32, f32) {
        if self.flags & 0x40 != 0 {
            (self.pitch_min, self.pitch_max)
        } else {
            (-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2)
        }
    }

    /// `0x5fa910`'s normalised pitch over the row's limits and the pitch.
    fn angle_update(&self, pitch: f32) -> [f32; 2] {
        super::control::angle_update_limits(self.flags, self.pitch_min, self.pitch_max, pitch)
    }
}

/// The pitch clamped to the row's limits (`0x5fb3bf`: its `0x40` pair at `0x5fb3c5`, else ±π/2 at
/// `0x5fb3f2`); no row leaves it as the caller gave it (`0x5fb415`).
fn clamp(row: Option<AimRow>, pitch: f32) -> f32 {
    match row.map(|r| r.limits()) {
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
    fn send(
        &self,
        net: &benilla_session::net::NetCommands,
        opcode: u16,
        flags: MoveFlags,
        pitch: f32,
    ) {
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
pub(crate) type Angles = Vec<[f32; 2]>;

/// `0x5fb3a0` on the mover: clamp the pitch, then queue the movement event — a full-speed pitcher
/// the pitch-to-angle target (`0x6ef490`, event `0x36`), any other the pitch set (`0x6ee460`,
/// event `0x14`), reporting the angle at once for a record with `0x400` (`0x5fb494`).
pub(super) fn set_pitch(
    aim: &mut VehicleAim,
    player: &mut Player,
    row: Option<AimRow>,
    pitch: f32,
    time: u32,
    angles: &mut Angles,
) {
    let pitch = clamp(row, pitch);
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
    if let Some(row) = row.filter(|r| r.flags & 0x400 != 0) {
        angles.push(row.angle_update(pitch));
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
    net: &benilla_session::net::NetCommands,
    angles: &mut Angles,
) -> Option<f32> {
    if unit.flags2 & FLAG2_FULL_SPEED_PITCHING != 0 {
        return None;
    }
    let row = rec.map(AimRow::of);
    let pitch = clamp(row, pitch);
    unit.send(net, opcode::MSG_MOVE_SET_PITCH, unit.flags, pitch);
    if let (Some(_), Some(mover_row)) = (
        row.filter(|r| r.flags & 0x400 != 0),
        mover_rec.map(AimRow::of),
    ) {
        angles.push(mover_row.angle_update(pitch));
    }
    Some(pitch)
}

/// One relative move's or free-look sync's vehicle aim facts, read live from the mover: the
/// record's pitch fields and the gates of `0x5fa110`, `0x756f00` and `0x5fa790`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AimFacts {
    row: AimRow,
    /// `0x5fa110`: the turn bit and the mover's gates are live for this call.
    syncing: bool,
    /// `0x756f00`: the row holds the camera's pitch and takes the mouse's motion.
    held: bool,
    /// `0x5fa790`: the camera may pitch the mover.
    may_pitch: bool,
}

impl AimFacts {
    /// `0x756f00` at `0x5fbb23`: the camera's pitch stays still and the mouse's motion drives the
    /// aim.
    pub(crate) fn holds_pitch(&self) -> bool {
        self.syncing && self.held
    }

    /// The suppressed route's gate: `0x756f00` at `0x5fbb23` and `0x5fa790` at `0x5fbb6d`.
    fn held_route(&self) -> bool {
        self.holds_pitch() && self.may_pitch
    }

    /// The camera route's gate: `0x756f00` at `0x6025e1` (not suppressing) and `0x5fa790` at
    /// `0x5fbe76`.
    fn camera_route(&self) -> bool {
        self.syncing && !self.held && self.may_pitch
    }

    /// Either route sets: the camera's on any sync, the suppressed one inside a relative move.
    fn sets_pitch(&self, moved: bool) -> bool {
        self.camera_route() || (moved && self.held_route())
    }
}

/// `0x5fbb3d`-`0x5fbba2`: the suppressed route inside the relative move: the stored aim (else the
/// mover's pitch) plus the move's pitch delta, set at the move's clock (`0x5fb3a0` at `0x5fbb9d`,
/// `0x86ae20` at `0x5fbb94`), and the pitch-key started bit cleared (`0x5fbba2`).
pub(super) fn held_mouse_pitch(
    aim: &mut VehicleAim,
    player: &mut Player,
    facts: AimFacts,
    delta: f32,
    time: u32,
    angles: &mut Angles,
) {
    if !facts.held_route() {
        return;
    }
    let from = aim.stored.unwrap_or(player.driven.block.pitch);
    set_pitch(aim, player, Some(facts.row), from + delta, time, angles);
    player.synced.clear_pitch_started();
}

/// `0x5fbe70` at `0x6025f4` (`0x6025aa`'s clock): the camera route inside the free-look sync: the
/// sync's camera aim pitch (`0x602469`) clamped to ±89° (`0x602475`-`0x602499`) plus the row's
/// `MouseLookOffsetPitch` (`0x5fbee8`), set on every sync the camera may pitch, whether or not the
/// camera moved; the pitch-key started bit clears (`0x5fbefb`).
pub(super) fn camera_mouse_pitch(
    aim: &mut VehicleAim,
    player: &mut Player,
    facts: AimFacts,
    camera_pitch: f32,
    time: u32,
    angles: &mut Angles,
) {
    if !facts.camera_route() {
        return;
    }
    let camera_aim = camera_pitch.clamp(-MOUSELOOK_PITCH_CLAMP, MOUSELOOK_PITCH_CLAMP);
    let pitch = facts.row.mouse_look_offset_pitch + camera_aim;
    set_pitch(aim, player, Some(facts.row), pitch, time, angles);
    player.note_mouse_aim_pitch(camera_aim);
    player.synced.clear_pitch_started();
}

/// The active mover's vehicle facts read live at a relative move (`0x5fba60`) or a free-look sync
/// (`0x6023d0`), so the suppression (`0x756f00`) and pitch gate (`0x5fa790`) are the mover's state
/// at that call, not a frame earlier.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // the mover's three optional components, one query
pub(crate) struct LiveAim<'w, 's> {
    mover: Query<
        'w,
        's,
        (
            Option<&'static super::Vehicle>,
            Option<&'static benilla_session::net::ObjectStore>,
            Option<&'static super::Passenger>,
            Option<&'static benilla_session::net::Guid>,
        ),
        With<benilla_session::net::ActiveMover>,
    >,
    vehicles: Query<'w, 's, &'static super::Vehicle>,
    tables: Option<Res<'w, super::VehicleTables>>,
    aim: Option<ResMut<'w, VehicleAim>>,
    pub(crate) hold: super::MoverHold<'w, 's>,
    far_sight: Option<Res<'w, crate::player::far_sight::FarSightCamera>>,
}

impl LiveAim<'_, '_> {
    /// The mover's vehicle aim facts and its legal facing range about its deck (`0x6eaa50`, read
    /// by the sync's clamp `0x71c1e0`) at this call; `turn_bit` is the input control's turn channel
    /// (`0x5fa110`).
    #[allow(clippy::type_complexity)] // the facts and the facing range, one read
    pub(crate) fn facts(
        &self,
        player: &Player,
        turn_bit: bool,
    ) -> (Option<AimFacts>, Option<(f32, f32)>) {
        let Ok((vehicle, store, seat, guid)) = self.mover.single() else {
            return (None, None);
        };
        let Some(tables) = self.tables.as_deref() else {
            return (None, None);
        };
        let Some(rec) = vehicle.and_then(|v| tables.vehicle(v.id)) else {
            return (None, None);
        };
        let deck = player.transport_yaw();
        let facing = vehicle
            .and_then(|v| super::facing::legal_range(rec, v.raw_facing))
            .map(|(min, max)| (min + deck, max + deck));
        let syncing = turn_bit
            && super::targeting::may_sync_facing(
                store,
                seat,
                self.hold.index.as_deref(),
                &self.vehicles,
                tables,
            );
        let flags = player.move_flags();
        let facts = AimFacts {
            row: AimRow::of(rec),
            syncing,
            held: holds_camera_pitch(rec, flags),
            may_pitch: self.may_pitch(Some(rec), store, guid, player),
        };
        (Some(facts), facing)
    }

    /// `0x5fa790` on the mover at this call, with its vehicle record if it has one.
    fn may_pitch(
        &self,
        rec: Option<&VehicleRec>,
        store: Option<&benilla_session::net::ObjectStore>,
        guid: Option<&benilla_session::net::Guid>,
        player: &Player,
    ) -> bool {
        let alive_and_standing = store.is_some_and(|s| {
            !s.0.unit_is_dead()
                && s.0.unit_flags() & super::targeting::UNIT_FLAG_STUNNED == 0
                && s.0.unit_stand_state() == 0
        });
        let prevented = guid.is_some_and(|g| self.hold.holds(g.0));
        let camera_target = self
            .far_sight
            .as_deref()
            .and_then(|c| c.0)
            .or_else(|| self.hold.self_guid.as_deref().and_then(|g| g.0));
        let follows_mover = guid.is_some_and(|g| camera_target == Some(g.0));
        camera_may_pitch(
            rec,
            player.move_flags(),
            player.move_flags2(),
            alive_and_standing,
        ) && !player.path_holds()
            && !prevented
            && follows_mover
    }

    /// Whether this sync's sets reach the mover's pitch set (`0x5fb47b`): with a vehicle record
    /// its camera route, or a relative move's suppressed one, else `0x5fa790` alone. A full-speed
    /// pitcher takes another set (`0x5fb426`).
    pub(crate) fn sets_pitch(
        &self,
        vehicle: Option<AimFacts>,
        moved: bool,
        player: &Player,
    ) -> bool {
        if player.move_flags2() & FLAG2_FULL_SPEED_PITCHING != 0 {
            return false;
        }
        match vehicle {
            Some(f) => f.sets_pitch(moved),
            None => self
                .mover
                .single()
                .is_ok_and(|(_, store, _, guid)| self.may_pitch(None, store, guid, player)),
        }
    }

    /// The suppressed route's set at this move's clock (`0x5fbb3d`-`0x5fbba2`).
    pub(crate) fn held_pitch(
        &mut self,
        facts: AimFacts,
        player: &mut Player,
        delta: f32,
        time: u32,
        angles: &mut Angles,
    ) {
        if let Some(aim) = self.aim.as_deref_mut() {
            held_mouse_pitch(aim, player, facts, delta, time, angles);
        }
    }

    /// The camera route's set at this sync's clock (`0x5fbe70` at `0x6025f4`); the sync's aim
    /// pitch is what mouselook last pitched the mover from.
    pub(crate) fn sync_pitch(
        &mut self,
        facts: AimFacts,
        player: &mut Player,
        camera_pitch: f32,
        time: u32,
        angles: &mut Angles,
    ) {
        if !facts.camera_route() {
            return;
        }
        if let Some(aim) = self.aim.as_deref_mut() {
            camera_mouse_pitch(aim, player, facts, camera_pitch, time, angles);
        }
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
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&rec())),
            2.0,
            100,
            &mut angles,
        );
        assert!(aim.pitched, "the preview sees the pitch");
        assert_eq!(p.mover_pitch(), 1.0, "the clamped pitch");
        assert_eq!(queued(&p), [(100, MoveEvent::Pitch(1.0))]);
        assert_eq!(angles, [super::super::control::angle_update(&rec(), 1.0)]);
        let plain = VehicleRec {
            flags: 0x40,
            ..rec()
        };
        let mut angles = Vec::new();
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&plain)),
            0.5,
            200,
            &mut angles,
        );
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
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&rec())),
            0.5,
            100,
            &mut angles,
        );
        assert!(angles.is_empty(), "the full-speed arm reports no angle");
        assert_eq!(queued(&p), [(100, MoveEvent::PitchToAngle(0.5))]);
        assert_eq!(aim.stored, Some(0.5));
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&rec())),
            0.5,
            200,
            &mut angles,
        );
        assert_eq!(
            queued(&p).len(),
            1,
            "the stored target queues nothing again"
        );
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&rec())),
            0.8,
            300,
            &mut angles,
        );
        assert_eq!(queued(&p).last().unwrap().1, MoveEvent::PitchToAngle(0.8));
        assert_eq!(aim.stored, Some(0.8));
        aim.clear_stored();
        set_pitch(
            &mut aim,
            &mut p,
            Some(AimRow::of(&rec())),
            0.8,
            400,
            &mut angles,
        );
        assert_eq!(
            queued(&p).len(),
            3,
            "a cleared target queues the same pitch again"
        );
    }

    fn facts(syncing: bool, held: bool, may_pitch: bool) -> AimFacts {
        AimFacts {
            row: AimRow::of(&VehicleRec {
                mouse_look_offset_pitch: 0.25,
                ..rec()
            }),
            syncing,
            held,
            may_pitch,
        }
    }

    /// A vehicle mover's sync sets the pitch by its camera route, or by the suppressed one a
    /// relative move runs ahead of it (`0x5fbb9d`); a gated mover by neither.
    #[test]
    fn the_routes_that_set_a_vehicles_pitch() {
        for moved in [false, true] {
            assert!(facts(true, false, true).sets_pitch(moved));
            assert_eq!(facts(true, true, true).sets_pitch(moved), moved);
            assert!(!facts(true, false, false).sets_pitch(moved));
            assert!(!facts(false, false, true).sets_pitch(moved));
        }
    }

    /// The camera route (`0x5fbe70` at `0x6025f4`): the sync's camera aim pitch plus the row's
    /// offset, queued at the sync's clock on every sync, whether or not the camera moved, and a
    /// call that does not sync, is suppressed or may not pitch sets nothing.
    #[test]
    fn mouselook_queues_the_vehicle_pitch_by_the_camera_past_its_offset() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        let row = facts(true, false, true);
        let rec = VehicleRec {
            mouse_look_offset_pitch: 0.25,
            ..rec()
        };
        let mut angles = Vec::new();
        camera_mouse_pitch(&mut aim, &mut p, row, 0.25, 100, &mut angles);
        assert_eq!(p.mover_pitch(), 0.5);
        assert!(aim.pitched, "the preview sees the pitch");
        assert_eq!(angles, [super::super::control::angle_update(&rec, 0.5)]);
        assert_eq!(queued(&p), [(100, MoveEvent::Pitch(0.5))]);
        camera_mouse_pitch(&mut aim, &mut p, row, 0.25, 200, &mut Vec::new());
        assert_eq!(
            queued(&p).len(),
            2,
            "a still camera still sets the mover's pitch on the sync"
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(false, false, true),
            0.5,
            300,
            &mut Vec::new(),
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, true, true),
            0.5,
            400,
            &mut Vec::new(),
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, false, false),
            0.5,
            500,
            &mut Vec::new(),
        );
        assert_eq!(
            queued(&p).len(),
            2,
            "no sync, suppressed or gated sets nothing"
        );
    }

    /// `0x6023d0` clamps the camera aim to ±89° (`0x602475`-`0x602499`) before `0x5fbe70` adds the
    /// row's `MouseLookOffsetPitch` (`0x5fbee8`): the offset lands past the clamp, and the aim
    /// never does.
    #[test]
    fn the_camera_route_clamps_the_aim_before_the_rows_offset() {
        let wide = |flags| VehicleRec {
            flags,
            pitch_min: -3.0,
            pitch_max: 3.0,
            mouse_look_offset_pitch: 0.25,
            ..rec()
        };
        let row = |rec: &VehicleRec| AimFacts {
            row: AimRow::of(rec),
            syncing: true,
            held: false,
            may_pitch: true,
        };
        let mut aim = VehicleAim::default();
        let mut p = mover();
        let rec = wide(0x40);
        camera_mouse_pitch(&mut aim, &mut p, row(&rec), 2.0, 100, &mut Vec::new());
        assert_eq!(p.mover_pitch(), MOUSELOOK_PITCH_CLAMP + 0.25);
        camera_mouse_pitch(&mut aim, &mut p, row(&rec), -2.0, 200, &mut Vec::new());
        assert_eq!(p.mover_pitch(), -MOUSELOOK_PITCH_CLAMP + 0.25);
        let plain = VehicleRec {
            mouse_look_offset_pitch: 0.0,
            ..wide(0)
        };
        camera_mouse_pitch(&mut aim, &mut p, row(&plain), 2.0, 300, &mut Vec::new());
        assert_eq!(
            p.mover_pitch(),
            MOUSELOOK_PITCH_CLAMP,
            "a record without 0x40 still takes the clamped aim"
        );
    }

    /// The motion route (`0x5fbb3d`-`0x5fbba2`): the held aim moves by the move's pitch delta
    /// from the stored target or the mover's pitch, set at the move's clock.
    #[test]
    fn a_held_camera_pitch_aims_by_the_mouse_motion() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        p.driven.block.pitch = 0.25;
        let held = facts(true, true, true);
        held_mouse_pitch(&mut aim, &mut p, held, 0.125, 100, &mut Vec::new());
        assert_eq!(p.mover_pitch(), 0.375);
        // The movement idle runs the set on the block; a still pointer sets that pitch again.
        p.driven.block.pitch = 0.375;
        held_mouse_pitch(&mut aim, &mut p, held, 0.0, 200, &mut Vec::new());
        assert_eq!(
            queued(&p),
            [
                (100, MoveEvent::Pitch(0.375)),
                (200, MoveEvent::Pitch(0.375))
            ]
        );
        aim.stored = Some(0.5);
        held_mouse_pitch(&mut aim, &mut p, held, 0.125, 300, &mut Vec::new());
        assert_eq!(p.mover_pitch(), 0.625, "the held target is the base");
    }

    /// No pitch while mouselook may not pitch the mover, does not sync its facing, or the row
    /// takes the other route.
    #[test]
    fn a_gated_mouse_does_not_pitch() {
        let mut aim = VehicleAim::default();
        let mut p = mover();
        held_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, true, false),
            0.5,
            100,
            &mut Vec::new(),
        );
        held_mouse_pitch(
            &mut aim,
            &mut p,
            facts(false, true, true),
            0.5,
            200,
            &mut Vec::new(),
        );
        held_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, false, true),
            0.5,
            300,
            &mut Vec::new(),
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, false, false),
            0.5,
            400,
            &mut Vec::new(),
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(false, false, true),
            0.5,
            500,
            &mut Vec::new(),
        );
        camera_mouse_pitch(
            &mut aim,
            &mut p,
            facts(true, true, true),
            0.5,
            600,
            &mut Vec::new(),
        );
        assert!(queued(&p).is_empty());
    }

    /// A pitch on a unit other than the mover snaps on its own movement and reports over the
    /// mover's record for a `0x400` unit.
    #[test]
    fn an_aim_unit_pitch_snaps_and_reports_by_the_mover_record() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = benilla_session::net::NetCommands(tx);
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
