//! This frame's decoded input: [`look_input`], the both-button state and the camera command word,
//! and [`move_axes`], the netted axes with the autorun latch. Netting once keeps the direction,
//! the speed, the swim amounts and the streamed flags in agreement.

use bevy::prelude::*;

use super::{camera, state, CameraControl, LookButton, Player};

/// What [`look_input`] read off the mouse and the bindings, before the look session runs.
pub(super) struct LookInput {
    /// The both-button run: both mouse buttons held, or MOVEANDSTEER.
    pub both_buttons: bool,
    /// The camera's input command word ([`super::camera::follow_cmd`]).
    pub follow_command: u32,
}

/// Built before the look session, so the not-driving path, which never reaches [`move_axes`],
/// seats its camera from the same word. The mouse terms come from [`camera::WorldMouse`], never
/// the device: the reference's mouse bits are bindings, so a press the UI took sets neither.
pub(super) fn look_input(
    binds: &crate::bindings::BindingsState,
    player: &Player,
    rig: &CameraControl,
) -> LookInput {
    // Both buttons held run forward and steer with the mouse, whichever went down first.
    // MOVEANDSTEER is the same state: its 1.12 body runs CameraOrSelectOrMove and TurnOrAction.
    let steer_held = binds.steering();
    let both_buttons = rig.world_mouse.both() || steer_held;

    // 1.12's `[InputControl+0x4]`, bit for bit: the camera's auto-follow arms on its edges.
    let follow_command = {
        use camera::follow_cmd as bit;
        let mut w = 0;
        let mut set = |on: bool, b: u32| {
            if on {
                w |= b;
            }
        };
        set(rig.world_mouse.turn() || steer_held, bit::RIGHT_MOUSE);
        set(
            rig.world_mouse.held(LookButton::Left) || steer_held,
            bit::LEFT_MOUSE,
        );
        set(
            binds.pressed(crate::bindings::Input::MoveForward),
            bit::FORWARD,
        );
        set(
            binds.pressed(crate::bindings::Input::MoveBackward),
            bit::BACKWARD,
        );
        set(
            binds.pressed(crate::bindings::Input::StrafeLeft),
            bit::STRAFE_LEFT,
        );
        set(
            binds.pressed(crate::bindings::Input::StrafeRight),
            bit::STRAFE_RIGHT,
        );
        set(
            binds.pressed(crate::bindings::Input::TurnLeft),
            bit::TURN_LEFT,
        );
        set(
            binds.pressed(crate::bindings::Input::TurnRight),
            bit::TURN_RIGHT,
        );
        set(player.autorun, bit::AUTORUN);
        // The reference keeps these two in the camera's own Track and Fear bits; here one word
        // carries every edge.
        // The auto-move's input bits, `0x1e00000`, set the same Track (`0x602dc0`).
        set(player.server_riding || player.auto_forward, bit::TRACK);
        set(player.auto_turning, bit::TRACK_TURN);
        set(player.auto_as_move, bit::TRACK_AS_MOVE);
        set(player.control_lost, bit::FEAR);
        w
    };

    LookInput {
        both_buttons,
        follow_command,
    }
}

/// This frame's netted movement axes and modes; every consumer downstream reads these, not keys.
#[derive(Clone, Copy)]
pub(super) struct MoveAxes {
    /// Net forward/back ([`state::forward_axis`]): its sign is the direction, 0 a cancelled pair.
    pub fwd: i32,
    /// Net strafe, positive right: Q/E always, A/D only while mouse-looking.
    pub side: i32,
    /// Right-mouse (or both-button) held: A/D strafe and the facing tracks the camera.
    pub mouselook: bool,
    /// A keyboard turn is held and allowed (a stun refuses it).
    pub turning: bool,
    /// The reference's `flags & 0xf`, off the net axes: W+S neither streams nor moves.
    pub translating: bool,
    /// The raw strafe and turn keys, for the swim amounts and the wire's turn bits.
    pub turn_left: bool,
    pub turn_right: bool,
}

/// The second word's `NO_STRAFE`, which the input path reads off the mover (`0x74b9a0`).
pub(super) const NO_STRAFE: u16 = 0x1;

/// The move channel forces forward whatever keys are held (`0x5fae70`): the mover's
/// `UNIT_FIELD_FLAGS_2` has `0x40`, or its vehicle runs unstoppable, its `Vehicle.dbc` flags
/// holding `0x100` while swimming or flying and `0x80` otherwise (`0x74bb90`).
pub(super) fn forced_forward(unit_flags2: u32, vehicle_flags: Option<u32>, afloat: bool) -> bool {
    let unstoppable = vehicle_flags.is_some_and(|f| f & if afloat { 0x100 } else { 0x80 } != 0);
    unit_flags2 & 0x40 != 0 || unstoppable
}

/// Decodes the movement keys into [`MoveAxes`], running the autorun latch and its cancel set.
pub(super) fn move_axes(
    binds: &crate::bindings::BindingsState,
    buttons: &ButtonInput<MouseButton>,
    player: &mut Player,
    rig: &CameraControl,
    both_buttons: bool,
    // The reference's input predicates (`state::may_translate`, `state::may_turn`); death takes
    // both down.
    may_translate: bool,
    may_turn: bool,
    // The mover's second word has `NO_STRAFE` (`0x74b9a0`).
    no_strafe: bool,
    // Forward whatever keys are held ([`forced_forward`]).
    forced_forward: bool,
) -> MoveAxes {
    // ── Autorun ── TOGGLEAUTORUN, a latch (1.12 defaults NUMLOCK and BUTTON4, winit's `Forward`).
    // The reference's window-deactivate handler (called only from the WM_ACTIVATE slot) releases
    // every direction bit and keeps `0x1000`.
    if binds.fired(crate::bindings::Input::ToggleAutoRun) {
        player.autorun = !player.autorun;
    }
    // Name an extra mouse button the bindings do not know, rather than fail silently.
    for b in buttons.get_just_pressed() {
        if let MouseButton::Other(n) = b {
            info!("mouse: unmapped button Other({n}) — bindings know BUTTON4/BUTTON5 as winit Forward/Back");
        }
    }
    // ── The cancel set ── What clears autorun is what makes it a mode, not a held forward. Of
    // the reference's six writers, these have an analog here:
    // - A W or S key-down, unconditionally: the directional handlers tail into the shared SET
    //   helper, which clears `0x1000` under `test cl,0x30`, before the axis is built. The release
    //   path restores nothing, so letting go of S after reversing leaves you standing.
    // - The transition into both buttons held (the same helper).
    // - Losing the mover, a level: the emitter gate down (health `<= 0`, `MOVEMENTFLAGS & 0x1200`,
    //   stand state 7) makes writer clear the bit at the next emit; ours is `state::may_translate`.
    //   The server-ride term is benilla's own.
    // A jump, a chat EditBox taking focus and a zone change leave it set; mounting is untraced and
    // leaves it set here. A focused chat box releases nothing, so W held through ENTER still runs.
    let both_buttons_engaged = (both_buttons && rig.world_mouse.rose()) || binds.steering_began();
    if state::autorun_cancelled(
        binds.just_pressed(crate::bindings::Input::MoveForward),
        binds.just_pressed(crate::bindings::Input::MoveBackward),
        both_buttons_engaged,
        !may_translate || player.server_riding,
    ) {
        player.autorun = false;
    }
    let autorun = player.autorun;
    // ── The forward/back axis ── The order of S and autorun decides: S held, then autorun
    // toggled, keeps both (the toggle pushes `0x1000`, so `test cl,0x30` misses) and the
    // reference sends MSG_MOVE_STOP with S held; autorun, then S, clears the bit at key-down and
    // walks you backward. The auto-move's bit `0x200000` nets against S like W; no key trips it.
    let fwd_axis = if forced_forward {
        // The move channel takes forward without reading a key (`0x5faeec`).
        1
    } else {
        state::forward_axis(
            binds.pressed(crate::bindings::Input::MoveForward) || player.auto_forward,
            binds.pressed(crate::bindings::Input::MoveBackward),
            both_buttons,
            autorun,
        )
    };
    // The 1.12 control model: A/D turn the character unless right-mouse is held, when they strafe
    // and the facing tracks the camera; Q/E always strafe. W walks along the character's facing, so
    // a left-drag orbit does not change it.
    let mouselook = both_buttons || rig.look == Some(LookButton::Right);
    // The strafe axis nets like `fwd_axis`: vmangos relays no packet carrying both strafe bits,
    // and the reference's 1.12.1 capture sends none.
    let strafe_left = binds.pressed(crate::bindings::Input::StrafeLeft);
    let strafe_right = binds.pressed(crate::bindings::Input::StrafeRight);
    let turn_left = binds.pressed(crate::bindings::Input::TurnLeft);
    let turn_right = binds.pressed(crate::bindings::Input::TurnRight);
    let side_axis = i32::from(strafe_right) - i32::from(strafe_left)
        + if mouselook {
            i32::from(turn_right) - i32::from(turn_left)
        } else {
            0
        };
    // A keyboard turn yaws left-positive, like the mouse, and never while `may_turn` is down: the
    // reference skips its turn emitter, and stops one in flight, behind. A corpse fails the
    // precondition both predicates share, so it cannot turn either.
    // Under `NO_STRAFE` the turn keys turn even while mouse-looking (`0x5fb0df`).
    let turning = (!mouselook || no_strafe) && may_turn && (turn_left || turn_right);
    // The strafe start refuses under `NO_STRAFE` (`0x988b00`), so a strafe key moves nothing.
    let translating = fwd_axis != 0 || (side_axis != 0 && !no_strafe);

    MoveAxes {
        fwd: fwd_axis,
        side: side_axis,
        mouselook,
        turning,
        translating,
        turn_left,
        turn_right,
    }
}

#[cfg(test)]
mod tests {
    use super::camera::follow_cmd as bit;
    use super::*;

    fn word(player: &Player) -> u32 {
        look_input(
            &crate::bindings::BindingsState::default(),
            player,
            &CameraControl::default(),
        )
        .follow_command
    }

    /// The auto-move holds its own input bits (`0x72ecf0`), Track to the camera, never W's.
    #[test]
    fn the_auto_move_sets_track_and_not_forward() {
        let walking = Player {
            auto_forward: true,
            ..Player::default()
        };
        assert_eq!(word(&walking), bit::TRACK);
        let turning = Player {
            auto_turning: true,
            ..Player::default()
        };
        assert_eq!(word(&turning), bit::TRACK_TURN);
        assert_eq!(
            word(&Player {
                auto_forward: true,
                auto_turning: true,
                ..Player::default()
            }),
            bit::TRACK | bit::TRACK_TURN
        );
    }

    /// A `/follow` with `autoInteract` off keeps the bits and marks them Move (`0x602760`).
    #[test]
    fn a_follow_with_click_to_move_off_marks_its_track_as_move() {
        assert_eq!(
            word(&Player {
                auto_forward: true,
                auto_as_move: true,
                ..Player::default()
            }),
            bit::TRACK | bit::TRACK_AS_MOVE
        );
    }

    fn axes(
        held: &[crate::bindings::Input],
        look: bool,
        no_strafe: bool,
        forced: bool,
    ) -> MoveAxes {
        let mut binds = crate::bindings::BindingsState::default();
        for &i in held {
            binds.hold_for_test(i);
        }
        let rig = CameraControl {
            look: look.then_some(LookButton::Right),
            ..CameraControl::default()
        };
        let buttons = ButtonInput::<MouseButton>::default();
        move_axes(
            &binds,
            &buttons,
            &mut Player::default(),
            &rig,
            false,
            true,
            true,
            no_strafe,
            forced,
        )
    }

    /// Under mouselook a turn key strafes, unless the mover's second word has `NO_STRAFE`: then
    /// it turns (`0x5fb0df`), and its refused strafe translates nothing (`0x988b00`).
    #[test]
    fn no_strafe_turns_the_turn_keys_under_mouselook() {
        use crate::bindings::Input::TurnLeft;
        let free = axes(&[TurnLeft], true, false, false);
        assert!(!free.turning && free.translating);
        let barred = axes(&[TurnLeft], true, true, false);
        assert!(barred.turning && !barred.translating);
        assert_eq!(
            barred.side, free.side,
            "the strafe is still asked, for the block to refuse"
        );
        // Without mouselook the turn keys turn either way.
        assert!(axes(&[TurnLeft], false, false, false).turning);
    }

    /// A forced forward walks forward with no key, and through a held S (`0x5faeec`).
    #[test]
    fn a_forced_forward_walks_whatever_keys_are_held() {
        use crate::bindings::Input::MoveBackward;
        assert_eq!(axes(&[], false, false, true).fwd, 1);
        assert_eq!(axes(&[MoveBackward], false, false, true).fwd, 1);
        assert_eq!(axes(&[MoveBackward], false, false, false).fwd, -1);
    }

    /// `UNIT_FIELD_FLAGS_2` `0x40` forces forward; a vehicle's `0x80` on the ground and `0x100`
    /// swimming or flying (`0x74bb90`).
    #[test]
    fn the_forced_forward_reads_the_unit_flag_and_the_vehicle_s_medium() {
        assert!(forced_forward(0x40, None, false));
        assert!(!forced_forward(0x20, None, true));
        assert!(forced_forward(0, Some(0x80), false));
        assert!(!forced_forward(0, Some(0x80), true));
        assert!(forced_forward(0, Some(0x100), true));
        assert!(!forced_forward(0, Some(0x100), false));
        // The Rocket Propelled Warhead's flags hold both.
        assert!(forced_forward(0, Some(0x4008_f1e7), false));
        assert!(!forced_forward(0, Some(0x0008_f027), false));
    }
}
