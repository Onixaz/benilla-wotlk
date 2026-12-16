//! A binding verb's engine half inside its call, with the `World` lent: the mover sync
//! (`0x5fbbc0`) a bit change owes, the same sync at each handler that runs it, and the one-shots.
//! The jump and the walk toggle are owed to the movement idle's update as 12340 queues them
//! (`0x6ec090`, sent by `0x6ef860` at `0x6f0b58`). The axis starts and stops are not queued: until
//! #1694, [`super::controller::control`] diffs the keys held at the idle, where 12340 enqueues each
//! inside the call (`0x6ecb50` at `0x72e669`, the stop `0x71ae10` at `0x5faed9`).

use bevy::prelude::*;

use super::follow::FollowState;
use super::state::MoverInput;
use super::{Approach, CameraControl, Player};
use crate::bindings::{BindingsState, Input};
use crate::net::{Embodied, ObjectStore, SelfPlayer};
use crate::ui_script::live::UiEvents;

/// The move events a verb's call queued for the next movement idle's update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Owed {
    /// The jump's event (`0x72eb80` -> `0x6ecc20`).
    pub(crate) jump: bool,
    /// The walk toggle's event (`0x71ae50` -> `0x6ecf10`).
    pub(crate) walk_toggle: bool,
    /// A held bit changed: the vertical and pitch channels resync against the mover.
    pub(crate) resync: bool,
}

/// Each channel's started bit as the last sync left it (the input control's word, `0x10000` move,
/// `0x20000` strafe, `0x40000` turn, `0x100000` vertical), held as the direction it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Synced {
    turn: i8,
    forward: i8,
    strafe: i8,
    vertical: i8,
    /// The last sync past its mover read ran refused (`0x73c611`): its stops hold the mover still,
    /// keys held or not, until the next sync, since no per-frame step re-reads the word
    /// (`0x5fab70`).
    refused: bool,
    /// The walk's tracking move and turn bits as their last toggle left them.
    track: (bool, bool),
}

/// What a sync reads besides the bits: whether its mover may move and turn (`0x5fac90` at
/// `0x5fbc4c`, `0x5fa0d0` at `0x5fbc64`) and swims or flies (`0x5facf3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gates {
    may_move: bool,
    may_turn: bool,
    afloat: bool,
}

/// One of the sync's emitters, by the started bit it owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    Move,
    Strafe,
    Vertical,
    Turn,
}

/// What one emitter does past its gates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Leg {
    /// The emitter stands a seated body (`0x5faf05`, `0x5fb02e`, `0x5fb126`); the vertical one
    /// does not.
    stand: bool,
    /// The emitter clears AFK unforced (`0x5faf49`, `0x5fb056`, `0x5fb14e`, `0x5fae0c`); the
    /// pitching vertical one returns before it (`0x5fad24`).
    afk: bool,
    /// A start: the tracking clear and the loot close.
    start: bool,
    /// The move emitter's stand also syncs the free look's facing (`0x5faf21`).
    free_look: bool,
}

/// One emitter over its started bit: moving at all stands and clears AFK; a start runs while the
/// bit is clear, or on the move and vertical channels while the mover's flags still run the other
/// way (`0x5faf62`, `0x5faf91`, `0x5fae25`, `0x5fae50`).
fn channel(sent: &mut i8, dir: i32, allowed: bool, leg: Leg, reversed: bool) -> Option<Leg> {
    let dir = if allowed { dir.signum() as i8 } else { 0 };
    let was = std::mem::replace(sent, dir);
    (dir != 0).then_some(Leg {
        start: was == 0 || reversed,
        ..leg
    })
}

/// One emitter's reads, taken at the sync's head: its direction past its gate, its legs, and
/// whether the mover still runs the other way.
#[derive(Clone, Copy, Debug)]
struct Emit {
    channel: Channel,
    dir: i32,
    leg: Leg,
    reversed: bool,
}

/// One sync's work: its emitters in their order, and whether it clears the tracking for a mover
/// that may neither move nor turn (`0x7272c0` at `0x5fbc88`).
#[derive(Debug, Default)]
struct Sync {
    emits: Vec<Emit>,
    ends_tracking: bool,
    /// The sync got past its mover read (`0x5fbbed`) and ran with this `allowed`.
    ran: Option<bool>,
}

/// The sync's head (`0x5fbbc0`) over the input word, the mover's gates and its flags; with
/// `allowed` false (`0x73c611`) the mover may neither move nor turn. A mover that may move runs the
/// move (`0x5fae70` at `0x5fbd7f`), strafe (`0x5fafb0` at `0x5fbd88`) and vertical (`0x5face0` at
/// `0x5fbd91`) emitters, else stops them (`0x5fbcba`, `0x5fbcee`, `0x5fbd34`) and drops autorun
/// (`0x5fbcff`); then the turn emitter (`0x5fb0b0` at `0x5fbd48`), or its stop (`0x5fbdc2`).
fn plan(
    In(allowed): In<bool>,
    binds: Res<BindingsState>,
    mut player: ResMut<Player>,
    rig: Option<Res<CameraControl>>,
    mover: Query<(&ObjectStore, Option<&crate::vehicle::Vehicle>), With<SelfPlayer>>,
    mode: Option<Res<crate::auto_combat::CombatModeFlags>>,
    global: Option<Res<crate::vehicle::MoverGlobal>>,
    tables: Option<Res<crate::vehicle::VehicleTables>>,
) -> Sync {
    use benilla_movement::flags as mf;
    if global.is_some_and(|g| g.0 == 0) {
        return Sync::default();
    }
    // The active player's far-sight bit, as the far-sight toggle left it (`0x5fa0ad`).
    let remote_view = mode.is_some_and(|m| m.0 & crate::auto_combat::MODE_FAR_SIGHT != 0);
    let unit = mover.single().ok();
    let Some(mut gates) = gates_of(&player, unit.map(|u| u.0), remote_view) else {
        return Sync::default();
    };
    // The move emitter forces forward on the mover's `UNIT_FIELD_FLAGS_2` `0x40` (`0x5fae81`-
    // `0x5fae8f`) or its vehicle that cannot stop (`0x74bb90` at `0x5fae93`), reading no key.
    let forced = forced_of(&player, unit, tables.as_deref());
    gates.may_move &= allowed;
    gates.may_turn &= allowed;
    let held = |i| i32::from(binds.pressed(i));
    let both = binds.steering() || rig.as_ref().is_some_and(|r| r.world_mouse.both());
    let mouselook = both || rig.is_some_and(|r| r.look == Some(super::camera::LookButton::Right));
    let no_strafe = player.move_flags2() & super::input::NO_STRAFE != 0;
    let (turn_left, turn_right) = (held(Input::TurnLeft), held(Input::TurnRight));
    if !gates.may_move {
        player.autorun = false;
    }
    let forward = if forced {
        1
    } else {
        super::state::forward_axis(
            binds.pressed(Input::MoveForward),
            binds.pressed(Input::MoveBackward),
            both,
            player.autorun,
        )
    };
    // Under the look the turn keys strafe too, `NO_STRAFE` or not (`0x5fafbc`); the mover refuses
    // that strafe (`0x988b00`).
    let strafe = held(Input::StrafeRight) - held(Input::StrafeLeft)
        + if mouselook { turn_right - turn_left } else { 0 };
    // The turn keys turn unless they strafe under the look (`0x5fb0df`).
    let turn = if mouselook && !no_strafe {
        0
    } else {
        turn_left - turn_right
    };
    // Only a swimming or flying mover reads the vertical channel (`0x5facf3`); under
    // `FULL_SPEED_PITCHING` it pitches (`0x5fad24`), with no AFK clear.
    let vertical = if gates.afloat {
        held(Input::Ascend) - held(Input::Descend)
    } else {
        0
    };
    let pitching = player.move_flags2() & FULL_SPEED_PITCHING != 0;
    let flags = player.driven.block.flags;
    let runs = |f: u32| flags & f != 0;
    let (up, down) = if pitching {
        (mf::PITCH_UP, mf::PITCH_DOWN)
    } else {
        (mf::ASCENDING, mf::DESCENDING)
    };
    let walks = Leg {
        stand: true,
        afk: true,
        ..Leg::default()
    };
    let floats = Leg {
        afk: !pitching,
        ..Leg::default()
    };
    let gate = |dir: i32, allowed: bool| if allowed { dir } else { 0 };
    let emits = vec![
        Emit {
            channel: Channel::Move,
            dir: gate(forward, gates.may_move),
            leg: Leg {
                free_look: true,
                ..walks
            },
            reversed: if forward > 0 {
                runs(mf::BACKWARD)
            } else {
                runs(mf::FORWARD)
            },
        },
        Emit {
            channel: Channel::Strafe,
            dir: gate(strafe, gates.may_move),
            leg: walks,
            reversed: false,
        },
        Emit {
            channel: Channel::Vertical,
            dir: gate(vertical, gates.may_move),
            leg: floats,
            reversed: if vertical > 0 { runs(down) } else { runs(up) },
        },
        Emit {
            channel: Channel::Turn,
            dir: gate(turn, gates.may_turn),
            leg: walks,
            reversed: false,
        },
    ];
    Sync {
        emits,
        ends_tracking: !gates.may_move && !gates.may_turn,
        ran: Some(allowed),
    }
}

/// The second word's `FULL_SPEED_PITCHING`, under which the vertical keys pitch (`0x5fad24`).
const FULL_SPEED_PITCHING: u16 = 0x10;

/// Our mover runs forward whatever the input: its `UNIT_FIELD_FLAGS_2` `0x40` or its vehicle that
/// cannot stop (`0x74bb90`).
fn forced_of(
    player: &Player,
    unit: Option<(&ObjectStore, Option<&crate::vehicle::Vehicle>)>,
    tables: Option<&crate::vehicle::VehicleTables>,
) -> bool {
    unit.is_some_and(|(store, vehicle)| {
        let vehicle_flags = vehicle.and_then(|v| Some(tables?.vehicle(v.id)?.flags));
        super::input::forced_forward(
            store.0.unit_flags2(),
            vehicle_flags,
            player.swimming || player.flying,
        )
    })
}

/// [`forced_of`] on the world as it stands.
fn forced_now(
    player: Res<Player>,
    mover: Query<(&ObjectStore, Option<&crate::vehicle::Vehicle>), With<SelfPlayer>>,
    tables: Option<Res<crate::vehicle::VehicleTables>>,
) -> bool {
    forced_of(&player, mover.single().ok(), tables.as_deref())
}

/// The sync with the `World` lent, each emitter in its turn: a moving channel stands a seated body,
/// whose stand syncs again (`0x6e2b71`), clears AFK unforced, then tests its started bit as it
/// stands now and on a start ends the tracking (`0x7272c0` at `0x72e606`) and closes the loot
/// (`0x523640` at `0x72e653`); its move event waits on the mover's queue for the movement idle.
fn run_sync(world: &mut World, allowed: bool) {
    let Ok(sync) = world.run_system_cached_with(plan, allowed) else {
        return;
    };
    if sync.ends_tracking {
        end_auto_move(world);
    }
    // Past the clear, whose bits' syncs run inside this one: this sync's stops are the last.
    if let (Some(allowed), Some(mut player)) = (sync.ran, world.get_resource_mut::<Player>()) {
        player.synced.refused = !allowed;
    }
    for e in sync.emits {
        if e.dir != 0 {
            if e.leg.stand && seated(world) {
                super::posture::change_stand_state(world, 0);
                if e.leg.free_look {
                    let _ = world.run_system_cached(face_camera_on_stand);
                }
            }
            if e.leg.afk {
                crate::ui_chat::input::clear_afk(world, false);
            }
        }
        let starts = {
            let Some(mut player) = world.get_resource_mut::<Player>() else {
                return;
            };
            let bit = player.synced.bit(e.channel);
            channel(bit, e.dir, true, e.leg, e.reversed).is_some_and(|l| l.start)
        };
        if starts {
            end_auto_move(world);
            crate::ui_loot::close_on_move_start_now(world);
        }
    }
}

/// The mover sync inside the verb's call (`0x5fbbc0`), after its bit change and cast abort; the
/// vertical and pitch keys' events resync in the next movement idle.
pub(crate) fn resync_mover(world: &mut World) {
    run_sync(world, true);
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.owed.resync = true;
    }
}

/// The sync a handler runs at its own step, its raises fired before the handler goes on: the
/// unit flags' stun bit (`0x728f91`), a death and a revive (`0x73f3f3`, `0x73f42b`), the second
/// flags' feign death with `allowed` false (`0x73c620`) and force-move bit (`0x73c817`), a new
/// active mover (`0x729205`, `0x717ccb`), a vehicle seat (`0x748ff4`) and far sight (`0x6e294d`,
/// `0x6e2a3d`, `0x6e2aef`), and each send that syncs: an ack (`0x74167a`, `0x7415ce`), the flight
/// report (`0x741659`), a spline's done (`0x71f28a`) and a monster move on the mover (`0x73d18b`).
pub(crate) fn sync_at_site(world: &mut World, allowed: bool) {
    crate::script_calls::in_call_step(world, |world| run_sync(world, allowed));
}

/// The `World` lent to the movement idle's sends: the sync a send runs (`0x74167a`, `0x741659`,
/// `0x7415ce`) runs there with it, its raises fired before the next send.
impl super::movement_net::StreamHost for World {
    fn player(&mut self) -> &mut Player {
        self.resource_mut::<Player>().into_inner()
    }

    fn sync(&mut self) {
        sync_at_site(self, true);
    }
}

/// A movement the server starts on `guid`, at its receipt (`0x72aec0(1, 0)`: a teleport's at
/// `0x72d33b`, a knockback's inlined at `0x72d1be`-`0x72d236`): on our active mover, the tracking
/// clear with its stop leg (`0x72aefc`, `0x72d1e9`), then an open loot's close (`0x523640`).
pub(crate) fn server_moves_mover(world: &mut World, guid: u64, what: &str) {
    let own = world
        .get_resource::<crate::net::SelfGuid>()
        .and_then(|g| g.0);
    let mover = world
        .get_resource::<Player>()
        .and_then(|p| p.foreign_mover)
        .or(own);
    if mover != Some(guid) {
        return;
    }
    let tracking = world
        .get_resource::<FollowState>()
        .is_some_and(|f| f.guid.is_some())
        || world
            .get_resource::<Approach>()
            .is_some_and(Approach::active);
    if let (true, Some(player)) = (tracking, world.get_resource::<Player>()) {
        super::move_trace::auto_move(what, player.pos, player.pos);
    }
    end_auto_move(world);
    crate::script_calls::in_call_step(world, crate::ui_loot::close_on_move_start_now);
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
    let tracking = world
        .get_resource::<FollowState>()
        .is_some_and(|f| f.guid.is_some())
        || world
            .get_resource::<Approach>()
            .is_some_and(Approach::active);
    if !tracking {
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
/// `0x72ed0b`, the sync at `0x5fbe64`), which lifts a refused sync's hold, then its own move start
/// closes the loot (`0x72e5d0` at `0x72ed2d`, `0x523640` at `0x72e653`).
fn auto_move_walk_start(world: &mut World) {
    sync_at_site(world, true);
    crate::ui_loot::close_on_move_start_now(world);
}

/// The sync's gates on our own mover; `None` with no active mover of ours to steer, where the
/// sync returns at once (`0x5fbbed`).
fn gates_of(player: &Player, store: Option<&ObjectStore>, remote_view: bool) -> Option<Gates> {
    if !player.active || player.foreign_mover.is_some() || player.detached {
        return None;
    }
    let store = store?;
    let gate = MoverInput {
        dead: store.0.unit_is_dead(),
        view_is_out: super::state::view_is_out(true, remote_view),
    };
    Some(Gates {
        may_move: gate.may_translate(player.modes.rooted) && !player.server_riding,
        may_turn: gate.may_turn(store.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0),
        afloat: player.swimming || player.flying,
    })
}

impl Synced {
    /// The started directions: move, strafe, vertical, turn.
    #[cfg(test)]
    pub(crate) fn started(&self) -> [i8; 4] {
        [self.forward, self.strafe, self.vertical, self.turn]
    }

    /// A refused sync's stops still hold: the keys neither move nor turn the mover.
    pub(crate) fn halts(&self) -> bool {
        self.refused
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
        }
    }
}

/// The free look's facing sync on a stand (`0x6023d0` at `0x5faf21`), past its gate (`0x5fa110`): a
/// mover that may turn, under the turn bit's look (`[ic+4] & 1`), now standing, faces the camera.
fn face_camera_on_stand(
    mut player: ResMut<Player>,
    rig: Option<Res<CameraControl>>,
    cam: Query<&super::FlyCam>,
    mover: Query<&ObjectStore, With<Embodied>>,
) {
    let (Some(rig), Ok(store), Ok(cam)) = (rig, mover.single(), cam.single()) else {
        return;
    };
    let gate = MoverInput {
        dead: store.0.unit_is_dead(),
        view_is_out: false,
    };
    let may_turn = gate.may_turn(store.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0);
    let standing = player.committed_stand_state(store.0.unit_stand_state()) == 0;
    if may_turn && rig.world_mouse.turn() && standing {
        player.face_yaw = cam.yaw;
    }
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

/// The tracking clear (`0x7272c0`) with its stop leg, `face` its first flag: on the active mover
/// with an auto-move on, a follow's `AUTOFOLLOW_END` (`0x727306`), then with `face` and the tracked
/// object in view the turn bit's set (`0x5fbe10` at `0x727379`, the sync at `0x5fbe64`; the facing
/// global it writes at `0x727360` has no state here), then the stop leg ([`stop_leg`]).
pub(crate) fn drop_auto_move(world: &mut World, face: bool) {
    let faces = face && tracked_in_view(world);
    let ended = world
        .get_resource_mut::<FollowState>()
        .is_some_and(|mut f| f.stop());
    if ended {
        info!("follow: ended by the tracking clear");
        crate::script_calls::in_call_step(world, |world| {
            world
                .get_resource_or_init::<UiEvents>()
                .fire("AUTOFOLLOW_END", Vec::new());
        });
    }
    if let Some(mut approach) = world.get_resource_mut::<Approach>() {
        if approach.active() {
            info!("approach: ended by the tracking clear");
            approach.stop();
        }
    }
    let Some((walked, turned)) = world.get_resource_mut::<Player>().map(|mut player| {
        player.auto_as_move = false;
        player.auto_take_off = false;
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
    let index = world.get_resource::<crate::net::GuidIndex>();
    guid.is_some_and(|g| index.is_some_and(|i| i.0.contains_key(&g)))
}

/// The tracking clear's stop leg once its bits are taken (`0x7272c0` with its second flag): the
/// walk's stop clears a set walk bit past the forced run's gate (`0x71aee0` at `0x727397`, gated at
/// `0x71aef2`-`0x71af03`; `0x5fbe10` at `0x71af18`), then the turn bit's clear (`0x5fbe10` at
/// `0x7273ab`), each change syncing the mover (`0x5fbe64`).
pub(super) fn stop_leg(world: &mut World, walked: bool, turned: bool) {
    let forced = world.run_system_cached(forced_now).unwrap_or(false);
    if walked && !forced {
        sync_at_site(world, true);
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
    let Some(mut binds) = world.get_resource_mut::<BindingsState>() else {
        return;
    };
    let was_set = binds.control_word() & input.bit() != 0;
    binds.apply_script_input(benilla_ui::script::BindingInput::Start(input));
    let cancels = !was_set
        && super::state::autorun_cancelled(
            input == HeldInput::MoveForward,
            input == HeldInput::MoveBackward,
            !was_both && both_held(world),
            false,
        );
    if cancels {
        if let Some(mut player) = world.get_resource_mut::<Player>() {
            player.autorun = false;
        }
    }
}

/// `MouselookStart` and `MouselookStop` inside their call: the turn channel's bit through the set
/// or clear helper (`0x5fa170` at `0x5fcc2a`, `0x5fa450` at `0x5fc8ac`), the set clearing autorun
/// on the transition into the both-button run, then the sync (`0x5fbbc0` at `0x5fcc48`,
/// `0x5fc8ba`).
pub(crate) fn mouselook(world: &mut World, on: bool) {
    let was_both = both_held(world);
    super::camera::mouselook_in_call(world, on);
    if on && !was_both && both_held(world) {
        if let Some(mut player) = world.get_resource_mut::<Player>() {
            player.autorun = false;
        }
    }
    crate::script_calls::in_call_step(world, resync_mover);
}

/// `JumpOrAscendStart`'s jump half (`0x5fbf80`), after its abort: off a mover neither swimming
/// nor flying (`0x5fbfed`), alive, off a spline and free to move (`0x5fc005`-`0x5fc030`), it
/// stands (`0x71a360` at `0x5fc057`), clears AFK (`0x5fc069`), then takes flight under `CAN_FLY`
/// (`0x718860` at `0x5fc08a`) or jumps (`0x72eb80` at `0x5fc07c`), whose start closes the loot
/// (`0x523640` at `0x72ebd2`) and queues the jump's event (`0x6ecc20`).
pub(crate) fn jump(world: &mut World) {
    let can = world
        .run_system_cached(
            |player: Res<Player>, mover: Query<&ObjectStore, With<Embodied>>| {
                let Ok(store) = mover.single() else {
                    return None;
                };
                let afloat = player.swimming || player.flying;
                let gate = MoverInput {
                    dead: store.0.unit_is_dead(),
                    view_is_out: false,
                };
                let free = player.active
                    && player.foreign_mover.is_none()
                    && !player.server_riding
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
        super::posture::change_stand_state(world, 0);
    }
    crate::ui_chat::input::clear_afk(world, false);
    if !can_fly {
        crate::ui_loot::close_on_move_start_now(world);
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.owed.jump = true;
    }
}

/// `ToggleAutoRun` (`0x5fc190`): the autorun bit flipped in the call; its sync follows.
pub(crate) fn toggle_autorun(world: &mut World) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.autorun = !player.autorun;
    }
}

/// `ToggleRun` (`0x71ae50`): its move event queued (`0x6ecf10`) for the movement idle.
pub(crate) fn toggle_run(world: &mut World) {
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.owed.walk_toggle = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALKS: Leg = Leg {
        stand: true,
        afk: true,
        start: false,
        free_look: false,
    };

    fn moving(start: bool) -> Option<Leg> {
        Some(Leg { start, ..WALKS })
    }

    /// A channel starts while its bit is clear: held again it only moves, let go it stops and
    /// clears the bit, and refused it neither moves nor starts (`0x5fb071`, `0x5fb169`).
    #[test]
    fn a_channel_starts_while_its_bit_is_clear() {
        let mut s = 0;
        assert_eq!(channel(&mut s, 1, true, WALKS, false), moving(true));
        assert_eq!(channel(&mut s, 1, true, WALKS, false), moving(false));
        assert_eq!(channel(&mut s, -1, true, WALKS, false), moving(false));
        assert_eq!(channel(&mut s, 0, true, WALKS, false), None);
        assert_eq!(channel(&mut s, 1, false, WALKS, false), None);
        assert_eq!(s, 0);
    }

    /// The move and vertical channels start again while the mover still runs the other way
    /// (`0x5faf62`, `0x5faf91`, `0x5fae25`, `0x5fae50`).
    #[test]
    fn a_reversed_move_starts_again() {
        let mut s = 1;
        assert_eq!(channel(&mut s, -1, true, WALKS, true), moving(true));
        assert_eq!(channel(&mut s, -1, true, WALKS, false), moving(false));
    }
}
