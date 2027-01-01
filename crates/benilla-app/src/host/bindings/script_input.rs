//! What the binding functions called from Lua ([`BindingInput`]) leave for the engine. Every key
//! runs its command's `Bindings.xml` body, so this is the one way a key moves the player: in the
//! reference `MOVEFORWARD` runs `MoveForwardStart()` on the press and `MoveForwardStop()` on the
//! release, and both halves set and clear one bit of the input control's flag word; so a Start with
//! no Stop keeps moving, a Stop clears the bit whichever input set it, and a one-shot fires once
//! per call.

use benilla_ui::script::{BindingInput, HeldInput};

use super::BindingsState;

/// One engine input a binding function drives: a held bit of the input control's flag word or a
/// one-shot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Input {
    /// `MoveForwardStart`/`Stop`, bit `0x10`.
    MoveForward,
    /// `MoveBackwardStart`/`Stop`, bit `0x20`.
    MoveBackward,
    /// `TurnLeftStart`/`Stop`, bit `0x100`.
    TurnLeft,
    /// `TurnRightStart`/`Stop`, bit `0x200`.
    TurnRight,
    /// `StrafeLeftStart`/`Stop`, bit `0x40`.
    StrafeLeft,
    /// `StrafeRightStart`/`Stop`, bit `0x80`.
    StrafeRight,
    /// `TurnOrActionStart`/`Stop`, bit `0x1`.
    TurnOrAction,
    /// `CameraOrSelectOrMoveStart`/`Stop`, bit `0x2`.
    CameraOrSelectOrMove,
    /// `JumpOrAscendStart`/`AscendStop`, 3.3.5a's bit `0x2000`.
    Ascend,
    /// `SitStandOrDescendStart`/`DescendStop`, 3.3.5a's bit `0x4000`.
    Descend,
}

/// The bit a Start or Stop names.
fn held_input(input: HeldInput) -> Input {
    match input {
        HeldInput::MoveForward => Input::MoveForward,
        HeldInput::MoveBackward => Input::MoveBackward,
        HeldInput::TurnLeft => Input::TurnLeft,
        HeldInput::TurnRight => Input::TurnRight,
        HeldInput::StrafeLeft => Input::StrafeLeft,
        HeldInput::StrafeRight => Input::StrafeRight,
        HeldInput::TurnOrAction => Input::TurnOrAction,
        HeldInput::CameraOrSelectOrMove => Input::CameraOrSelectOrMove,
        HeldInput::Ascend => Input::Ascend,
        HeldInput::Descend => Input::Descend,
    }
}

impl BindingsState {
    /// The held bits of the input control's word (`[InputControl+4]`).
    pub(crate) fn control_word(&self) -> u32 {
        self.held
            .iter()
            .map(|i| match i {
                Input::TurnOrAction => HeldInput::TurnOrAction.bit(),
                Input::CameraOrSelectOrMove => HeldInput::CameraOrSelectOrMove.bit(),
                Input::MoveForward => HeldInput::MoveForward.bit(),
                Input::MoveBackward => HeldInput::MoveBackward.bit(),
                Input::StrafeLeft => HeldInput::StrafeLeft.bit(),
                Input::StrafeRight => HeldInput::StrafeRight.bit(),
                Input::TurnLeft => HeldInput::TurnLeft.bit(),
                Input::TurnRight => HeldInput::TurnRight.bit(),
                Input::Ascend => HeldInput::Ascend.bit(),
                Input::Descend => HeldInput::Descend.bit(),
            })
            .fold(0, |w, b| w | b)
    }

    /// The input control's world enter clears every held bit, the started ones too (`0x5fa450` at
    /// `0x5fac72`, mask `-1`).
    pub(crate) fn clear_held(&mut self) {
        self.held.clear();
    }

    /// Apply one of Lua's binding calls' bit inside its call; a one-shot moves no bit, its engine
    /// half acting in the call ([`crate::ui_host::script_calls`]).
    pub(crate) fn apply_script_input(&mut self, input: BindingInput) {
        match input {
            // The set helper early-outs on a bit already set, so a Start on a held bit is no
            // new edge.
            BindingInput::Start(held) => {
                let i = held_input(held);
                if !self.pressed(i) {
                    self.held.push(i);
                }
            }
            // The clear helper clears the bit whoever set it, so a second key still down on the
            // same command stops too, and its release is a no-op second Stop. A Stop that
            // clears its bit also hands the camera its keep-smoothing argument (`0x5fa450`),
            // which the look's end reads.
            BindingInput::Stop(held, keep_smoothing) => {
                let i = held_input(held);
                if self.pressed(i) {
                    self.held.retain(|&h| h != i);
                    self.keep_smoothing = keep_smoothing;
                }
            }
            BindingInput::Fire(_) => {}
        }
    }
}
