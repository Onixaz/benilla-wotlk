//! A binding verb's engine half inside its call, with the `World` lent: the mover sync
//! (`0x5fbbc0`) a bit change owes, and the one-shots. The move packets they start are queued on
//! the mover (`0x6ec840`) for the movement idle's update (`0x6ef860` at `0x6f0b58`), so they leave
//! in [`super::controller::control`], as in 12340.

use bevy::prelude::*;

use super::follow::FollowState;
use super::state::MoverInput;
use super::{Approach, CameraControl, Player};
use crate::bindings::{BindingsState, Input};
use crate::net::{Embodied, ObjectStore};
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

/// Each channel's direction as its last sync left it, which the next sync's start tests against
/// (a start runs on a channel not yet sent or reversing: `0x5faf70`, `0x5fb071`, `0x5fb169`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Synced {
    turn: i8,
    forward: i8,
    strafe: i8,
    vertical: i8,
}

/// What one sync does past its gates, in the emitters' order: the turn channel (`0x5fb0b0` at
/// `0x5fbd48`), then the move (`0x5fae70` at `0x5fbd7f`), strafe (`0x5fafb0` at `0x5fbd88`) and
/// vertical (`0x5face0` at `0x5fbd91`) channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Leg {
    /// The emitter stands a seated body (`0x5fb126`, `0x5faf05`, `0x5fb02e`); the vertical one
    /// does not.
    stand: bool,
    /// A start, not yet sent or reversing: the tracking clear and the loot close.
    start: bool,
}

/// One channel's emitter: moving at all stands and clears AFK; a start also ends the tracking and
/// the loot.
fn channel(synced: &mut i8, dir: i32, allowed: bool, stands: bool) -> Option<Leg> {
    let dir = if allowed { dir.signum() as i8 } else { 0 };
    let was = std::mem::replace(synced, dir);
    (dir != 0).then_some(Leg {
        stand: stands,
        start: was != dir,
    })
}

/// The sync's channels over the input word and the mover's gates: the legs each moving channel
/// runs, in order.
fn plan(
    binds: Res<BindingsState>,
    mut player: ResMut<Player>,
    rig: Option<Res<CameraControl>>,
    mover: Query<&ObjectStore, With<Embodied>>,
    view_subject: Option<Res<super::view_subject::ViewSubject>>,
) -> Vec<Leg> {
    // Only the active player steering its own body (`0x5faa70`-`0x5faa81`).
    if !player.active || player.foreign_mover.is_some() || player.detached {
        return Vec::new();
    }
    let Ok(store) = mover.single() else {
        return Vec::new();
    };
    let gate = MoverInput {
        dead: store.0.unit_is_dead(),
        view_is_out: super::state::view_is_out(
            true,
            view_subject.is_some_and(|v| v.remote.is_some()),
        ),
    };
    let may_translate = gate.may_translate(player.modes.rooted) && !player.server_riding;
    let may_turn = gate.may_turn(store.0.unit_flags() & super::UNIT_FLAG_STUNNED != 0);
    let held = |i| i32::from(binds.pressed(i));
    let both = binds.steering() || rig.as_ref().is_some_and(|r| r.world_mouse.both());
    let mouselook = both || rig.is_some_and(|r| r.look == Some(super::camera::LookButton::Right));
    let no_strafe = player.move_flags2() & super::input::NO_STRAFE != 0;
    let (turn_left, turn_right) = (held(Input::TurnLeft), held(Input::TurnRight));
    let forward = super::state::forward_axis(
        binds.pressed(Input::MoveForward),
        binds.pressed(Input::MoveBackward),
        both,
        player.autorun,
    );
    let strafe = held(Input::StrafeRight) - held(Input::StrafeLeft)
        + if mouselook && !no_strafe {
            turn_right - turn_left
        } else {
            0
        };
    // The turn keys turn unless they strafe under the look (`0x5fb0df`).
    let turn = if mouselook && !no_strafe {
        0
    } else {
        turn_left - turn_right
    };
    // Only a swimming or flying mover reads the vertical channel (`0x5face0`).
    let afloat = player.swimming || player.flying;
    let vertical = if afloat {
        held(Input::Ascend) - held(Input::Descend)
    } else {
        0
    };
    let s = &mut player.synced;
    [
        channel(&mut s.turn, turn, may_turn, true),
        channel(&mut s.forward, forward, may_translate, true),
        channel(&mut s.strafe, strafe, may_translate && !no_strafe, true),
        channel(&mut s.vertical, vertical, may_translate, false),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The mover sync inside the verb's call (`0x5fbbc0`), after its bit change and cast abort: each
/// moving channel stands a seated body (`0x5faf05`), clears AFK unforced (`0x5faf49`), and on a
/// start ends the tracking (`0x7272c0` at `0x72e606`) and closes the loot (`0x523640` at
/// `0x72e653`); its move packet waits on the mover's queue for the movement idle.
pub(crate) fn resync_mover(world: &mut World) {
    let Ok(legs) = world.run_system_cached(plan) else {
        return;
    };
    for leg in legs {
        if leg.stand && seated(world) {
            super::posture::change_stand_state(world, 0);
        }
        crate::ui_chat::input::clear_afk(world, false);
        if leg.start {
            end_tracking(world);
            crate::ui_loot::close_on_move_start_now(world);
        }
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.owed.resync = true;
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

/// The tracking clear (`0x7272c0`): a follow's `AUTOFOLLOW_END`, and the walk and its steering.
pub(super) fn end_tracking(world: &mut World) {
    let ended = world
        .get_resource_mut::<FollowState>()
        .is_some_and(|mut f| f.stop());
    if let Some(mut approach) = world.get_resource_mut::<Approach>() {
        if approach.active() {
            info!("approach: cancelled by the player's own movement input");
            approach.stop();
        }
    }
    if let Some(mut player) = world.get_resource_mut::<Player>() {
        player.auto_forward = false;
        player.auto_turning = false;
        player.auto_as_move = false;
        player.auto_take_off = false;
    }
    if ended {
        info!("follow: cancelled by the player's own movement input");
        world
            .get_resource_or_init::<UiEvents>()
            .fire("AUTOFOLLOW_END", Vec::new());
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

    /// A channel starts once per direction: held again it only moves, reversed it starts again,
    /// let go it stops, and refused it neither moves nor starts.
    #[test]
    fn a_channel_starts_on_a_new_or_reversed_direction() {
        let mut s = 0;
        let moving = |start| Some(Leg { stand: true, start });
        assert_eq!(channel(&mut s, 1, true, true), moving(true));
        assert_eq!(channel(&mut s, 1, true, true), moving(false));
        assert_eq!(channel(&mut s, -1, true, true), moving(true));
        assert_eq!(channel(&mut s, 0, true, true), None);
        assert_eq!(channel(&mut s, 1, false, true), None);
        assert_eq!(s, 0);
    }
}
