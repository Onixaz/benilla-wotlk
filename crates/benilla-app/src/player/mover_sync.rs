//! A binding verb's engine half inside its call, with the `World` lent: the mover sync
//! (`0x5fbbc0`) a bit change owes, the same sync at each handler that runs it, and the one-shots.
//! Each emitter queues its move event on the mover inside the call (`0x6ec090`), stamped with the
//! call's time, and the movement idle's update runs the queue in call order (`0x6ef860` at
//! `0x6f0b58`).

use bevy::prelude::*;

use super::follow::FollowState;
use super::move_queue::{MoveEvent, Queued};
use super::state::MoverInput;
use super::{Approach, CameraControl, Player};
use crate::host::bindings::{BindingsState, Input};
use benilla_session::net::{Embodied, ObjectStore};

/// Each channel's started bit as the last sync left it (the input control's word, `0x10000` move,
/// `0x20000` strafe, `0x40000` turn, `0x80000` pitch, `0x100000` vertical), held as the direction
/// it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Synced {
    turn: i8,
    forward: i8,
    strafe: i8,
    vertical: i8,
    pitch: i8,
    /// The walk's tracking move and turn bits as their last toggle left them.
    track: (bool, bool),
}

/// One of the sync's emitters, by the started bit it owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    Move,
    Strafe,
    Vertical,
    Turn,
    Pitch,
}

/// What a sync reads at its head (`0x5fbbc0`): the mover's gates (`0x5fac90` at `0x5fbc4c`,
/// `0x5fa0d0` at `0x5fbc64`), the word's directions, and the mover's flags as its block holds
/// them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Head {
    may_move: bool,
    may_turn: bool,
    /// The move emitter's direction, forward positive (`0x5fae70`).
    forward: i32,
    /// The move emitter runs forward reading no key (`0x5fae81`-`0x5fae93`).
    forced: bool,
    /// The strafe emitter's direction, left positive (`0x5fafb0`).
    strafe: i32,
    /// The turn emitter's direction, left positive (`0x5fb0b0`).
    turn: i32,
    /// The vertical emitter's direction, up positive (`0x5face0`).
    vertical: i32,
    /// The pitch keys' direction, up positive (`0x5fb1a0`).
    pitch: i32,
    /// The word's player look (`0x2000001`), under which the turn keys strafe.
    look: bool,
    /// The mover's second word refuses strafes (`0x74b9a0`), so the turn keys turn under the look.
    no_strafe: bool,
    /// The block's flags and second word.
    flags: u32,
    flags2: u16,
    /// A path holds the mover: a refused emitter clears its bit with no stop (`0x5fbcb5`).
    on_spline: bool,
    /// A vehicle record with `0x40` turns a pitch start into the pitch-to-angle target at its
    /// limits (`0x6f1310` -> `0x6ef490`).
    aim_limits: Option<(f32, f32)>,
    /// The call's time raised to the last update's (`0x5fbc29`), which each event takes.
    time: u32,
}

impl Head {
    /// Swimming or flying (`0x5facf3`).
    fn afloat(&self) -> bool {
        self.flags & (benilla_movement::flags::SWIMMING | benilla_movement::flags::FLYING) != 0
    }
}

/// The input word a sync reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Word {
    /// As its bits are held.
    Whole,
    /// Without its move, turn and autorun bits (`0x1330` at `0x5fbf21`).
    Stopped,
}

/// The second word's `FULL_SPEED_PITCHING`, under which the vertical keys pitch (`0x5fad24`).
const FULL_SPEED_PITCHING: u16 = 0x10;
/// The second word's `ALWAYS_ALLOW_PITCHING`, under which the pitch keys pitch on land
/// (`0x5fbd53`).
const ALWAYS_PITCHES: u16 = 0x20;

/// The active mover's fields and vehicle, found by its guid as the sync finds it (`0x5fbbc4`-
/// `0x5fbbe1`): the setter's sync (`0x729205`) runs ahead of [`Embodied`] moving to the new mover.
#[derive(bevy::ecs::system::SystemParam)]
struct MoverUnit<'w, 's> {
    global: Option<Res<'w, crate::units::vehicle::MoverGlobal>>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    embodied: Query<'w, 's, Entity, With<Embodied>>,
    units: Query<
        'w,
        's,
        (
            &'static ObjectStore,
            Option<&'static crate::units::vehicle::Vehicle>,
        ),
    >,
}

impl MoverUnit<'_, '_> {
    /// The global's unit, or the body we are on where no global is kept.
    fn get(&self) -> Option<(&ObjectStore, Option<&crate::units::vehicle::Vehicle>)> {
        let named = self
            .global
            .as_ref()
            .and_then(|g| self.index.as_ref()?.0.get(&g.0).copied());
        let unit = named.or_else(|| self.embodied.single().ok())?;
        self.units.get(unit).ok()
    }
}

/// Whether the active mover names no unit in view, where an input verb returns at once (`0x5fbbed`,
/// `0x5fbfa6`, `0x5fab14`).
fn no_mover(
    global: Option<&crate::units::vehicle::MoverGlobal>,
    index: Option<&benilla_session::net::GuidIndex>,
) -> bool {
    global.is_some_and(|g| g.0 == 0 || index.is_some_and(|i| !i.0.contains_key(&g.0)))
}

/// The sync's head (`0x5fbbc0`) over the input `word`, the mover's gates and its flags; with
/// `allowed` false (`0x73c611`) the mover may neither move nor turn. `None` with no mover to
/// steer, where the sync returns at once (`0x5fbbed`).
fn plan(
    In((allowed, word, time)): In<(bool, Word, u32)>,
    binds: Res<BindingsState>,
    mut player: ResMut<Player>,
    rig: Option<Res<CameraControl>>,
    mover: MoverUnit,
    mode: Option<Res<crate::spell::auto_combat::CombatModeFlags>>,
    tables: Option<Res<crate::units::vehicle::VehicleTables>>,
    aim: Option<Res<crate::units::vehicle::VehicleAim>>,
    hold: crate::units::vehicle::MoverHold,
) -> Option<Head> {
    if no_mover(mover.global.as_deref(), mover.index.as_deref()) {
        return None;
    }
    // The active player's far-sight bit, as the far-sight toggle left it (`0x5fa0ad`).
    let remote_view = mode.is_some_and(|m| m.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0);
    let unit = mover.get();
    let (may_move, may_turn) = gates_of(&player, unit.map(|u| u.0), remote_view, &hold)?;
    // The move emitter forces forward on the mover's `UNIT_FIELD_FLAGS_2` `0x40` (`0x5fae81`-
    // `0x5fae8f`) or its vehicle that cannot stop (`0x74bb90` at `0x5fae93`), reading no key.
    let forced = forced_of(&player, unit, tables.as_deref());
    let rec = unit.and_then(|(_, v)| tables.as_deref()?.vehicle(v?.id));
    let aim_limits = rec
        .filter(|r| r.flags & 0x40 != 0)
        .map(|r| (r.pitch_min, r.pitch_max));
    let whole = word == Word::Whole;
    let held = |i| i32::from(binds.pressed(i));
    let stoppable = |i| if whole { held(i) } else { 0 };
    let both = binds.steering() || rig.as_ref().is_some_and(|r| r.world_mouse.both());
    let look = both || rig.is_some_and(|r| r.look == Some(super::camera::LookButton::Right));
    let (turn_left, turn_right) = (stoppable(Input::TurnLeft), stoppable(Input::TurnRight));
    let forward = super::state::forward_axis(
        whole && binds.pressed(Input::MoveForward),
        whole && binds.pressed(Input::MoveBackward),
        both,
        whole && player.autorun,
    );
    // Under the look the turn keys strafe too (`0x5fafbc`); the mover refuses that strafe under
    // `NO_STRAFE` (`0x988b00`).
    let strafe = held(Input::StrafeLeft) - held(Input::StrafeRight)
        + if look { turn_left - turn_right } else { 0 };
    let keys = aim.as_deref().map_or([false; 2], |a| a.keys);
    let b = &player.driven.block;
    let head = Head {
        may_move: may_move && allowed,
        may_turn: may_turn && allowed,
        forward,
        forced,
        strafe,
        turn: turn_left - turn_right,
        vertical: held(Input::Ascend) - held(Input::Descend),
        pitch: i32::from(keys[0]) - i32::from(keys[1]),
        look,
        no_strafe: player.move_flags2() & super::input::NO_STRAFE != 0,
        flags: b.flags,
        flags2: player.move_flags2(),
        on_spline: player.path_holds(),
        aim_limits,
        time,
    };
    // A refused move drops autorun (`0x5fbcff`).
    if !head.may_move {
        player.autorun = false;
    }
    Some(head)
}

/// Our mover runs forward whatever the input: its `UNIT_FIELD_FLAGS_2` `0x40` or its vehicle that
/// cannot stop (`0x74bb90`), afloat read off the movement block's own word (`0x74bbab`).
fn forced_of(
    player: &Player,
    unit: Option<(&ObjectStore, Option<&crate::units::vehicle::Vehicle>)>,
    tables: Option<&crate::units::vehicle::VehicleTables>,
) -> bool {
    unit.is_some_and(|(store, vehicle)| {
        let vehicle_flags = vehicle.and_then(|v| Some(tables?.vehicle(v.id)?.flags));
        super::input::forced_forward(
            store.0.unit_flags2(),
            vehicle_flags,
            player.driven.block.flags
                & (benilla_movement::flags::SWIMMING | benilla_movement::flags::FLYING)
                != 0,
        )
    })
}

/// [`forced_of`] on the world as it stands.
fn forced_now(
    player: Res<Player>,
    mover: MoverUnit,
    tables: Option<Res<crate::units::vehicle::VehicleTables>>,
) -> bool {
    forced_of(&player, mover.get(), tables.as_deref())
}

/// What one emitter does with its direction.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// Nothing.
    Hold,
    /// Its start, through the unit's start (`0x72e5d0` and its siblings), which clears the
    /// tracking and closes the loot first; the bit takes the direction.
    Start(MoveEvent, i8),
    /// Its stop, the bit cleared.
    Stop(MoveEvent),
    /// The bit cleared with nothing queued.
    Clear,
}

/// A pitch start's queued event: on a record with `0x40` the pitch-to-angle target at its limit
/// (`0x6f1310` -> `0x6ef490`), else the pitch start itself (`0x6f1367`).
fn pitch_start_event(up: bool, aim_limits: Option<(f32, f32)>) -> MoveEvent {
    match aim_limits {
        Some((min, max)) => MoveEvent::PitchToAngle(if up { max } else { min }),
        None => MoveEvent::StartPitch { up },
    }
}

/// The move emitter (`0x5fae70`): a start while its bit is clear or while the mover's flags still
/// run the other way (`0x5faf62`, `0x5faf91`); with no direction, the stop (`0x5faed9`).
fn move_step(bit: i8, h: &Head) -> Step {
    use benilla_movement::flags as mf;
    let dir = if h.forced { 1 } else { h.forward.signum() };
    match dir {
        0 if bit != 0 => Step::Stop(MoveEvent::Stop),
        0 => Step::Hold,
        1 if bit == 0 || h.flags & mf::BACKWARD != 0 => {
            Step::Start(MoveEvent::Start { forward: true }, 1)
        }
        -1 if bit == 0 || h.flags & mf::FORWARD != 0 => {
            Step::Start(MoveEvent::Start { forward: false }, -1)
        }
        _ => Step::Hold,
    }
}

/// The strafe emitter (`0x5fafb0`): a start only while its bit is clear (`0x5fb071`).
fn strafe_step(bit: i8, h: &Head) -> Step {
    let dir = h.strafe.signum() as i8;
    match dir {
        0 if bit != 0 => Step::Stop(MoveEvent::StopStrafe),
        0 => Step::Hold,
        _ if bit == 0 => Step::Start(MoveEvent::StartStrafe { left: dir > 0 }, dir),
        _ => Step::Hold,
    }
}

/// The vertical emitter (`0x5face0`): off a mover neither swimming nor flying its bit clears
/// unsent (`0x5facf3`); under `FULL_SPEED_PITCHING` it pitches, restarting over the opposite pitch
/// (`0x5fad3b`, `0x5fad65`); else it ascends or descends, restarting over the opposite flag
/// (`0x5fae25`, `0x5fae50`).
fn vertical_step(bit: i8, h: &Head) -> Step {
    use benilla_movement::flags as mf;
    if !h.afloat() {
        return if bit != 0 { Step::Clear } else { Step::Hold };
    }
    let dir = h.vertical.signum() as i8;
    let pitching = h.flags2 & FULL_SPEED_PITCHING != 0;
    let (up_again, down_again) = if pitching {
        (h.flags & mf::PITCH_DOWN != 0, h.flags & mf::PITCH_UP != 0)
    } else {
        (h.flags & mf::DESCENDING != 0, h.flags & mf::ASCENDING != 0)
    };
    let (start, stop) = if pitching {
        (MoveEvent::StartPitch { up: dir > 0 }, MoveEvent::StopPitch)
    } else {
        (
            MoveEvent::StartAscend { up: dir > 0 },
            MoveEvent::StopAscend,
        )
    };
    match dir {
        0 if bit != 0 => Step::Stop(stop),
        0 => Step::Hold,
        1 if bit == 0 || up_again => Step::Start(start, 1),
        -1 if bit == 0 || down_again => Step::Start(start, -1),
        _ => Step::Hold,
    }
}

/// The turn emitter (`0x5fb0b0`): the turn keys turn unless they strafe under the look
/// (`0x5fb0df`), a start only while its bit is clear (`0x5fb169`).
fn turn_step(bit: i8, h: &Head) -> Step {
    let dir = h.turn.signum() as i8;
    if (!h.look || h.no_strafe) && dir != 0 {
        if bit == 0 {
            return Step::Start(MoveEvent::StartTurn { left: dir > 0 }, dir);
        }
        return Step::Hold;
    }
    if bit != 0 {
        Step::Stop(MoveEvent::StopTurn)
    } else {
        Step::Hold
    }
}

/// The pitch keys' emitter (`0x5fb1a0`): nothing under the look (`0x5fb1a9`); a start only while
/// its bit is clear, the stop with no direction.
fn pitch_step(bit: i8, h: &Head) -> Step {
    if h.look {
        return Step::Hold;
    }
    let dir = h.pitch.signum() as i8;
    match dir {
        0 if bit != 0 => Step::Stop(MoveEvent::StopPitch),
        0 => Step::Hold,
        _ if bit == 0 => Step::Start(MoveEvent::StartPitch { up: dir > 0 }, dir),
        _ => Step::Hold,
    }
}

/// A refused emitter (`0x5fbcb5`-`0x5fbdfc`): a standing bit clears, its stop queued unless a path
/// holds the mover; the pitch's stop only while swimming or flying (`0x5fbdeb`).
fn refused_step(bit: i8, stop: MoveEvent, sends: bool) -> Step {
    match bit {
        0 => Step::Hold,
        _ if sends => Step::Stop(stop),
        _ => Step::Clear,
    }
}

/// The clock now (`0x86ae20`).
fn clock_now(world: &World) -> u32 {
    crate::host::async_clock::now(world)
}

/// The time a verb's call carries: the input event being handled, or the last one handled for a
/// call outside an input event (`0xb499a4` read at `0x5fc216`,
/// [`crate::host::async_clock::InputEventTime`]).
pub(crate) fn input_time(world: &World) -> u32 {
    world
        .get_resource::<crate::host::async_clock::InputEventTime>()
        .map_or(0, |t| t.0)
}

/// A call's time `t` raised to the movement's last update (`0x5fbc29`-`0x5fbc3f`).
fn raised(world: &World, t: u32) -> u32 {
    match world
        .get_resource::<Player>()
        .and_then(|p| p.driven.last_ms)
    {
        Some(l) if (t.wrapping_sub(l) as i32) < 0 => l,
        _ => t,
    }
}

/// Queues `event` on the mover we drive at `time` (`0x6ebc70`, `0x6ec090`).
pub(super) fn queue_at(world: &mut World, event: MoveEvent, time: u32) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.driven.queue.enqueue(Queued { time, event });
    }
}

/// One emitter in its turn, its bit read live: moving, it stands a seated body, whose stand syncs
/// again (`0x6e2b71`), with the move emitter's free-look sync (`0x5faf21`), then clears AFK
/// unforced (`0x5faf49`, `0x5fb056`, `0x5fb14e`, `0x5fae0c`); then its step. A start ends the
/// tracking and closes the loot (`0x7272c0` at `0x72e606`, `0x523640` at `0x72e653`) before it
/// queues its event, as the pitch's stop does (`0x72e9b0`).
fn emit(world: &mut World, ch: Channel, h: &Head, legs: (bool, bool), step: fn(i8, &Head) -> Step) {
    let (stand, afk) = legs;
    if stand && seated(world) {
        super::posture::set_stand(world, 0);
        if ch == Channel::Move {
            let _ = world.run_system_cached(face_body_to_camera);
        }
    }
    if afk {
        crate::windows::chat::input::clear_afk(world, false);
    }
    let Some(bit) = world
        .get_resource_mut::<Player>()
        .map(|mut p| *p.synced.bit(ch))
    else {
        return;
    };
    apply(world, ch, step(bit, h), h.time, h, true);
}

/// A step's queueing at the sync's `time` and its bit. A pitch start on a record with `0x40`
/// becomes the pitch-to-angle target at the record's limit (`0x6f1310` -> `0x6ef490`); a plain
/// pitch start unlinks the stop-pitch-at-angle event (`0x6f13c1`) and runs the stop callback
/// (`0x6f13d1` -> `0x5fb510`); a pitch stop unlinks it too (`0x6eecf7`) and, from the input
/// (`report_stop`), reports the mover's pitch at once (`0x5fb247`, `0x5fadb2`).
fn apply(world: &mut World, ch: Channel, step: Step, time: u32, h: &Head, report_stop: bool) {
    let (event, bit, clears) = match step {
        Step::Hold => return,
        Step::Start(e, dir) => {
            let e = match e {
                MoveEvent::StartPitch { up } => pitch_start_event(up, h.aim_limits),
                other => other,
            };
            (Some(e), dir, true)
        }
        Step::Stop(e) => (Some(e), 0, e == MoveEvent::StopPitch),
        Step::Clear => (None, 0, false),
    };
    if clears {
        end_auto_move(world);
        crate::windows::loot::close_on_move_start_now(world);
    }
    let mut started_plain = false;
    let mut stopped_pitch = false;
    if let Some(e) = event {
        match e {
            MoveEvent::StartPitch { .. } => started_plain = true,
            MoveEvent::StopPitch => stopped_pitch = true,
            _ => {}
        }
        if started_plain || stopped_pitch {
            if let Some(mut player) = world.get_resource_mut::<Player>() {
                player.driven.queue.unlink_stop_pitch_at_angle();
            }
        }
        queue_at(world, e, time);
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        *player.synced.bit(ch) = bit;
    }
    if started_plain {
        if let Some(mut aim) = world.get_resource_mut::<crate::units::vehicle::VehicleAim>() {
            aim.clear_stored();
        }
        let pitch = world
            .get_resource::<Player>()
            .map_or(0.0, |p| p.driven.block.pitch);
        crate::units::vehicle::report_angle(world, pitch);
    }
    if stopped_pitch && report_stop {
        let pitch = world
            .get_resource::<Player>()
            .map_or(0.0, |p| p.driven.block.pitch);
        crate::units::vehicle::report_angle(world, pitch);
    }
}

/// The sync with the `World` lent (`0x5fbbc0`), each emitter in its turn: a mover that may move
/// runs the move (`0x5fae70` at `0x5fbd7f`), strafe (`0x5fafb0` at `0x5fbd88`) and vertical
/// (`0x5face0` at `0x5fbd91`) emitters, else, after the tracking clear for a mover that may not
/// turn either (`0x7272c0` at `0x5fbc88`), stops them (`0x5fbcba`, `0x5fbcee`, `0x5fbd34`) and
/// drops autorun (`0x5fbcff`); then the turn emitter (`0x5fb0b0` at `0x5fbd48`) and, for a mover
/// swimming, flying or always pitching, the pitch keys' (`0x5fb1a0` at `0x5fbd6a`), or their
/// stops (`0x71ae40` at `0x5fbdbd`, `0x72e9b0` at `0x5fbdf7`).
fn run_sync(world: &mut World, allowed: bool, time: u32) {
    sync_word(world, allowed, Word::Whole, time);
}

/// [`run_sync`] over the input `word`.
fn sync_word(world: &mut World, allowed: bool, word: Word, time: u32) {
    let time = raised(world, time);
    let Ok(Some(h)) = world.run_system_cached_with(plan, (allowed, word, time)) else {
        return;
    };
    if h.may_move {
        let moving = h.forced || h.forward != 0;
        emit(world, Channel::Move, &h, (moving, moving), move_step);
        let strafing = h.strafe != 0;
        emit(
            world,
            Channel::Strafe,
            &h,
            (strafing, strafing),
            strafe_step,
        );
        // The pitching vertical emitter returns before the AFK clear (`0x5fad24`).
        let floats = h.afloat() && h.vertical != 0 && h.flags2 & FULL_SPEED_PITCHING == 0;
        emit(world, Channel::Vertical, &h, (false, floats), vertical_step);
    } else {
        if !h.may_turn {
            end_auto_move(world);
        }
        let sends = !h.on_spline;
        for (ch, stop) in [
            (Channel::Move, MoveEvent::Stop),
            (Channel::Strafe, MoveEvent::StopStrafe),
            (Channel::Vertical, MoveEvent::StopAscend),
        ] {
            let bit = world.resource_mut::<Player>().synced.bit(ch).to_owned();
            apply(world, ch, refused_step(bit, stop, sends), h.time, &h, false);
        }
    }
    if h.may_turn {
        let turning = (!h.look || h.no_strafe) && h.turn != 0;
        emit(world, Channel::Turn, &h, (turning, turning), turn_step);
        if h.afloat() || h.flags2 & ALWAYS_PITCHES != 0 {
            emit(world, Channel::Pitch, &h, (false, false), pitch_step);
        }
    } else {
        let sends = !h.on_spline;
        let turn = world.resource_mut::<Player>().synced.turn;
        apply(
            world,
            Channel::Turn,
            refused_step(turn, MoveEvent::StopTurn, sends),
            h.time,
            &h,
            false,
        );
        let pitch = world.resource_mut::<Player>().synced.pitch;
        apply(
            world,
            Channel::Pitch,
            refused_step(pitch, MoveEvent::StopPitch, sends && h.afloat()),
            h.time,
            &h,
            false,
        );
    }
}

/// The mover sync inside the verb's call (`0x5fbbc0`), after its bit change and cast abort, at
/// the input event's time (`0x5fc216`).
pub(crate) fn resync_mover(world: &mut World) {
    let time = input_time(world);
    run_sync(world, true, time);
}

/// The sync a handler runs at its own step, its raises fired before the handler goes on: the
/// unit flags' stun bit (`0x728f91`), a death and a revive (`0x73f3f3`, `0x73f42b`), the second
/// flags' feign death with `allowed` false (`0x73c620`) and force-move bit (`0x73c817`), a new
/// active mover (`0x729205`, `0x717ccb`), a vehicle seat (`0x748ff4`) and far sight (`0x6e294d`,
/// `0x6e2a3d`, `0x6e2aef`), and each send that syncs: an ack (`0x74167a`, `0x7415ce`), the flight
/// report (`0x741659`), a spline's done (`0x71f28a`) and a monster move on the mover (`0x73d18b`).
pub(crate) fn sync_at_site(world: &mut World, allowed: bool) {
    let time = clock_now(world);
    sync_at(world, allowed, time);
}

/// The window deactivate's sync after its bit clear, at the clock it reads (`0x86ae20` at
/// `0x5fc979`, `0x5fbbc0` at `0x5fc981`), not at the last input event's time.
pub(crate) fn deactivate_sync(world: &mut World) {
    sync_at_site(world, true);
}

/// [`sync_at_site`] at `time`: a flight report's sync runs at the executor's time (`0x741659`,
/// its time pushed at `0x741651`).
pub(crate) fn sync_at(world: &mut World, allowed: bool, time: u32) {
    crate::ui_host::script_calls::in_call_step(world, |world| run_sync(world, allowed, time));
}

/// The input's stop at `time` (`0x5fbf10`): the held move, turn and autorun bits let go and synced
/// (`0x5fbf36`), then put back and synced again (`0x5fbf74`). The strafes stay held; the cast abort
/// between (`0x5fbf6a`) is our own body's alone (`0x5faa70`), and here we drive a vehicle.
pub(crate) fn stop_input(world: &mut World, time: u32) {
    use benilla_ui::script::HeldInput as H;
    let stopped = [H::MoveForward, H::MoveBackward, H::TurnLeft, H::TurnRight]
        .into_iter()
        .fold(0, |w, i| w | i.bit());
    let held = world
        .get_resource::<BindingsState>()
        .map_or(0, |b| b.control_word());
    let autorun = world.get_resource::<Player>().is_some_and(|p| p.autorun);
    crate::ui_host::script_calls::in_call_step(world, |world| {
        if held & stopped != 0 || autorun {
            sync_word(world, true, Word::Stopped, time);
            if let Some(mut player) = world.get_resource_mut::<Player>() {
                player.autorun = autorun;
            }
        }
        run_sync(world, true, time);
    });
}

/// Our leave of the vehicle we drive, off it or for the seat `to`, on its queue at `time`
/// (`0x6ef540`, `0x6ef5a0`), not raised to the last update as a sync's events are (`0x5fbc3f`).
pub(crate) fn queue_leave(world: &mut World, to: Option<(u64, u8)>, time: u32) {
    queue_at(world, MoveEvent::LeaveVehicle { to }, time);
}

/// A cast's move stop on the mover's queue at `time` (`0x80b4de` -> `0x6ecde0`), behind the
/// passenger stop's re-pressed start: in the input pass 12340's frame time is past the last update,
/// which ours can trail, so it is raised with the syncs' (`0x5fbc29`). The held input's bits stay.
pub(crate) fn queue_stop(world: &mut World, time: u32) {
    let time = raised(world, time);
    queue_at(world, MoveEvent::Stop, time);
}

/// The input's halted bits clear (`0x5f95e0`), the move, strafe, turn and pitch, so the next sync
/// takes up the keys still held: a spline's done (`0x71f280`) and a teleport's ack (`0x7415bf`).
pub(crate) fn halted(world: &mut World) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.synced.halt();
    }
}

/// The `World` lent to the movement idle's sends: the sync a send runs (`0x74167a`, `0x741659`,
/// `0x7415ce`) runs there with it, its raises fired before the next send.
impl super::movement_net::StreamHost for World {
    fn player(&mut self) -> &mut Player {
        self.resource_mut::<Player>().into_inner()
    }

    fn sync(&mut self, halt: bool) {
        if halt {
            halted(self);
        }
        sync_at_site(self, true);
    }
}

/// A movement the server starts on `guid`, at its receipt (`0x72aec0(1, 0)`: a teleport's at
/// `0x72d33b`, a knockback's inlined at `0x72d1be`-`0x72d236`): on our active mover, the tracking
/// clear with its stop leg (`0x72aefc`, `0x72d1e9`), then an open loot's close (`0x523640`).
pub(crate) fn server_moves_mover(world: &mut World, guid: u64, what: &str) {
    let own = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    let mover = world
        .get_resource::<Player>()
        .and_then(|p| p.foreign_mover)
        .or(own);
    if mover != Some(guid) {
        return;
    }
    if let (true, Some(player)) = (tracking(world), world.get_resource::<Player>()) {
        super::move_trace::auto_move(what, player.pos, player.pos);
    }
    end_auto_move(world);
    crate::ui_host::script_calls::in_call_step(
        world,
        crate::windows::loot::close_on_move_start_now,
    );
}

/// The walk's tracking bits as the world frame's idle's tracking tick left them (`0x7317a0` at
/// `0x6deb8c`), each toggled through `0x5fbe10`, which syncs the mover on a change (`0x5fbe64`):
/// the turn bit on in the facing step (`0x731674`) or off past it (`0x731aef`), then the walk's
/// start (`0x72ecf0` at `0x731edc`) or stop (`0x71aee0` at `0x731f06`); a tick that cleared the
/// tracking (`0x7272c0` at `0x731969`, `0x731c62`) stops the walk before the turn. A clear
/// outside the tick runs its stop leg at its call ([`end_auto_move`], [`drop_auto_move`]) and
/// leaves its bits synced here; a refused arm's cancel (`0x727400`) toggles no bit and is caught
/// here. The tick's other work after a toggle raises and sends nothing, so each sync runs here,
/// its raises fired, before the next idle.
pub(super) fn sync_tracking_bits(world: &mut World) {
    let Some((was, now)) = world.get_resource_mut::<Player>().map(|mut p| {
        let now = (p.auto_forward, p.auto_turning);
        (std::mem::replace(&mut p.synced.track, now), now)
    }) else {
        return;
    };
    let (walk, turn) = (was.0 != now.0, was.1 != now.1);
    if !tracking(world) {
        stop_leg(world, walk && was.0, turn);
        return;
    }
    if turn {
        sync_at_site(world, true);
    }
    match (walk, now.0) {
        (true, true) => auto_move_walk_start(world),
        (true, false) => stop_leg(world, true, false),
        _ => {}
    }
}

/// A tracking walk's start (`0x72ecf0`): its input bit's change syncs the mover (`0x5fbe10` at
/// `0x72ed0b`, the sync at `0x5fbe64`), then its own move start (`0x72e5d0` at `0x72ed2d`), the
/// tracking's own flag keeping the clear off, closes the loot (`0x523640` at `0x72e653`) and
/// queues the start (`0x6ecb50` at `0x72e669`).
fn auto_move_walk_start(world: &mut World) {
    sync_at_site(world, true);
    crate::ui_host::script_calls::in_call_step(world, |world| {
        crate::windows::loot::close_on_move_start_now(world);
        let time = raised(world, clock_now(world));
        queue_at(world, MoveEvent::Start { forward: true }, time);
    });
}

/// The sync's gates on the mover we drive, ours or a unit we control: whether it may move and
/// turn; `None` with no active mover to steer, where the sync returns at once (`0x5fbbed`).
fn gates_of(
    player: &Player,
    store: Option<&ObjectStore>,
    remote_view: bool,
    hold: &crate::units::vehicle::MoverHold,
) -> Option<(bool, bool)> {
    if !player.active || player.detached {
        return None;
    }
    let store = store?;
    let gate = MoverInput {
        dead: store.0.unit_is_dead(),
        view_is_out: super::state::view_is_out(player.foreign_mover.is_none(), remote_view),
        vehicle: hold.gates(player),
    };
    // Both gates call the precondition, which refuses a path without `0x400` (`0x5fa08e`): the
    // move's at `0x5fac98`, the turn's at `0x5fa0d8`.
    let free = !player.path_holds();
    Some((
        gate.may_translate(player.modes.rooted) && free,
        gate.may_turn(store.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0) && free,
    ))
}

impl Synced {
    /// The started directions: move (forward positive), strafe and turn (left positive),
    /// vertical (up positive).
    #[cfg(test)]
    pub(crate) fn started(&self) -> [i8; 4] {
        [self.forward, self.strafe, self.vertical, self.turn]
    }

    /// A move or strafe the input started stands (`0x10000`, `0x20000`).
    pub(crate) fn moving(&self) -> bool {
        self.forward != 0 || self.strafe != 0
    }

    /// A turn the input started stands (`0x40000`).
    pub(crate) fn turning(&self) -> bool {
        self.turn != 0
    }

    /// The camera pitch set clears the pitch-key started bit (`0x5fbba2`, `0x5fbefb`).
    pub(crate) fn clear_pitch_started(&mut self) {
        self.pitch = 0;
    }

    /// The halted bits clear (`0x5f95e0`): the move, strafe, turn and pitch.
    pub(crate) fn halt(&mut self) {
        self.forward = 0;
        self.strafe = 0;
        self.turn = 0;
        self.pitch = 0;
    }

    /// The world entry's reset clears every bit of the word, the started ones with it, and sends
    /// no stop (`0x5fac60`).
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The started bit `c`'s emitter owns.
    fn bit(&mut self, c: Channel) -> &mut i8 {
        match c {
            Channel::Move => &mut self.forward,
            Channel::Strafe => &mut self.strafe,
            Channel::Vertical => &mut self.vertical,
            Channel::Turn => &mut self.turn,
            Channel::Pitch => &mut self.pitch,
        }
    }
}

/// The free look's sync outside a relative move (`0x6023d0`), on a stand (`0x5faf21`) and on the
/// bit set that first holds both mouse channels (`0x5fa2bc`), past its gate (`0x5fa110`): a mover
/// that may turn, under the turn bit (`[ic+4] & 0x2000001`), standing, takes the camera's facing
/// and the aim's pitch through their sets at the sync's own clock read (`0x6025aa`).
fn face_body_to_camera(world: &mut World) {
    let Ok(Some(turned)) = world.run_system_cached(camera_sync) else {
        return;
    };
    super::controller::close_loot_for_pitch_set(world, turned);
    let _ = world.run_system_cached_with(super::controller::look_sets, turned);
}

/// [`face_body_to_camera`]'s sync, past its gate.
fn camera_sync(
    clock: crate::host::async_clock::AsyncClock,
    player: Res<Player>,
    rig: Option<ResMut<CameraControl>>,
    binds: Option<Res<BindingsState>>,
    mut cam: Query<&mut super::FlyCam>,
    mover: Query<&ObjectStore, With<Embodied>>,
    mode: Option<Res<crate::spell::auto_combat::CombatModeFlags>>,
    live: crate::units::vehicle::LiveAim,
    options: Res<super::camera_dynamics::CameraOptions>,
) -> Option<super::controller::Turned> {
    let (Some(mut rig), Ok(store), Ok(mut cam)) = (rig, mover.single(), cam.single_mut()) else {
        return None;
    };
    // The precondition (`0x5fa060` at `0x5fa11b`): the far-sight latch (`0x5fa0ad`) and a path
    // without `0x400` (`0x5fa08e`) refuse it.
    let gate = MoverInput {
        dead: store.0.unit_is_dead(),
        view_is_out: super::state::view_is_out(
            player.foreign_mover.is_none(),
            mode.is_some_and(|m| m.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0),
        ),
        vehicle: live.hold.gates(&player),
    };
    let may_turn =
        gate.may_turn(store.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0) && !player.path_holds();
    let standing = player.committed_stand_state(store.0.unit_stand_state()) == 0;
    let turn_bit =
        rig.world_mouse.scripted() || binds.is_some_and(|b| b.pressed(Input::TurnOrAction));
    if !(may_turn && turn_bit && standing) {
        return None;
    }
    // The mover's vehicle facts at the sync (`0x6023d0`): its facing clamp (`0x71c1e0`) and its
    // pitch route (`0x5fbe70` at `0x6025f4`) read the mover now.
    let (vehicle, facing_range) = live.facts(&player, true);
    rig.vehicle_facing = facing_range;
    let facing = super::camera::body_facing_from_camera(&mut rig, &mut cam);
    let sync = super::camera::LookSync {
        facing,
        aim_pitch: super::camera::limit_sync_pitch(
            cam.pitch + rig.smart_pivot.bias(),
            player.auto_forward || player.auto_turning,
            Some(store),
            &rig,
            &options,
        ),
        at: clock.now(),
        held_pitch_delta: 0.0,
    };
    Some(super::controller::Turned {
        sync,
        at: sync.at,
        vehicle,
        turns_body: true,
        moved: false,
    })
}

/// The committed stand state is not standing.
fn seated(world: &mut World) -> bool {
    world
        .run_system_cached(
            |player: Res<Player>, mover: Query<&ObjectStore, With<Embodied>>| {
                let byte = mover.single().map_or(0, |s| s.0.unit_stand_state());
                player.committed_stand_state(byte) != 0
            },
        )
        .unwrap_or(false)
}

/// The tracking clear with its stop leg (`0x7272c0(0, 1)` at `0x528fdf`, `0x5fbc88`, `0x72e606`, `0x72908d`,
/// `0x72aefc`, `0x72d1e9`): a follow's `AUTOFOLLOW_END` (`0x727306`), then the walk's stop
/// (`0x71aee0` at `0x727397`), whose input bit's clear syncs the mover past the forced run's gate
/// (`0x71aef2`-`0x71af03`; `0x5fbe10` at `0x71af18`, the sync at `0x5fbe64`), then the turn bit's
/// clear with its own sync (`0x5fbe10` at `0x7273ab`); the pitch bit's (`0x7273bf`) has no state
/// here. Each raise fires at its step.
pub(crate) fn end_auto_move(world: &mut World) {
    drop_auto_move(world, false);
}

/// The clear a facing or pitch set of our mover runs ahead of its event (`0x72ea86`, `0x72eb06`:
/// `0x7272c0(0, 1)`), with anything tracked (`0x72ea6e`). The walk's own sets hold it off (bit
/// `0x1` of `0xca1200`: `0x73161a`, `0x72ed5d`), so steering does not call this.
pub(crate) fn set_ends_auto_move(world: &mut World) {
    if tracking(world) {
        end_auto_move(world);
    }
}

/// A follow or a Click to Move walk is on (`[0xca11f4]` not `0xd`).
fn tracking(world: &World) -> bool {
    world
        .get_resource::<FollowState>()
        .is_some_and(|f| f.guid.is_some())
        || world
            .get_resource::<Approach>()
            .is_some_and(Approach::active)
}

/// The tracking clear (`0x7272c0`) with its stop leg, `face` its first flag: on the active mover
/// with an auto-move on, a follow's `AUTOFOLLOW_END` (`0x727306`), then with `face` and the tracked
/// object in view the turn bit's set (`0x5fbe10` at `0x727379`, the sync at `0x5fbe64`; the facing
/// global it writes at `0x727360` has no state here), then the stop leg ([`stop_leg`]).
pub(crate) fn drop_auto_move(world: &mut World, face: bool) {
    let faces = face && tracked_in_view(world);
    if crate::windows::follow::end_follow(world) {
        info!("follow: ended by the tracking clear");
    }
    if let Some(mut approach) = world.get_resource_mut::<Approach>() {
        if approach.active() {
            info!("approach: ended by the tracking clear");
            approach.stop();
        }
    }
    let Some((walked, turned)) = world.get_resource_mut::<Player>().map(|mut player| {
        player.auto_as_move = false;
        player.synced.track = (false, false);
        (
            std::mem::take(&mut player.auto_forward),
            std::mem::take(&mut player.auto_turning),
        )
    }) else {
        return;
    };
    if faces && !turned {
        sync_at_site(world, true);
    }
    stop_leg(world, walked, turned || faces);
}

/// The tracked guid the clear reads (`0x72731a`) resolves to a unit in view (`0x727333`): the
/// followee, or the object or enemy an approach walks to.
fn tracked_in_view(world: &World) -> bool {
    let guid = world
        .get_resource::<FollowState>()
        .and_then(|f| f.guid)
        .or_else(|| world.get_resource::<Approach>().and_then(Approach::tracked));
    let index = world.get_resource::<benilla_session::net::GuidIndex>();
    guid.is_some_and(|g| index.is_some_and(|i| i.0.contains_key(&g)))
}

/// The tracking clear's stop leg once its bits are taken (`0x7272c0` with its second flag): the
/// walk's stop past the forced run's gate (`0x71aee0` at `0x727397`, gated at `0x71aef2`-`0x71af03`)
/// clears its bit, which syncs the mover (`0x5fbe10` at `0x71af18`, the sync at `0x5fbe64`), then a
/// mover we control still moving forward or back (`0x71af25`-`0x71af38`) queues its stop
/// (`0x6ecde0` at `0x71af48`) and drops the move bit and autorun (`0x5f95f0` at `0x71af54`); then
/// the turn bit's clear (`0x5fbe10` at `0x7273ab`) syncs again.
pub(super) fn stop_leg(world: &mut World, walked: bool, turned: bool) {
    let forced = world.run_system_cached(forced_now).unwrap_or(false);
    if walked && !forced {
        sync_at_site(world, true);
        let stops = world.get_resource::<Player>().is_some_and(|p| {
            p.active
                && !p.detached
                && p.driven.block.flags
                    & (benilla_movement::flags::FORWARD | benilla_movement::flags::BACKWARD)
                    != 0
        });
        if stops {
            crate::ui_host::script_calls::in_call_step(world, |world| {
                let time = raised(world, clock_now(world));
                queue_at(world, MoveEvent::Stop, time);
            });
            if let Some(mut player) = world.get_resource_mut::<Player>() {
                player.synced.forward = 0;
                player.autorun = false;
            }
        }
    }
    if turned {
        sync_at_site(world, true);
    }
}

/// Both channels held, by the bindings' bits or the world's buttons: the both-button run.
fn both_held(world: &World) -> bool {
    world
        .get_resource::<BindingsState>()
        .is_some_and(BindingsState::steering)
        || world
            .get_resource::<CameraControl>()
            .is_some_and(|r| r.world_mouse.both())
}

/// A Start's bit in the call (`0x5fa170`): a forward or backward key, or the transition into the
/// both-button run, clears autorun (`test cl,0x30` after the set); a bit already set changes
/// nothing.
pub(crate) fn start(world: &mut World, input: benilla_ui::script::HeldInput) {
    use benilla_ui::script::HeldInput;
    if matches!(
        input,
        HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove
    ) {
        super::camera::arm_click_in_call(world, input == HeldInput::TurnOrAction);
    }
    let was_both = both_held(world);
    let was_mouse = mouse_bits(world);
    let Some(mut binds) = world.get_resource_mut::<BindingsState>() else {
        return;
    };
    let was_set = binds.control_word() & input.bit() != 0;
    binds.apply_script_input(benilla_ui::script::BindingInput::Start(input));
    if !was_mouse && mouse_bits(world) {
        free_look_enabled(world);
        crate::ui_host::script::mouse_mode_relative(world);
    }
    let now_both = !was_both && both_held(world);
    if !was_set && now_both {
        sync_both_channels(world);
    }
    let cancels = !was_set
        && super::state::autorun_cancelled(
            input == HeldInput::MoveForward,
            input == HeldInput::MoveBackward,
            now_both,
            false,
        );
    if cancels {
        if let Some(mut player) = world.get_resource_mut::<Player>() {
            player.autorun = false;
        }
    }
}

/// A binding function's bit clear inside its call (`0x5fa450`): `TurnOrActionStop` drops the turn
/// bit whoever set it, the bit clears, and a mouse bit's clear ends in the world frame's default
/// action ([`super::camera::default_action_in_call`], `0x4f7880` at `0x5fa68d`) only when that bit
/// was set: a clear of a bit not set returns at once (`0x5fa45d`-`0x5fa463`), and the default
/// action waits on a mouse bit set before the clear (`[ebp-0x14]`, read at `0x5fa656`).
pub(crate) fn stop(world: &mut World, input: benilla_ui::script::BindingInput) {
    use benilla_ui::script::{BindingInput, HeldInput};
    let BindingInput::Stop(held, keep) = input else {
        return;
    };
    let was_set = mouse_word(world) & held.bit() != 0;
    let was_mouse = mouse_bits(world);
    if held == HeldInput::TurnOrAction {
        super::camera::turn_bit_cleared_in_call(world);
    }
    if let Some(mut state) = world.get_resource_mut::<BindingsState>() {
        state.apply_script_input(input);
    }
    if was_mouse && !mouse_bits(world) {
        last_mouse_bit_cleared(world, keep);
    }
    if was_set
        && matches!(
            held,
            HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove
        )
    {
        super::camera::default_action_in_call(world);
    }
}

/// The clear's tail once it let go of the word's last mouse bit (`0x5fa450`): the free-look disable
/// with the clear's keep argument (`0x604850` at `0x5fa538`), then the normal mode (`0x512dc0` at
/// `0x5fa569`).
pub(crate) fn last_mouse_bit_cleared(world: &mut World, keep: bool) {
    super::camera::free_look_disabled_in_call(world, keep);
    crate::ui_host::script::mouse_mode_normal(world);
}

/// The input control's world enter (`0x5fac60`): the whole word clears at the clock it read
/// (`0x86ae20` at `0x5fac64`), autorun with it (`0x5fa450` at `0x5fac72`, mask `-1`,
/// `0x5fa506`-`0x5fa524`), and sends nothing; a clear that lets go of the last mouse bit ends the
/// look, returns the mouse to normal (`0x5fa538`, `0x5fa569`) and runs the world frame's default
/// action for an armed press that is no drag at that time (`0x5f9600` at `0x5fa668`, `0x4f7880` at
/// `0x5fa68d`); an empty word clears nothing (`0x5fa463`).
pub(crate) fn world_enter_clear(world: &mut World) {
    let now = crate::host::async_clock::now(world);
    let was_mouse = mouse_bits(world);
    if let Some(mut state) = world.get_resource_mut::<BindingsState>() {
        state.clear_held();
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.autorun = false;
        player.synced.reset();
    }
    super::camera::world_enter_in_call(world);
    if was_mouse && !mouse_bits(world) {
        last_mouse_bit_cleared(world, false);
        super::camera::default_action_at(world, now);
    }
}

/// Either mouse bit of the word, the bindings' or `MouselookStart`'s turn bit: the mouse is in
/// relative mode while one is held (`0x512d60` at `0x5fa275`, `0x512dc0` at `0x5fa569`).
pub(crate) fn mouse_bits(world: &World) -> bool {
    mouse_word(world) & 0x3 != 0
}

/// The word as its clear tests it: the bindings' bits, with the turn bit a `MouselookStart` set.
fn mouse_word(world: &World) -> u32 {
    let word = world
        .get_resource::<BindingsState>()
        .map_or(0, BindingsState::control_word);
    let scripted = world
        .get_resource::<CameraControl>()
        .is_some_and(|r| r.world_mouse.scripted());
    word | u32::from(scripted)
}

/// The bit set's free-look enable, the word first holding a mouse bit (`0x5fa242`-`0x5fa264`):
/// the look engages inside the call, on the turn channel when the word holds the turn bit.
fn free_look_enabled(world: &mut World) {
    let word = world
        .get_resource::<BindingsState>()
        .map_or(0, BindingsState::control_word);
    let scripted = world
        .get_resource::<CameraControl>()
        .is_some_and(|r| r.world_mouse.scripted());
    super::camera::engage_look_in_call(world, word & 0x1 != 0 || scripted);
}

/// The bit set's free-look sync once both mouse channels are held and were not before
/// (`0x5fa27a`-`0x5fa2bc`).
fn sync_both_channels(world: &mut World) {
    let _ = world.run_system_cached(face_body_to_camera);
}

/// `MouselookStart` and `MouselookStop` inside their call: the turn channel's bit through the set
/// or clear helper (`0x5fa170` at `0x5fcc2a`, `0x5fa450` at `0x5fc8ac`), the set clearing autorun
/// on the transition into the both-button run. The sync on a change (`0x5fbbc0` at `0x5fcc48`,
/// `0x5fc8ba`) is the verb's own call after its abort.
pub(crate) fn mouselook(world: &mut World, on: bool) {
    let was_both = both_held(world);
    let was_mouse = mouse_bits(world);
    super::camera::mouselook_in_call(world, on);
    if !on {
        // The one turn bit, a binding's `TurnOrActionStart` included (`0x5fa450(1)` at `0x5fc8ac`).
        if let Some(mut binds) = world.get_resource_mut::<BindingsState>() {
            binds.apply_script_input(benilla_ui::script::BindingInput::Stop(
                benilla_ui::script::HeldInput::TurnOrAction,
                false,
            ));
        }
        if was_mouse && !mouse_bits(world) {
            last_mouse_bit_cleared(world, false);
        }
    }
    if on && !was_mouse {
        free_look_enabled(world);
        crate::ui_host::script::mouse_mode_relative(world);
    }
    if on && !was_both && both_held(world) {
        sync_both_channels(world);
        if let Some(mut player) = world.get_resource_mut::<Player>() {
            player.autorun = false;
        }
    }
}

/// `JumpOrAscendStart`'s jump half (`0x5fbf80`), after its abort: off a mover neither swimming
/// nor flying (`0x5fbfed`), alive, off a spline, unheld by a vehicle and free to move
/// (`0x5fc005`-`0x5fc030`), it stands (`0x71a360` at `0x5fc057`), clears AFK (`0x5fc069`), then at
/// the input event's time (`0x5fc045`) takes flight under `CAN_FLY`, queueing the flight start and stamping the flight
/// status time (`0x718860` at `0x5fc08a`), or runs the jump core (`0x72eb80` at `0x5fc07c`), which
/// closes the loot (`0x523640` at `0x72ebd2`) and then queues the jump (`0x6ecc20`), eats the
/// press, or plays the mounted flourish and sends `CMSG_MOUNTSPECIAL_ANIM`.
pub(crate) fn jump(world: &mut World) {
    let can = world
        .run_system_cached(
            |player: Res<Player>,
             global: Option<Res<crate::units::vehicle::MoverGlobal>>,
             index: Option<Res<benilla_session::net::GuidIndex>>,
             mover: Query<&ObjectStore, With<Embodied>>,
             hold: crate::units::vehicle::MoverHold| {
                // The mover the global names, or nothing to jump (`0x5fbfa6`).
                if no_mover(global.as_deref(), index.as_deref()) {
                    return None;
                }
                let Ok(store) = mover.single() else {
                    return None;
                };
                let afloat = player.swimming || player.flying;
                let gate = MoverInput {
                    dead: store.0.unit_is_dead(),
                    // The hold alone (`0x5fc01e`): its vehicle refuses a passenger no jump.
                    vehicle: crate::units::vehicle::VehicleGates {
                        held: hold.gates(&player).held,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                // A path without `0x400` refuses the jump (`0x5f9810` at `0x5fc013`).
                let free = player.active
                    && !player.path_holds()
                    && gate.may_translate(player.modes.rooted);
                (!afloat && free).then_some(player.modes.can_fly)
            },
        )
        .ok()
        .flatten();
    let Some(can_fly) = can else {
        return;
    };
    if seated(world) {
        super::posture::set_stand(world, 0);
    }
    crate::windows::chat::input::clear_afk(world, false);
    let time = input_time(world);
    if can_fly {
        if let Some(mut player) = world.get_resource_mut::<Player>() {
            super::flight::queue_edge(&mut player, true, time);
        }
        return;
    }
    crate::windows::loot::close_on_move_start_now(world);
    let Ok((press, unit)) = world.run_system_cached(jump_core) else {
        return;
    };
    match press {
        super::vertical::JumpPress::Jump => queue_at(world, MoveEvent::Jump, time),
        super::vertical::JumpPress::Eaten => {}
        super::vertical::JumpPress::Flourish => {
            if let Some(unit) = unit {
                world.write_message(crate::units::creature_anim::MountFlourish { unit });
            }
            crate::windows::items::watch::send_now(
                world,
                benilla_session::net::ClientCommand::MountSpecial,
            );
        }
    }
}

/// The jump core's arm for the mover as it stands (`0x72eb80`): its mount, the mount model's
/// still-jump flag (`0x72ec25`), `CAN_FLY` (`0x72ec4a`), the movement block's translate bits under
/// gravity and its turn bits ([`super::vertical::block_moves`]), and the liquid over half its
/// height (`0x718a20`), with the mover's entity.
fn jump_core(
    player: Res<Player>,
    mover: Query<(Entity, &ObjectStore), With<Embodied>>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
) -> (super::vertical::JumpPress, Option<Entity>) {
    let unit = mover.single().ok();
    let mount_display = unit.map_or(0, |(_, s)| s.0.unit_mount_display_id());
    let (moving, turning) = super::vertical::block_moves(&player.driven.block);
    let press = super::vertical::jump_press(super::vertical::JumpInputs {
        mount_display,
        mount_jumps_when_still: creatures.is_some_and(|c| c.mount_jumps_when_still(mount_display)),
        can_fly: player.modes.can_fly,
        moving,
        turning,
        deep: crate::units::creature_anim::net::deep_in_liquid(
            player.liquid_surface,
            player.pos.y,
            player.collision_height.0,
        ),
    });
    (press, unit.map(|(e, _)| e))
}

/// `ToggleAutoRun` (`0x5fc190`): the autorun bit set or cleared in the call as the verb chose from
/// the bit it read (`0x5fc198`); its sync follows.
pub(crate) fn toggle_autorun(world: &mut World, on: bool) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.autorun = on;
    }
}

/// `ToggleRun`: past its guard ([`super::walk::toggle_refused`]) the run toggle (`0x71ae50` at
/// `0x5fab62`) queues the run-mode event at the input event's time (`0x6ecf10` at `0x71ae69`),
/// asking to run while the mover walks.
pub(crate) fn toggle_run(world: &mut World) {
    let Ok(Some(walking)) = world.run_system_cached(
        |player: Res<Player>,
         global: Option<Res<crate::units::vehicle::MoverGlobal>>,
         index: Option<Res<benilla_session::net::GuidIndex>>,
         mover: Query<&ObjectStore, With<Embodied>>,
         hold: crate::units::vehicle::MoverHold| {
            // The mover the global names, or nothing to toggle (`0x5fab14`).
            if no_mover(global.as_deref(), index.as_deref()) {
                return None;
            }
            let dead = mover.single().is_ok_and(|s| s.0.unit_is_dead());
            // A path without `0x400` refuses the toggle (`0x5fab40`).
            let (rooted, on_spline) = (player.modes.rooted, player.path_holds());
            let walking = player.driven.block.flags & benilla_movement::flags::WALKING != 0;
            // A change of seats or a stopped seat refuses it (`0x5fab4b`).
            if hold.gates(&player).held {
                return None;
            }
            if super::walk::toggle_refused(dead, rooted, on_spline) {
                super::move_trace::gait("REFUSED", !walking, dead, rooted, on_spline);
                return None;
            }
            super::move_trace::gait("commit", !walking, dead, rooted, on_spline);
            Some(walking)
        },
    ) else {
        return;
    };
    let time = input_time(world);
    queue_at(world, MoveEvent::RunMode { run: walking }, time);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::movement_net::Sent;
    use benilla_movement::flags as mf;

    const FWD: MoveEvent = MoveEvent::Start { forward: true };
    const BACK: MoveEvent = MoveEvent::Start { forward: false };

    fn head(forward: i32) -> Head {
        Head {
            may_move: true,
            may_turn: true,
            forward,
            ..Head::default()
        }
    }

    /// The jump key's deep test (`0x72ec79` -> `0x718a20`) reads the level the last tick stored
    /// and the feet unrounded: a still rider whose depth is over half its height by less than an
    /// f32 can hold has its press eaten, not flourished.
    #[test]
    fn the_jump_key_s_deep_test_reads_the_depth_unrounded() {
        use bevy::ecs::system::RunSystemOnce;
        let field = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let press = |feet: f32| {
            let mut world = World::new();
            world.insert_resource(Player {
                liquid_surface: Some(f32::from_bits(0x3fa9_4251)),
                pos: Vec3::new(0.0, feet, 0.0),
                collision_height: crate::units::entities::CollisionHeight(2.031),
                ..Player::default()
            });
            world.spawn((
                Embodied,
                ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[(
                    field, 14,
                )])),
            ));
            world.run_system_once(jump_core).unwrap().0
        };
        let feet = f32::from_bits(0x3e9d_19a7);
        use super::super::vertical::JumpPress;
        assert_eq!(
            press(feet),
            JumpPress::Eaten,
            "1.01549997926 over 1.01549994946"
        );
        assert_eq!(
            press(feet.next_up()),
            JumpPress::Flourish,
            "a hair higher, not deep"
        );
    }

    /// The forced run reads afloat off the movement block's own word (`0x74bbab`), so a vehicle
    /// that runs on only afloat (its record's `0x100`) runs from the pass it takes off in, ahead of
    /// the body's mirrors the frame's end refreshes.
    #[test]
    fn the_forced_run_reads_afloat_off_the_blocks_word() {
        use benilla_formats::{VehicleCatalog, VehicleRec};
        let mut cat = VehicleCatalog::default();
        cat.vehicles.insert(
            1,
            VehicleRec {
                id: 1,
                flags: 0x100,
                ..Default::default()
            },
        );
        let tables = crate::units::vehicle::VehicleTables::of_catalog(cat);
        let store = ObjectStore(benilla_protocol::messages::ObjectFields::default());
        let vehicle = crate::units::vehicle::Vehicle {
            id: 1,
            raw_facing: 0.0,
        };
        let mut player = Player::default();
        let unit = Some((&store, Some(&vehicle)));
        assert!(!forced_of(&player, unit, Some(&tables)), "on the ground");
        player.driven.block.flags |= mf::FLYING;
        assert!(!player.flying, "the mirror not yet refreshed");
        assert!(forced_of(&player, unit, Some(&tables)), "flying");
    }

    /// The move emitter starts while its bit is clear, holds while it stands, stops with no
    /// direction and starts again while the flags still run the other way (`0x5faf62`,
    /// `0x5faf91`, `0x5faed9`).
    #[test]
    fn the_move_emitter_starts_on_a_clear_bit_or_a_reversal() {
        assert_eq!(move_step(0, &head(1)), Step::Start(FWD, 1));
        assert_eq!(move_step(1, &head(1)), Step::Hold);
        assert_eq!(move_step(1, &head(0)), Step::Stop(MoveEvent::Stop));
        assert_eq!(move_step(0, &head(0)), Step::Hold);
        let reversed = Head {
            flags: mf::FORWARD,
            ..head(-1)
        };
        assert_eq!(move_step(1, &reversed), Step::Start(BACK, -1));
        let forced = Head {
            forced: true,
            ..head(0)
        };
        assert_eq!(move_step(0, &forced), Step::Start(FWD, 1), "no key read");
    }

    /// The turn keys strafe under the look (`0x5fafbc`), so the turn emitter stops, unless the
    /// mover refuses strafes (`0x5fb0df`).
    #[test]
    fn the_turn_keys_turn_unless_they_strafe_under_the_look() {
        let h = Head { turn: 1, ..head(0) };
        assert_eq!(
            turn_step(0, &h),
            Step::Start(MoveEvent::StartTurn { left: true }, 1)
        );
        let look = Head { look: true, ..h };
        assert_eq!(turn_step(1, &look), Step::Stop(MoveEvent::StopTurn));
        let no_strafe = Head {
            no_strafe: true,
            ..look
        };
        assert_eq!(turn_step(1, &no_strafe), Step::Hold);
    }

    /// Off the water and the air the vertical bit clears unsent (`0x5facf3`); afloat it ascends,
    /// or pitches under `FULL_SPEED_PITCHING` (`0x5fad24`), starting again over the opposite flag
    /// (`0x5fae25`, `0x5fad3b`).
    #[test]
    fn the_vertical_emitter_ascends_or_pitches_afloat() {
        let up = Head {
            vertical: 1,
            ..head(0)
        };
        assert_eq!(vertical_step(1, &up), Step::Clear);
        let swim = Head {
            flags: mf::SWIMMING,
            ..up
        };
        assert_eq!(
            vertical_step(0, &swim),
            Step::Start(MoveEvent::StartAscend { up: true }, 1)
        );
        assert_eq!(vertical_step(1, &swim), Step::Hold);
        let descending = Head {
            flags: mf::SWIMMING | mf::DESCENDING,
            ..up
        };
        assert_eq!(
            vertical_step(1, &descending),
            Step::Start(MoveEvent::StartAscend { up: true }, 1)
        );
        let pitching = Head {
            flags2: FULL_SPEED_PITCHING,
            ..swim
        };
        assert_eq!(
            vertical_step(0, &pitching),
            Step::Start(MoveEvent::StartPitch { up: true }, 1)
        );
        let released = Head {
            vertical: 0,
            ..pitching
        };
        assert_eq!(
            vertical_step(1, &released),
            Step::Stop(MoveEvent::StopPitch)
        );
    }

    /// The pitch keys do nothing under the look (`0x5fb1a9`); a press starts and a release stops,
    /// and an aiming record's start becomes its pitch-to-angle target (`0x6f1310`).
    #[test]
    fn the_pitch_keys_start_and_stop_and_aim_at_the_record_limits() {
        let h = Head {
            pitch: -1,
            ..head(0)
        };
        assert_eq!(
            pitch_step(0, &h),
            Step::Start(MoveEvent::StartPitch { up: false }, -1)
        );
        assert_eq!(pitch_step(-1, &h), Step::Hold);
        assert_eq!(pitch_step(0, &Head { look: true, ..h }), Step::Hold);
        assert_eq!(pitch_step(-1, &head(0)), Step::Stop(MoveEvent::StopPitch));
        assert_eq!(
            pitch_start_event(true, None),
            MoveEvent::StartPitch { up: true }
        );
        assert_eq!(
            pitch_start_event(false, Some((-0.5, 1.0))),
            MoveEvent::PitchToAngle(-0.5)
        );
        assert_eq!(
            pitch_start_event(true, Some((-0.5, 1.0))),
            MoveEvent::PitchToAngle(1.0)
        );
    }

    /// A refused emitter clears a standing bit, its stop queued unless a path holds the mover
    /// (`0x5fbcb5`).
    #[test]
    fn a_refused_emitter_stops_unless_a_path_holds_the_mover() {
        assert_eq!(refused_step(0, MoveEvent::Stop, true), Step::Hold);
        assert_eq!(
            refused_step(1, MoveEvent::Stop, true),
            Step::Stop(MoveEvent::Stop)
        );
        assert_eq!(refused_step(1, MoveEvent::Stop, false), Step::Clear);
    }

    /// A world with our active body, alive, nothing held, at movement time `ms`.
    fn world_at(ms: u64) -> World {
        let mut world = World::new();
        world.insert_resource(Player {
            active: true,
            ..Default::default()
        });
        world.init_resource::<BindingsState>();
        let mut time = Time::<()>::default();
        time.advance_to(std::time::Duration::from_millis(ms));
        world.insert_resource(time);
        world.spawn((
            Embodied,
            ObjectStore(benilla_protocol::messages::ObjectFields::default()),
        ));
        world
    }

    /// A binding body's verb with the `World` lent: its bit's set or clear, then the sync.
    fn key(world: &mut World, input: benilla_ui::script::HeldInput, down: bool) {
        use benilla_ui::script::BindingInput;
        // The key event's time, as its dispatch stores it (`0xb499a4` at `0x4943e2`).
        let now = clock_now(world);
        world.insert_resource(crate::host::async_clock::InputEventTime(now));
        if down {
            start(world, input);
        } else {
            world
                .resource_mut::<BindingsState>()
                .apply_script_input(BindingInput::Stop(input, false));
        }
        resync_mover(world);
    }

    /// A wheel notch bound to `MOVEFORWARD` runs its body's press and release in one input pass
    /// (`MoveForwardStart` then `MoveForwardStop`): each sync queues its event inside its call
    /// (`0x6ecb50` at `0x72e669`, `0x6ecde0` at `0x5faed9`), and the executor runs and sends both
    /// in order (`0x6ef860` at `0x6f0b58`): `START_FORWARD` then `STOP`.
    #[test]
    fn a_wheel_notch_on_move_forward_sends_its_start_then_its_stop() {
        use benilla_ui::script::HeldInput::MoveForward;
        let mut world = world_at(1000);
        key(&mut world, MoveForward, true);
        key(&mut world, MoveForward, false);
        let mut player = world.remove_resource::<Player>().unwrap();
        assert_eq!(
            player.driven.queue.events().collect::<Vec<_>>(),
            [FWD, MoveEvent::Stop]
        );
        let (ran, _) = super::super::driven::run_queue(&mut player, 1000);
        let kinds: Vec<_> = ran.iter().map(|o| o.kind).collect();
        assert_eq!(
            kinds,
            [
                Sent::Move(benilla_session::net::MoveKind::StartForward),
                Sent::Move(benilla_session::net::MoveKind::Stop)
            ]
        );
    }

    /// A take-off with the jump key held: the executor sends `CMSG_MOVE_SET_FLY` with FLYING and
    /// stops behind it for its mover sync (`0x5fbbc0` at `0x741659`), which queues the ascent at
    /// the executor's time; the executor goes on and sends `START_ASCEND` in the same pass
    /// (`0x6ef870`).
    #[test]
    fn a_take_off_reports_set_fly_then_the_ascent_in_one_pass() {
        use benilla_movement::flags as mf;
        use benilla_session::net::MoveKind;
        let mut world = world_at(1000);
        {
            let mut p = world.resource_mut::<Player>();
            p.modes.can_fly = true;
            p.driven.block.flags |= mf::CAN_FLY;
        }
        key(&mut world, benilla_ui::script::HeldInput::Ascend, true);
        jump(&mut world);
        let mut player = world.remove_resource::<Player>().unwrap();
        let (mut ran, stopped) = super::super::driven::run_queue(&mut player, 1000);
        assert!(stopped, "the executor stops behind the report");
        world.insert_resource(player);
        sync_at(&mut world, true, 1000);
        let mut player = world.remove_resource::<Player>().unwrap();
        ran.extend(super::super::driven::run_queue(&mut player, 1000).0);
        assert_eq!(
            ran.iter()
                .map(|o| (o.kind, o.status.time))
                .collect::<Vec<_>>(),
            [
                (Sent::Move(MoveKind::SetFly), Some(1000)),
                (Sent::Move(MoveKind::StartAscend), Some(1000))
            ]
        );
        assert!(ran[0]
            .status
            .flags
            .intersects(crate::units::creature_anim::move_flags::FLYING));
        assert_eq!(
            player.driven.block.flags & (mf::FLYING | mf::ASCENDING),
            mf::FLYING | mf::ASCENDING
        );
    }

    /// Two starts in one pass queue in their call order, each stamped with its call's time
    /// (`0x5fbc29`, `0x6ec090`), and the executor sends them in that order, each message at its
    /// executor's time (`0x6ef860` at `0x6f0b58`).
    #[test]
    fn two_starts_in_one_pass_queue_in_call_order_with_their_times() {
        use benilla_ui::script::HeldInput::{MoveForward, StrafeLeft};
        let mut world = world_at(1000);
        key(&mut world, MoveForward, true);
        world
            .resource_mut::<Time>()
            .advance_to(std::time::Duration::from_millis(1003));
        key(&mut world, StrafeLeft, true);
        let queued = world.resource_mut::<Player>().driven.queue.take();
        assert_eq!(
            queued.iter().map(|q| (q.event, q.time)).collect::<Vec<_>>(),
            [(FWD, 1000), (MoveEvent::StartStrafe { left: true }, 1003)]
        );
        let mut player = world.remove_resource::<Player>().unwrap();
        for q in queued {
            player.driven.queue.enqueue(q);
        }
        let (ran, _) = super::super::driven::run_queue(&mut player, 1003);
        assert_eq!(
            ran.iter()
                .map(|o| (o.kind, o.status.time))
                .collect::<Vec<_>>(),
            [
                (
                    Sent::Move(benilla_session::net::MoveKind::StartForward),
                    Some(1003)
                ),
                (
                    Sent::Move(benilla_session::net::MoveKind::StartStrafeLeft),
                    Some(1003)
                )
            ]
        );
    }

    /// The window deactivate's sync reads the clock (`0x86ae20` at `0x5fc979`): a key pressed at
    /// 1000 and cleared by a deactivate at 1500 queues its stop at 1500.
    #[test]
    fn a_deactivate_stops_at_its_own_time() {
        use benilla_ui::script::{BindingInput, HeldInput::MoveForward};
        let mut world = world_at(1000);
        key(&mut world, MoveForward, true);
        world.resource_mut::<Player>().driven.queue.take();
        world
            .resource_mut::<Time>()
            .advance_to(std::time::Duration::from_millis(1500));
        world
            .resource_mut::<BindingsState>()
            .apply_script_input(BindingInput::Stop(MoveForward, false));
        deactivate_sync(&mut world);
        let queued = world.resource_mut::<Player>().driven.queue.take();
        assert_eq!(
            queued.iter().map(|q| (q.event, q.time)).collect::<Vec<_>>(),
            [(MoveEvent::Stop, 1500)]
        );
    }

    /// The sync's time is raised to the movement's last update (`0x5fbc29`): a call behind it
    /// queues at the update's time.
    #[test]
    fn a_call_behind_the_last_update_queues_at_its_time() {
        let mut world = world_at(900);
        world.resource_mut::<Player>().driven.last_ms = Some(1000);
        key(&mut world, benilla_ui::script::HeldInput::MoveForward, true);
        let queued = world.resource_mut::<Player>().driven.queue.take();
        assert_eq!(queued[0].time, 1000);
    }

    /// A cast's stop behind a passenger's input stop (`0x80b4d0`, `0x80b4de`): with forward held and
    /// the frame's time behind the last update, it still runs after the re-pressed start.
    #[test]
    fn a_casts_stop_runs_behind_the_re_pressed_start() {
        let mut world = world_at(900);
        key(&mut world, benilla_ui::script::HeldInput::MoveForward, true);
        world.resource_mut::<Player>().driven.queue.take();
        world.resource_mut::<Player>().driven.last_ms = Some(1000);
        stop_input(&mut world, 900);
        queue_stop(&mut world, 900);
        let queued = world.resource_mut::<Player>().driven.queue.take();
        assert_eq!(
            queued.iter().map(|q| q.event).collect::<Vec<_>>(),
            [MoveEvent::Stop, FWD, MoveEvent::Stop]
        );
    }
}
