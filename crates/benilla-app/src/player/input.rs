//! This frame's decoded input: [`look_input`], the both-button state and the camera command word.
//! The movement keys reach the mover through its sync ([`super::mover_sync`]).

use bevy::prelude::*;

use super::{camera, CameraControl, LookButton, Player};

/// What [`look_input`] read off the mouse and the bindings, before the look session runs.
pub(super) struct LookInput {
    /// The both-button run: both mouse buttons held, or MOVEANDSTEER.
    pub both_buttons: bool,
    /// The camera's input command word ([`super::camera::follow_cmd`]).
    pub follow_command: u32,
}

/// Built before the look session, so the not-driving path seats its camera from the same word.
/// The mouse terms come from [`camera::WorldMouse`], never the device: the reference's mouse bits
/// are bindings, so a press the UI took sets neither.
pub(super) fn look_input(
    binds: &crate::runtime::bindings::BindingsState,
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
            binds.pressed(crate::runtime::bindings::Input::MoveForward),
            bit::FORWARD,
        );
        set(
            binds.pressed(crate::runtime::bindings::Input::MoveBackward),
            bit::BACKWARD,
        );
        set(
            binds.pressed(crate::runtime::bindings::Input::StrafeLeft),
            bit::STRAFE_LEFT,
        );
        set(
            binds.pressed(crate::runtime::bindings::Input::StrafeRight),
            bit::STRAFE_RIGHT,
        );
        set(
            binds.pressed(crate::runtime::bindings::Input::TurnLeft),
            bit::TURN_LEFT,
        );
        set(
            binds.pressed(crate::runtime::bindings::Input::TurnRight),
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

/// The second word's `NO_STRAFE`, which the input path reads off the mover (`0x74b9a0`).
pub(super) const NO_STRAFE: u16 = 0x1;

/// The move channel forces forward whatever keys are held (`0x5fae70`): the mover's
/// `UNIT_FIELD_FLAGS_2` has `0x40`, or its vehicle always runs forward, its `Vehicle.dbc` flags
/// holding `0x100` while swimming or flying and `0x80` otherwise (`0x74bb90`).
pub(super) fn forced_forward(unit_flags2: u32, vehicle_flags: Option<u32>, afloat: bool) -> bool {
    let runs_on = vehicle_flags.is_some_and(|f| f & if afloat { 0x100 } else { 0x80 } != 0);
    unit_flags2 & 0x40 != 0 || runs_on
}

/// Names an extra mouse button the bindings do not know, rather than fail silently.
pub(super) fn log_unmapped_buttons(buttons: &ButtonInput<MouseButton>) {
    for b in buttons.get_just_pressed() {
        if let MouseButton::Other(n) = b {
            info!("mouse: unmapped button Other({n}) — bindings know BUTTON4/BUTTON5 as winit Back/Forward");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::camera::follow_cmd as bit;
    use super::*;

    fn word(player: &Player) -> u32 {
        look_input(
            &crate::runtime::bindings::BindingsState::default(),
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
