//! The functions the stock `Bindings.xml` bodies call, from the reference's three registrar tables:
//! the movement table, the camera table and the targeting and posture verbs of the main table. A
//! key and its Lua function share one path: a held command's Start and Stop are the key's press and
//! release ([`HeldInput`]), a one-shot command fires as its key does ([`FiredInput`]), and the
//! targeting and attack calls act inside their call ([`ScriptCall`]), so a macro's
//! `TargetNearestEnemy()` then `/cast` casts at the new target.
//!
//! Every movement function but the mouselook three opens on the hardware-event gate with tag 0.
//! Untainted, it passes only inside a real input event, which for a binding body is the binding
//! executor on the stack; tainted code (a macro, `RunScript`, an addon's own) is refused. So a
//! key's body moves and a `/script MoveForwardStart()` does not. The taint does not reach this
//! gate yet (#1227), so here it is "a binding body is running" ([`UiScript::execute_binding`]),
//! which refuses the same callers, silently where the reference fires `MACRO_ACTION_FORBIDDEN`
//! (431) or `ADDON_ACTION_FORBIDDEN` (432). The camera table and the main-table verbs have no gate.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{bool_or_default, flag, optional_string, string_arg};
use super::calls::{HostAnswer, HostAsk, NearestMode, ScriptCall};
use super::UiScript;

/// What a `MoveView*` pair moves, in the reference's order of its six directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMotion {
    In,
    Out,
    Right,
    Left,
    Up,
    Down,
}

const VIEW_MOTIONS: [(ViewMotion, &str, &str); 6] = [
    (ViewMotion::In, "MoveViewInStart", "MoveViewInStop"),
    (ViewMotion::Out, "MoveViewOutStart", "MoveViewOutStop"),
    (ViewMotion::Right, "MoveViewRightStart", "MoveViewRightStop"),
    (ViewMotion::Left, "MoveViewLeftStart", "MoveViewLeftStop"),
    (ViewMotion::Up, "MoveViewUpStart", "MoveViewUpStop"),
    (ViewMotion::Down, "MoveViewDownStart", "MoveViewDownStop"),
];

/// A held movement command: one bit of the reference's `[InputControl+4]` word, set by its Start
/// and cleared by its Stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldInput {
    /// `0x10`, `MoveForwardStart`/`Stop`.
    MoveForward,
    /// `0x20`, `MoveBackwardStart`/`Stop`.
    MoveBackward,
    /// `0x100`, `TurnLeftStart`/`Stop`.
    TurnLeft,
    /// `0x200`, `TurnRightStart`/`Stop`.
    TurnRight,
    /// `0x40`, `StrafeLeftStart`/`Stop`.
    StrafeLeft,
    /// `0x80`, `StrafeRightStart`/`Stop`.
    StrafeRight,
    /// `0x1`, `TurnOrActionStart`/`Stop`, the right mouse button's bit.
    TurnOrAction,
    /// `0x2`, `CameraOrSelectOrMoveStart`/`Stop`, the left button's.
    CameraOrSelectOrMove,
    /// 3.3.5a's `0x2000`, set by `JumpOrAscendStart` (`0x5fbf80`, `0x5fa170(0x2000)`) and cleared
    /// by `AscendStop` (`0x5fc0a0`, `0x5fa450(0x2000)`): the up half of the vertical channel.
    Ascend,
    /// 3.3.5a's `0x4000`, set by `SitStandOrDescendStart` (`0x51b1d0` → `0x5fc0f0`) and cleared
    /// by `DescendStop` (`0x5fc140`): the down half of the vertical channel.
    Descend,
}

/// A one-shot command, fired as its key fires it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FiredInput {
    /// The ground arm of `JumpOrAscendStart()` (`0x5fbf80`): a jump, which the engine takes only
    /// off a mover neither swimming nor flying (`0x5fbfed` tests `0x2200000`).
    Jump,
    /// `ToggleRun()`, the walk toggle.
    ToggleRun,
    /// `ToggleAutoRun()` (`0x5fc190`): `on` the set of `0x1000`, else its clear, as the bit it
    /// read chose (`0x5fc198`).
    ToggleAutoRun { on: bool },
    /// The posture arm of `SitStandOrDescendStart()` (`0x51b1d0`): sit when standing, else stand
    /// (`0x6dcb40(1)` or `(0)` off the stand byte `[+0xd0]+0x110`), skipped while flying.
    SitOrStand,
    /// `ToggleSheath()`.
    ToggleSheath,
    /// `CameraZoomIn([yards])`, 1.0 when absent.
    CameraZoomIn(f32),
    /// `CameraZoomOut([yards])`, 1.0 when absent.
    CameraZoomOut(f32),
    /// `MoveView*Start([speed])`: the factor on the CVar's speed, 1.0 when absent.
    MoveViewStart(ViewMotion, f32),
    /// `MoveView*Stop()`.
    MoveViewStop(ViewMotion),
}

/// One call for the app's binding state, in call order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BindingInput {
    Start(HeldInput),
    /// A Stop and the control-bit clear's keep-smoothing argument (`0x5fa450`), set only by
    /// `CameraOrSelectOrMoveStop`'s sticky flag: the camera then skips its return behind the
    /// character until a look ends without it (`0x604850` sets the camera's `0x20`).
    Stop(HeldInput, bool),
    Fire(FiredInput),
}

/// The VM's half of the binding functions.
#[derive(Default)]
pub(crate) struct InputState {
    /// How many binding bodies are running: the hardware-event gate's.
    binding_depth: u32,
    /// `[InputControl+4] & 1`, the TurnOrAction channel `IsMouselooking` tests, as the app pushed
    /// it or a `MouselookStart`/`Stop` since moved it.
    turn_or_action: bool,
    /// `[InputControl+4]` as the app pushed it at the input pass ([`UiScript::set_control_word`])
    /// and the calls since moved it: the set helper's change test (`0x5fa170`) a verb's cast abort
    /// waits on.
    control: u32,
}

impl UiScript {
    /// Run a binding body as the binding executor's command run does: the movement functions'
    /// hardware-event gate passes while it runs.
    pub fn run_binding(&self, chunk: &str) -> mlua::Result<()> {
        self.model_mut().input.binding_depth += 1;
        let result = super::taint::with_hardware_event(&self.lua, || self.run(chunk));
        self.model_mut().input.binding_depth -= 1;
        result
    }

    /// The binding executor once the chord has resolved to `command`: its command run with the
    /// hardware-event gate raised, a press when `down`, else the release, which runs only a
    /// `runOnUp` body. `Ok(false)` when nothing ran: no such command, or a release of one that is
    /// not `runOnUp`. A `SPELL`, `ITEM`, `MACRO` or `CLICK` command runs its own arm.
    pub fn execute_binding(&self, command: &str, down: bool) -> mlua::Result<bool> {
        self.model_mut().input.binding_depth += 1;
        let result = super::taint::with_hardware_event(&self.lua, || {
            super::binding_commands::run_special(&self.lua, command, down)
                .unwrap_or_else(|| super::keybind::run_command(&self.lua, command, down))
        });
        self.model_mut().input.binding_depth -= 1;
        result
    }

    /// Push whether the TurnOrAction channel is held: the world holds the right mouse button, or
    /// a `MouselookStart` holds it with none.
    pub fn set_turn_or_action_held(&mut self, held: bool) {
        set_field!(self, input.turn_or_action, held);
    }

    /// Push the input control's word (`[InputControl+4]`) the verbs' change tests read: the held
    /// bits, and autorun's `0x1000`.
    pub fn set_control_word(&mut self, word: u32) {
        // The TurnOrAction bit a `MouselookStart` holds with no button ([`Self::set_turn_or_action_held`]).
        let look = u32::from(self.model_ref().input.turn_or_action);
        set_field!(self, input.control, word | look);
    }
}

/// The hardware-event gate: inside a binding body.
pub(super) fn in_binding(lua: &Lua) -> bool {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    model.input.binding_depth > 0
}

/// The movement verbs' gate: a binding body is running. The secure caller takes the hardware
/// event with it (`0x519241`).
fn movement_gate(lua: &Lua) -> bool {
    super::taint::consume_hardware_event(lua);
    in_binding(lua)
}

fn push(lua: &Lua, input: BindingInput) {
    // The set and clear helpers move the bit inside the call (`0x5fa170`, `0x5fa450`).
    super::calls::make(lua, super::ScriptCall::Binding(input));
}

fn push_call(lua: &Lua, call: ScriptCall) {
    super::calls::make(lua, call);
}

impl HeldInput {
    /// The input control bit this command sets and clears.
    pub fn bit(self) -> u32 {
        match self {
            Self::TurnOrAction => 0x1,
            Self::CameraOrSelectOrMove => 0x2,
            Self::MoveForward => 0x10,
            Self::MoveBackward => 0x20,
            Self::StrafeLeft => 0x40,
            Self::StrafeRight => 0x80,
            Self::TurnLeft => 0x100,
            Self::TurnRight => 0x200,
            Self::Ascend => 0x2000,
            Self::Descend => 0x4000,
        }
    }
}

/// Autorun's bit (`0x5fc19b`).
const AUTORUN: u32 = 0x1000;

/// The set helper (`0x5fa170`) on the mirrored word: whether `bit` was clear, which is when it
/// returns 1. A forward or backward bit clears autorun (`0x5fa3d1`-`0x5fa3d7`), and so does the
/// set that first holds both mouse bits (`0x5fa3de`-`0x5fa3ef`).
fn set_bit(lua: &Lua, bit: u32) -> bool {
    let mut model = crate::script::model_mut_of(lua);
    let word = model.input.control;
    if word & bit != 0 {
        return false;
    }
    let mut set = word | bit;
    if bit & 0x30 != 0 || (word & 0x3 != 0x3 && set & 0x3 == 0x3) {
        set &= !AUTORUN;
    }
    model.input.control = set;
    true
}

/// The clear helper (`0x5fa450`) on the mirrored word: whether `bit` was set.
fn clear_bit(lua: &Lua, bit: u32) -> bool {
    let mut model = crate::script::model_mut_of(lua);
    let changed = model.input.control & bit != 0;
    model.input.control &= !bit;
    changed
}

/// Whether a Start that set `bit` runs the cast abort (`0x5faa40`): a move bit (`0x5fc22a`,
/// `0x5fc2ba`, `0x5fc46a`, `0x5fc4fd`), or a mouse bit that leaves both held (`0x5fc652`-`0x5fc65d`,
/// `0x5fc702`-`0x5fc70d`).
fn start_cancels(lua: &Lua, bit: u32) -> bool {
    const MOVES: u32 = 0x10 | 0x20 | 0x40 | 0x80;
    let word = crate::script::model_mut_of(lua).input.control;
    bit & MOVES != 0 || (bit & 0x3 != 0 && word & 0x3 == 0x3)
}

/// The cast abort (`0x5faa40`), inside the verb's call.
fn cancel_by_movement(lua: &Lua, unless_afloat: bool) {
    push_call(lua, ScriptCall::CancelByMovement { unless_afloat });
}

/// A zoom's optional amount: `is-number` (a numeric string passes) then `tonumber`, else the stored
/// `1.0f`. A NaN or infinite amount is dropped: what the reference's tick conversion makes of it is
/// not established.
fn zoom_amount(lua: &Lua, v: Option<Value>) -> Option<f32> {
    let n = match v {
        Some(v) => lua.coerce_number(v).ok().flatten().unwrap_or(1.0),
        None => 1.0,
    } as f32;
    n.is_finite().then_some(n)
}

/// Register a function that takes any arguments and does nothing: the mechanism behind it is not
/// built, so the call is answered with the reference's zero results and no effect.
fn inert(lua: &Lua, names: &[&str]) -> mlua::Result<()> {
    let g = lua.globals();
    for name in names {
        g.set(*name, lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    }
    Ok(())
}

/// Register the binding functions: the three tables' and `TargetNearestFriend`, with 3.3.5a's
/// vertical four in place of 1.12's `Jump` and `SitOrStand`.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // ── The movement table ────────────────────────────────────────────────────── Each Start/Stop,
    // then `(bit, set, time, 0)`; nothing is returned, and no argument is read but
    // `CameraOrSelectOrMoveStop`'s sticky flag (`0x5fc730` reads argument 1 as a boolean with
    // default 0, at `0x5fc757`), which rides its Stop.
    let held: [(&str, &str, HeldInput); 8] = [
        (
            "MoveForwardStart",
            "MoveForwardStop",
            HeldInput::MoveForward,
        ),
        (
            "MoveBackwardStart",
            "MoveBackwardStop",
            HeldInput::MoveBackward,
        ),
        ("TurnLeftStart", "TurnLeftStop", HeldInput::TurnLeft),
        ("TurnRightStart", "TurnRightStop", HeldInput::TurnRight),
        ("StrafeLeftStart", "StrafeLeftStop", HeldInput::StrafeLeft),
        (
            "StrafeRightStart",
            "StrafeRightStop",
            HeldInput::StrafeRight,
        ),
        // The mouse pair also arms the world click; that, and each bit alone, the look session
        // reads off the physical buttons. The two held together are the both-button run, which
        // MOVEANDSTEER's body reaches through them.
        (
            "TurnOrActionStart",
            "TurnOrActionStop",
            HeldInput::TurnOrAction,
        ),
        (
            "CameraOrSelectOrMoveStart",
            "CameraOrSelectOrMoveStop",
            HeldInput::CameraOrSelectOrMove,
        ),
    ];
    for (start, stop, input) in held {
        g.set(
            start,
            lua.create_function(move |lua, _: MultiValue| {
                if movement_gate(lua) {
                    let changed = set_bit(lua, input.bit());
                    push(lua, BindingInput::Start(input));
                    if changed && start_cancels(lua, input.bit()) {
                        cancel_by_movement(lua, false);
                    }
                    if changed {
                        push_call(lua, ScriptCall::MoverResync);
                    }
                }
                Ok(())
            })?,
        )?;
        g.set(
            stop,
            lua.create_function(move |lua, args: MultiValue| {
                if movement_gate(lua) {
                    let sticky = input == HeldInput::CameraOrSelectOrMove
                        && bool_or_default(args.front(), false);
                    let changed = clear_bit(lua, input.bit());
                    // One turn bit, whoever set it (`0x5fa450` at `0x5fc6a3`): `IsMouselooking`
                    // answers the clear at once.
                    if input == HeldInput::TurnOrAction {
                        crate::script::model_mut_of(lua).input.turn_or_action = false;
                    }
                    push(lua, BindingInput::Stop(input, sticky));
                    if changed {
                        push_call(lua, ScriptCall::MoverResync);
                    }
                }
                Ok(())
            })?,
        )?;
    }
    // `MoveAndSteerStart()` (`0x5fc780`) and `MoveAndSteerStop()` (`0x5fc830`): behind the same
    // hardware-event gate (tag 0), set or clear bit `0x2` (`CameraOrSelectOrMove`) then bit `0x1`
    // (`TurnOrAction`), cancelling casts when a set leaves both bits held.
    g.set(
        "MoveAndSteerStart",
        lua.create_function(|lua, _: MultiValue| {
            if movement_gate(lua) {
                for input in [HeldInput::CameraOrSelectOrMove, HeldInput::TurnOrAction] {
                    let changed = set_bit(lua, input.bit());
                    push(lua, BindingInput::Start(input));
                    if changed && start_cancels(lua, input.bit()) {
                        cancel_by_movement(lua, false);
                    }
                }
            }
            Ok(())
        })?,
    )?;
    g.set(
        "MoveAndSteerStop",
        lua.create_function(|lua, _: MultiValue| {
            if movement_gate(lua) {
                for input in [HeldInput::CameraOrSelectOrMove, HeldInput::TurnOrAction] {
                    clear_bit(lua, input.bit());
                    push(lua, BindingInput::Stop(input, false));
                }
            }
            Ok(())
        })?,
    )?;
    // `ToggleRun` and `ToggleAutoRun` open on the same gate; their further refusals (a dead or
    // rooted player) are the engine's, as for the key.
    for (name, autorun) in [("ToggleRun", false), ("ToggleAutoRun", true)] {
        g.set(
            name,
            lua.create_function(move |lua, _: MultiValue| {
                if !movement_gate(lua) {
                    return Ok(());
                }
                if !autorun {
                    push(lua, BindingInput::Fire(FiredInput::ToggleRun));
                    return Ok(());
                }
                // `ToggleAutoRun` (`0x5fc190`): the set or clear by the bit it read (`0x5fc198`),
                // the engine taking the same, and the abort on the set alone (`0x5fc1dc`-
                // `0x5fc1e0`).
                let held = match super::calls::ask_host(lua, &super::HostAsk::Autorun) {
                    Some(answer) => answer == super::HostAnswer::Done,
                    None => crate::script::model_mut_of(lua).input.control & AUTORUN != 0,
                };
                let on = !held;
                if on {
                    set_bit(lua, AUTORUN);
                } else {
                    clear_bit(lua, AUTORUN);
                }
                push(lua, BindingInput::Fire(FiredInput::ToggleAutoRun { on }));
                if on {
                    cancel_by_movement(lua, false);
                }
                push_call(lua, ScriptCall::MoverResync);
                Ok(())
            })?,
        )?;
    }
    // 3.3.5a's vertical pair, which replaced 1.12's one-shot `Jump`, each a zero-result call
    // behind the hardware-event gate (tag 0). `JumpOrAscendStart` (`0x5fbf80`)
    // sets the ascend bit, then jumps off a mover neither swimming nor flying; `AscendStop`
    // (`0x5fc0a0`) and `DescendStop` (`0x5fc140`) clear their bit. Each bit change resyncs the
    // vertical channel (`0x5fbbc0` → `0x5face0`), which only a swimming or flying mover reads.
    g.set(
        "JumpOrAscendStart",
        lua.create_function(|lua, _: MultiValue| {
            if movement_gate(lua) {
                if set_bit(lua, HeldInput::Ascend.bit()) {
                    push(lua, BindingInput::Start(HeldInput::Ascend));
                    push_call(lua, ScriptCall::MoverResync);
                } else {
                    push(lua, BindingInput::Start(HeldInput::Ascend));
                }
                // The abort whether or not the bit moved, skipped afloat (`0x5fbfed` -> `0x5fbffa`).
                cancel_by_movement(lua, true);
                push(lua, BindingInput::Fire(FiredInput::Jump));
            }
            Ok(())
        })?,
    )?;
    for (name, input) in [
        ("AscendStop", HeldInput::Ascend),
        ("DescendStop", HeldInput::Descend),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, _: MultiValue| {
                if movement_gate(lua) {
                    let changed = clear_bit(lua, input.bit());
                    push(lua, BindingInput::Stop(input, false));
                    if changed {
                        push_call(lua, ScriptCall::MoverResync);
                    }
                }
                Ok(())
            })?,
        )?;
    }
    // `IsMouselooking()`: `[InputControl+4] & 1`, the TurnOrAction channel, not the camera's
    // freelook bit; 1 or nil.
    g.set(
        "IsMouselooking",
        lua.create_function(|lua, _: MultiValue| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(model.input.turn_or_action))
        })?,
    )?;
    // `MouselookStart`/`MouselookStop` pass no gate: each disarms the pending world click and sets
    // or clears the TurnOrAction channel (`(1, set, now, 0)`), the bit the held right button
    // drives. The bit moves at the call, so `IsMouselooking` answers it at once, and the app's look
    // session takes the call inside it. A start then files the mouselook overrides, a stop clears them
    // (`0x5fcc10`, `0x5fc890`); the held right button goes through neither.
    for (name, on) in [("MouselookStart", true), ("MouselookStop", false)] {
        g.set(
            name,
            lua.create_function(move |lua, _: MultiValue| {
                // The set or clear (`0x5fa170` at `0x5fcc2a`, `0x5fa450` at `0x5fc8ac`); only a
                // change goes on (`0x5fcc2f`, `0x5fc8b1`). The set runs the abort when it leaves
                // both mouse bits held (`0x5fcc3e`), ahead of the sync (`0x5fcc48`).
                let changed = if on {
                    set_bit(lua, HeldInput::TurnOrAction.bit())
                } else {
                    clear_bit(lua, HeldInput::TurnOrAction.bit())
                };
                let cancels = on && changed && start_cancels(lua, HeldInput::TurnOrAction.bit());
                {
                    let mut model = crate::script::model_mut_of(lua);
                    model.input.turn_or_action = on;
                    if on {
                        model.override_bindings.start_mouselook();
                    } else {
                        model.override_bindings.stop_mouselook();
                    }
                }
                // The look session and the pending click's disarm, inside the call.
                super::calls::make(lua, ScriptCall::Mouselook(on));
                if cancels {
                    cancel_by_movement(lua, false);
                }
                // The sync (`0x5fbbc0` at `0x5fcc48`, `0x5fc8ba`).
                if changed {
                    push_call(lua, ScriptCall::MoverResync);
                }
                Ok(())
            })?,
        )?;
    }
    // The pitch pair (`0x400`/`0x800`) shares the vehicle aim's four functions
    // ([`super::vehicle`]).

    // ── The camera table ────────────────────────────────────────────────────────
    g.set(
        "CameraZoomIn",
        lua.create_function(|lua, v: Option<Value>| {
            if let Some(yards) = zoom_amount(lua, v) {
                push(lua, BindingInput::Fire(FiredInput::CameraZoomIn(yards)));
            }
            Ok(())
        })?,
    )?;
    g.set(
        "CameraZoomOut",
        lua.create_function(|lua, v: Option<Value>| {
            if let Some(yards) = zoom_amount(lua, v) {
                push(lua, BindingInput::Fire(FiredInput::CameraZoomOut(yards)));
            }
            Ok(())
        })?,
    )?;
    // `VehicleCameraZoomIn` and `VehicleCameraZoomOut` (`0x6018a0`, `0x6018b0`) are the same
    // verbs.
    g.set(
        "VehicleCameraZoomIn",
        g.get::<mlua::Function>("CameraZoomIn")?,
    )?;
    g.set(
        "VehicleCameraZoomOut",
        g.get::<mlua::Function>("CameraZoomOut")?,
    )?;
    // The `MoveView*` pairs (`0x5ff080` to `0x5ff230`), with no hardware-event gate.
    for (motion, start, stop) in VIEW_MOTIONS {
        g.set(
            start,
            lua.create_function(move |lua, v: Option<Value>| {
                // One optional number, the factor, 1 without one (`0x5ff000`).
                let factor = v
                    .and_then(|v| lua.coerce_number(v).ok().flatten())
                    .map_or(1.0, |n| n as f32);
                push(
                    lua,
                    BindingInput::Fire(FiredInput::MoveViewStart(motion, factor)),
                );
                Ok(())
            })?,
        )?;
        g.set(
            stop,
            lua.create_function(move |lua, _: MultiValue| {
                push(lua, BindingInput::Fire(FiredInput::MoveViewStop(motion)));
                Ok(())
            })?,
        )?;
    }
    // Not built: `ToggleMouseMove`, which toggles freelook with no button held.
    inert(lua, &["ToggleMouseMove"])?;

    // ── The main table ──────────────────────────────────────────────────────────────────────
    // The seven `TargetNearest*` shims are byte-identical but for the mode: argument 1, read as a
    // boolean with default 0, is the reverse flag, then the nearest-target call takes
    // `(reverse, mode)`. `TargetNearest` and the enemy/friend four run once per macro (`0x525a90`
    // to `0x525b90`); the party and raid two have no such check (`0x525bd0`).
    let nearest: [(&str, NearestMode, bool); 7] = [
        ("TargetNearest", NearestMode::Any, true),
        ("TargetNearestEnemy", NearestMode::Enemy, true),
        ("TargetNearestEnemyPlayer", NearestMode::EnemyPlayer, true),
        ("TargetNearestFriend", NearestMode::Friend, true),
        ("TargetNearestFriendPlayer", NearestMode::FriendPlayer, true),
        ("TargetNearestPartyMember", NearestMode::PartyMember, false),
        ("TargetNearestRaidMember", NearestMode::RaidMember, false),
    ];
    for (name, mode, once_per_macro) in nearest {
        g.set(
            name,
            lua.create_function(move |lua, reverse: Option<Value>| {
                if once_per_macro && !super::binding_commands::take_macro_target_nearest(lua) {
                    return Ok(());
                }
                let reverse = bool_or_default(reverse.as_ref(), false);
                push_call(lua, ScriptCall::TargetNearest { mode, reverse });
                Ok(())
            })?,
        )?;
    }
    // `TargetDirectionEnemy(facing [, cone])` (`0x525c30`) and `TargetDirectionFriend(facing [,
    // cone])` (`0x525cd0`): require a numeric facing, consume the macro once-per-run nearest bit,
    // gate on protected-call taint (`0x5252d9`), and run the cone walk (`0x5252d0`).
    for (name, usage, enemy) in [
        (
            "TargetDirectionEnemy",
            "Usage: TargetDirectionEnemy(facing)",
            true,
        ),
        (
            "TargetDirectionFriend",
            "Usage: TargetDirectionFriend(facing)",
            false,
        ),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                let Some(facing) = args
                    .front()
                    .and_then(|v| lua.coerce_number(v.clone()).ok().flatten())
                else {
                    return Err(mlua::Error::RuntimeError(usage.into()));
                };
                if !super::binding_commands::take_macro_target_nearest(lua) {
                    return Ok(());
                }
                let cone = args
                    .get(1)
                    .and_then(|v| lua.coerce_number(v.clone()).ok().flatten())
                    .unwrap_or(0.0) as f32;
                if !super::taint::secure_only(lua) {
                    return Ok(());
                }
                push_call(
                    lua,
                    ScriptCall::TargetDirection {
                        facing: facing as f32,
                        cone,
                        enemy,
                    },
                );
                Ok(())
            })?,
        )?;
    }
    // `TargetDirectionFinished()` (`0x515560`): zeroes `[0xbd07d8]`, no arguments or taint gate.
    g.set(
        "TargetDirectionFinished",
        lua.create_function(|lua, _: MultiValue| {
            push_call(lua, ScriptCall::TargetDirectionFinished);
            Ok(())
        })?,
    )?;
    // `InteractUnit(unitToken[, exactMatch])` (`0x527f00`): usage on non-string arg 1, blocked
    // action feedback with no return values when tainted (`0x527f81`), otherwise resolves
    // `"mouseover"` (`[0xbd07a0]`) or the closest object match (`0x520190`, typemask 0x1, mode 0)
    // and runs the world right-click (`0x5277b0`), returning `1` on success else `nil`.
    g.set(
        "InteractUnit",
        lua.create_function(|lua, args: MultiValue| {
            let unit = string_arg(
                lua,
                args.front().cloned().unwrap_or(Value::Nil),
                "Usage: InteractUnit(unitToken[, exactMatch])",
            )?;
            let exact = bool_or_default(args.get(1), false);
            if !super::taint::secure_only(lua) {
                return Ok(MultiValue::new());
            }
            let ok = matches!(
                super::calls::ask_host(lua, &HostAsk::InteractUnit { unit, exact }),
                Some(HostAnswer::Done)
            );
            Ok(MultiValue::from_vec(vec![if ok {
                Value::Integer(1)
            } else {
                Value::Nil
            }]))
        })?,
    )?;
    // `TargetLastTarget()` and `AttackTarget()` read no argument.
    g.set(
        "TargetLastTarget",
        lua.create_function(|lua, _: MultiValue| {
            push_call(lua, ScriptCall::TargetLastTarget);
            Ok(())
        })?,
    )?;
    g.set(
        "AttackTarget",
        lua.create_function(|lua, _: MultiValue| {
            push_call(lua, ScriptCall::AttackTarget);
            Ok(())
        })?,
    )?;
    // StartAttack([unit [, exact]]) (`0x523090`): an empty name is no name.
    g.set(
        "StartAttack",
        lua.create_function(|lua, args: MultiValue| {
            let unit = args
                .front()
                .and_then(|v| optional_string(lua, v))
                .filter(|u| !u.is_empty());
            let exact = bool_or_default(args.get(1), false);
            push_call(lua, ScriptCall::StartAttack { unit, exact });
            Ok(())
        })?,
    )?;
    g.set(
        "StopAttack",
        lua.create_function(|lua, _: MultiValue| {
            // `0x51d0e6`: refuses without player control (`0xbcfb8c`).
            if !crate::script::live::has_control() {
                return Ok(());
            }
            push_call(lua, ScriptCall::StopAttack);
            Ok(())
        })?,
    )?;
    g.set(
        "Dismount",
        lua.create_function(|lua, _: MultiValue| {
            push_call(lua, ScriptCall::Dismount);
            Ok(())
        })?,
    )?;
    g.set(
        "CancelShapeshiftForm",
        lua.create_function(|lua, _: MultiValue| {
            push_call(lua, ScriptCall::CancelShapeshiftForm);
            Ok(())
        })?,
    )?;
    // SetTaxiBenchmarkMode([on]) (`0x517b50`): `CMSG_SET_TAXI_BENCHMARK_MODE` inside the call, on
    // by default; the player flag answers, and its watcher fires the events.
    g.set(
        "SetTaxiBenchmarkMode",
        lua.create_function(|_, on: Option<Value>| {
            let on = bool_or_default(on.as_ref(), true);
            super::live::write_live(|l| l.taxi_benchmark_send(on));
            Ok(())
        })?,
    )?;
    // `ToggleSheath()` resolves the active player and acts on it, ungated.
    g.set(
        "ToggleSheath",
        lua.create_function(|lua, _: MultiValue| {
            push(lua, BindingInput::Fire(FiredInput::ToggleSheath));
            Ok(())
        })?,
    )?;
    // `SitStandOrDescendStart()` (`0x51b1d0`): the descend bit through `0x5fc0f0`, behind the
    // hardware-event gate, then the stand toggle on the active player, which has none.
    g.set(
        "SitStandOrDescendStart",
        lua.create_function(|lua, _: MultiValue| {
            if movement_gate(lua) {
                let changed = set_bit(lua, HeldInput::Descend.bit());
                push(lua, BindingInput::Start(HeldInput::Descend));
                // Its sync on a change, ahead of the abort (`0x5fc122`).
                if changed {
                    push_call(lua, ScriptCall::MoverResync);
                }
            }
            // `0x5fc0f0` runs the abort past its gate either way (`0x5fc103` -> `0x5fc128`).
            cancel_by_movement(lua, false);
            push(lua, BindingInput::Fire(FiredInput::SitOrStand));
            Ok(())
        })?,
    )?;
    // `DetectWowMouse` (`0x5fa050`) probes for a WowMouse device and returns nothing; benilla
    // drives none.
    inert(lua, &["DetectWowMouse"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The binding calls a fixture recorded, nothing being lent to apply them.
    fn binding_input(s: &mut UiScript) -> Vec<BindingInput> {
        s.take_calls_where(|c| match c {
            ScriptCall::Binding(b) => Some(*b),
            _ => None,
        })
    }

    /// The binding functions, each a callable global that answers without raising.
    const NAMES: [&str; 50] = [
        "JumpOrAscendStart",
        "AscendStop",
        "SitStandOrDescendStart",
        "DescendStop",
        "ToggleRun",
        "ToggleAutoRun",
        "MoveForwardStart",
        "MoveForwardStop",
        "MoveBackwardStart",
        "MoveBackwardStop",
        "TurnLeftStart",
        "TurnLeftStop",
        "TurnRightStart",
        "TurnRightStop",
        "StrafeLeftStart",
        "StrafeLeftStop",
        "StrafeRightStart",
        "StrafeRightStop",
        "PitchUpStart",
        "PitchUpStop",
        "PitchDownStart",
        "PitchDownStop",
        "TurnOrActionStart",
        "TurnOrActionStop",
        "CameraOrSelectOrMoveStart",
        "CameraOrSelectOrMoveStop",
        "MouselookStart",
        "MouselookStop",
        "IsMouselooking",
        "CameraZoomIn",
        "CameraZoomOut",
        "MoveViewInStart",
        "MoveViewInStop",
        "MoveViewOutStart",
        "MoveViewOutStop",
        "MoveViewRightStart",
        "MoveViewRightStop",
        "MoveViewLeftStart",
        "MoveViewLeftStop",
        "MoveViewUpStart",
        "MoveViewUpStop",
        "MoveViewDownStart",
        "MoveViewDownStop",
        "ToggleMouseMove",
        "TargetNearestEnemy",
        "TargetNearestPartyMember",
        "TargetNearestRaidMember",
        "TargetLastTarget",
        "AttackTarget",
        "ToggleSheath",
    ];

    #[test]
    fn every_binding_function_is_a_global_that_answers() {
        let s = UiScript::new().unwrap();
        for name in NAMES {
            let kind: String = s.eval(&format!("return type({name})")).unwrap();
            assert_eq!(kind, "function", "{name}");
            s.run(&format!("{name}()"))
                .unwrap_or_else(|e| panic!("{name}() raised: {e}"));
            s.run_binding(&format!("{name}(1)"))
                .unwrap_or_else(|e| panic!("{name}(1) in a binding raised: {e}"));
        }
    }

    /// `MouselookStart` and `MouselookStop` go on only when their set or clear changed the bit
    /// (`0x5fcc2f`, `0x5fc8b1`); the start's abort runs ahead of the sync (`0x5fcc3e`, then
    /// `0x5fbbc0` at `0x5fcc48`), and the stop's sync is at `0x5fc8ba`.
    #[test]
    fn mouselook_syncs_only_on_a_change_after_its_abort() {
        let mut s = UiScript::new().unwrap();
        let calls = |s: &mut UiScript, chunk: &str| {
            s.run(chunk).unwrap();
            s.take_calls_where(|c| match c {
                ScriptCall::Mouselook(on) => Some(if *on { "look" } else { "unlook" }),
                ScriptCall::CancelByMovement { .. } => Some("abort"),
                ScriptCall::MoverResync => Some("sync"),
                _ => None,
            })
        };
        s.set_control_word(0x2);
        assert_eq!(calls(&mut s, "MouselookStart()"), ["look", "abort", "sync"]);
        assert_eq!(calls(&mut s, "MouselookStart()"), ["look"], "held");
        assert_eq!(calls(&mut s, "MouselookStop()"), ["unlook", "sync"]);
        assert_eq!(calls(&mut s, "MouselookStop()"), ["unlook"], "clear");
    }

    /// `ToggleAutoRun` chooses its set or clear from the word as the body's earlier calls left it
    /// (`0x5fc198`): a backward start clears autorun in its set (`0x5fa3d7`), so the toggle after
    /// it in one body sets autorun again, with its abort (`0x5fc1e0`), and the engine takes the
    /// same set.
    #[test]
    fn toggle_autorun_reads_the_word_its_body_left() {
        let mut s = UiScript::new().unwrap();
        s.set_control_word(0x1000);
        s.run_binding("MoveBackwardStart() ToggleAutoRun()")
            .unwrap();
        let calls = s.take_calls_where(|c| match c {
            ScriptCall::Binding(BindingInput::Fire(f)) => Some(format!("{f:?}")),
            ScriptCall::CancelByMovement { .. } => Some("abort".to_string()),
            _ => None,
        });
        assert_eq!(calls, ["abort", "ToggleAutoRun { on: true }", "abort"]);
    }

    /// The cast aborts one chunk's binding calls made, in call order.
    fn aborts(s: &mut UiScript, chunk: &str) -> Vec<bool> {
        s.run_binding(chunk).unwrap();
        binding_input(s);
        s.take_calls_where(|c| match c {
            ScriptCall::CancelByMovement { unless_afloat } => Some(*unless_afloat),
            _ => None,
        })
    }

    /// The move verbs run the cast abort (`0x5faa40`) inside their call when their set moved the
    /// word (`0x5fa170`): each move start (`0x5fc22a`, `0x5fc2ba`, `0x5fc46a`, `0x5fc4fd`), autorun's
    /// set but not its clear (`0x5fc1e0`), a mouse start that leaves both buttons held
    /// (`0x5fc65d`, `0x5fc70d`, `0x5fcc3e`), the jump always and skipped afloat (`0x5fbffa`), the
    /// sit always (`0x5fc128`); a turn start and every stop run none.
    #[test]
    fn the_move_verbs_run_the_cast_abort_in_their_call() {
        let mut s = UiScript::new().unwrap();
        s.set_control_word(0);
        assert_eq!(aborts(&mut s, "MoveForwardStart()"), [false]);
        assert!(
            aborts(&mut s, "MoveForwardStart()").is_empty(),
            "held: no change"
        );
        assert!(aborts(&mut s, "MoveForwardStop() TurnLeftStart() TurnLeftStop()").is_empty());
        assert_eq!(
            aborts(
                &mut s,
                "MoveBackwardStart() StrafeLeftStart() StrafeRightStart()"
            ),
            [false, false, false]
        );
        s.set_control_word(0);
        assert_eq!(aborts(&mut s, "ToggleAutoRun()"), [false], "the set");
        assert!(aborts(&mut s, "ToggleAutoRun()").is_empty(), "the clear");
        assert!(
            aborts(&mut s, "TurnOrActionStart()").is_empty(),
            "one button"
        );
        assert_eq!(
            aborts(&mut s, "CameraOrSelectOrMoveStart()"),
            [false],
            "both held"
        );
        assert_eq!(aborts(&mut s, "JumpOrAscendStart()"), [true]);
        assert_eq!(
            aborts(&mut s, "JumpOrAscendStart()"),
            [true],
            "whether or not it moved"
        );
        assert_eq!(aborts(&mut s, "SitStandOrDescendStart()"), [false]);
        // The input pass pushes the word the keys left: a held forward key's start moves nothing.
        s.set_control_word(HeldInput::MoveForward.bit());
        assert!(aborts(&mut s, "MoveForwardStart()").is_empty());
    }

    /// `CameraOrSelectOrMoveStop(sticky)` hands its flag through the boolean coercion with default
    /// 0 (`0x5fc757`); every other Stop passes 0, whatever it is given.
    #[test]
    fn the_camera_stop_carries_its_sticky_flag() {
        let mut s = UiScript::new().unwrap();
        s.run_binding(
            "CameraOrSelectOrMoveStop() CameraOrSelectOrMoveStop(1) \
             CameraOrSelectOrMoveStop(nil) TurnOrActionStop(1)",
        )
        .unwrap();
        assert_eq!(
            binding_input(&mut s),
            vec![
                BindingInput::Stop(HeldInput::CameraOrSelectOrMove, false),
                BindingInput::Stop(HeldInput::CameraOrSelectOrMove, true),
                BindingInput::Stop(HeldInput::CameraOrSelectOrMove, false),
                BindingInput::Stop(HeldInput::TurnOrAction, false),
            ]
        );
    }

    /// The gate: a movement call is made only from inside a binding body, while the camera and
    /// posture verbs, which have no gate, are made from anywhere.
    #[test]
    fn the_movement_calls_act_only_inside_a_binding_body() {
        let mut s = UiScript::new().unwrap();
        s.run("MoveForwardStart() StrafeLeftStop() JumpOrAscendStart() ToggleRun()")
            .unwrap();
        assert!(binding_input(&mut s).is_empty());
        s.run_binding("MoveForwardStart() StrafeLeftStop() JumpOrAscendStart() ToggleRun()")
            .unwrap();
        assert_eq!(
            binding_input(&mut s),
            vec![
                BindingInput::Start(HeldInput::MoveForward),
                BindingInput::Stop(HeldInput::StrafeLeft, false),
                BindingInput::Start(HeldInput::Ascend),
                BindingInput::Fire(FiredInput::Jump),
                BindingInput::Fire(FiredInput::ToggleRun),
            ]
        );
        // The gate closes again after the body, and after a body that raised.
        assert!(s.run_binding("error('boom')").is_err());
        s.run("TurnLeftStart()").unwrap();
        assert!(binding_input(&mut s).is_empty());
        s.run("SitStandOrDescendStart() ToggleSheath() CameraZoomIn()")
            .unwrap();
        assert_eq!(
            binding_input(&mut s),
            vec![
                BindingInput::Fire(FiredInput::SitOrStand),
                BindingInput::Fire(FiredInput::ToggleSheath),
                BindingInput::Fire(FiredInput::CameraZoomIn(1.0)),
            ]
        );
    }

    /// The stock 3.3.5a `JUMP` and `SITORSTAND` bodies (`runOnUp`) on both key edges: the press
    /// starts its half of the vertical channel (the jump and the stand toggle beside it), the
    /// release stops it and fires nothing; 1.12's one-shot `Jump` and `SitOrStand` are gone.
    #[test]
    fn the_vertical_pair_starts_on_the_press_and_stops_on_the_release() {
        const JUMP: &str = r#"if ( keystate == "down" ) then
                JumpOrAscendStart();
            else
                AscendStop();
            end"#;
        const SITORSTAND: &str = r#"if ( keystate == "down" ) then
                SitStandOrDescendStart();
            else
                DescendStop();
            end"#;
        let mut s = UiScript::new().unwrap();
        for name in [
            "JumpOrAscendStart()",
            "AscendStop()",
            "SitStandOrDescendStart()",
            "DescendStop()",
        ] {
            assert_eq!(s.arity(name).unwrap(), 0, "{name} returns nothing");
        }
        // The arity probe ran each call once; its queued inputs are not the edges under test.
        binding_input(&mut s);
        let edge = |s: &mut UiScript, body: &str, keystate: &str| {
            s.run_binding(&format!("local keystate = {keystate:?} {body}"))
                .unwrap();
            binding_input(s)
        };
        assert_eq!(
            edge(&mut s, JUMP, "down"),
            vec![
                BindingInput::Start(HeldInput::Ascend),
                BindingInput::Fire(FiredInput::Jump),
            ]
        );
        assert_eq!(
            edge(&mut s, JUMP, "up"),
            vec![BindingInput::Stop(HeldInput::Ascend, false)],
            "the release stops the ascent and jumps no second time"
        );
        assert_eq!(
            edge(&mut s, SITORSTAND, "down"),
            vec![
                BindingInput::Start(HeldInput::Descend),
                BindingInput::Fire(FiredInput::SitOrStand),
            ]
        );
        assert_eq!(
            edge(&mut s, SITORSTAND, "up"),
            vec![BindingInput::Stop(HeldInput::Descend, false)]
        );
        for gone in ["Jump", "SitOrStand"] {
            assert_eq!(
                s.eval::<String>(&format!("return type({gone})")).unwrap(),
                "nil",
                "{gone} is 1.12.1's, absent from 3.3.5a"
            );
        }
    }

    /// The zoom's amount: a number or numeric string, else 1.0; a non-finite amount is dropped.
    #[test]
    fn a_zoom_takes_its_yards_or_one() {
        let mut s = UiScript::new().unwrap();
        s.run(r#"CameraZoomIn(2.5) CameraZoomOut("4") CameraZoomIn("far") CameraZoomOut(0/0)"#)
            .unwrap();
        assert_eq!(
            binding_input(&mut s),
            vec![
                BindingInput::Fire(FiredInput::CameraZoomIn(2.5)),
                BindingInput::Fire(FiredInput::CameraZoomOut(4.0)),
                BindingInput::Fire(FiredInput::CameraZoomIn(1.0)),
            ]
        );
    }

    /// `IsMouselooking` answers the pushed TurnOrAction channel as 1 or nil.
    #[test]
    fn is_mouselooking_answers_one_or_nil() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("IsMouselooking()").unwrap(), 1);
        assert!(s
            .eval::<Option<i64>>("return IsMouselooking()")
            .unwrap()
            .is_none());
        s.set_turn_or_action_held(true);
        assert_eq!(
            s.eval::<Option<i64>>("return IsMouselooking()").unwrap(),
            Some(1)
        );
    }

    /// `MouselookStart`/`Stop` pass no gate, make the look session's call in call order, and move the
    /// channel at the call, so `IsMouselooking` answers them at once.
    #[test]
    fn mouselook_start_and_stop_move_the_channel_from_any_caller() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("MouselookStart()").unwrap(), 0);
        s.run("MouselookStop()").unwrap();
        s.take_script_calls();
        let looking = |s: &UiScript| s.eval::<Option<i64>>("return IsMouselooking()").unwrap();
        s.run("MouselookStart()").unwrap();
        assert_eq!(
            looking(&s),
            Some(1),
            "an addon's own call, outside any binding"
        );
        s.run("MouselookStop() MouselookStart() MouselookStop()")
            .unwrap();
        assert_eq!(looking(&s), None);
        // Nothing is lent, so the calls wait in the queue, in call order, each change's sync
        // behind it (`0x5fcc48`, `0x5fc8ba`).
        assert_eq!(
            s.take_script_calls(),
            [true, false, true, false]
                .into_iter()
                .flat_map(|on| [ScriptCall::Mouselook(on), ScriptCall::MoverResync])
                .collect::<Vec<_>>(),
            "not a movement-binding call"
        );
        // The app's push is the channel's truth from then on: a right release ended it.
        s.run("MouselookStart()").unwrap();
        s.set_turn_or_action_held(false);
        assert_eq!(looking(&s), None);
    }

    /// `TargetLastTarget` and `AttackTarget` are recorded in call order with the rest.
    #[test]
    fn the_targeting_calls_join_the_call_queue_in_order() {
        let mut s = UiScript::new().unwrap();
        s.run(r#"TargetNearestEnemy(1) TargetLastTarget() AttackTarget() ClearTarget()"#)
            .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![
                ScriptCall::TargetNearest {
                    mode: NearestMode::Enemy,
                    reverse: true
                },
                ScriptCall::TargetLastTarget,
                ScriptCall::AttackTarget,
                ScriptCall::ClearTarget,
            ]
        );
    }

    /// `TargetNearest`, `TargetNearestEnemyPlayer` and `TargetNearestFriendPlayer` (`0x525a90`,
    /// `0x525b10`, `0x525b90`): modes, reverse flag, once-per-macro gating, and the stock
    /// `Bindings.xml` bodies (`TARGETNEARESTENEMYPLAYER`, `TARGETPREVIOUSENEMYPLAYER`,
    /// `TARGETNEARESTFRIENDPLAYER`, `TARGETPREVIOUSFRIENDPLAYER`) and slash commands.
    #[test]
    fn target_nearest_and_player_variants_drive_modes_bindings_and_slash_commands() {
        let mut s = UiScript::new().unwrap();
        s.run(
            r#"
            TargetNearest()
            TargetNearest(1)
            TargetNearestEnemyPlayer()
            TargetNearestEnemyPlayer(1)
            TargetNearestFriendPlayer()
            TargetNearestFriendPlayer(1)
            "#,
        )
        .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![
                ScriptCall::TargetNearest {
                    mode: NearestMode::Any,
                    reverse: false,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::Any,
                    reverse: true,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::EnemyPlayer,
                    reverse: false,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::EnemyPlayer,
                    reverse: true,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::FriendPlayer,
                    reverse: false,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::FriendPlayer,
                    reverse: true,
                },
            ]
        );

        // Once per macro (`0x525a9c`): a second nearest call inside the same macro run is skipped.
        s.run(
            r#"
            local f = CreateFrame("Frame")
            f:RegisterEvent("EXECUTE_CHAT_LINE")
            f:SetScript("OnEvent", function(_, _, line)
                if line == "/nearest1" then TargetNearest()
                elseif line == "/nearest2" then TargetNearestEnemyPlayer()
                end
            end)
            RunMacroText("/nearest1\n/nearest2")
            "#,
        )
        .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![ScriptCall::TargetNearest {
                mode: NearestMode::Any,
                reverse: false,
            }]
        );

        // Stock `Bindings.xml` bodies and `SecureCmdList` slash command bodies.
        let xml = r#"<Bindings>
            <Binding name="TARGETNEARESTENEMYPLAYER">TargetNearestEnemyPlayer();</Binding>
            <Binding name="TARGETPREVIOUSENEMYPLAYER">TargetNearestEnemyPlayer(1);</Binding>
            <Binding name="TARGETNEARESTFRIENDPLAYER">TargetNearestFriendPlayer();</Binding>
            <Binding name="TARGETPREVIOUSFRIENDPLAYER">TargetNearestFriendPlayer(1);</Binding>
        </Bindings>"#;
        let parsed = crate::bindings_xml::parse(xml).unwrap();
        s.register_bindings(&parsed);
        for cmd in [
            "TARGETNEARESTENEMYPLAYER",
            "TARGETPREVIOUSENEMYPLAYER",
            "TARGETNEARESTFRIENDPLAYER",
            "TARGETPREVIOUSFRIENDPLAYER",
        ] {
            s.execute_binding(cmd, true).unwrap();
        }
        assert_eq!(
            s.take_script_calls(),
            vec![
                ScriptCall::TargetNearest {
                    mode: NearestMode::EnemyPlayer,
                    reverse: false,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::EnemyPlayer,
                    reverse: true,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::FriendPlayer,
                    reverse: false,
                },
                ScriptCall::TargetNearest {
                    mode: NearestMode::FriendPlayer,
                    reverse: true,
                },
            ]
        );
    }

    /// `TargetDirectionEnemy`, `TargetDirectionFriend` and `TargetDirectionFinished` (`0x525c30`,
    /// `0x525cd0`, `0x515560`): usage errors, optional cone, taint gate (`0x5252d9`), and
    /// once-per-macro gating.
    #[test]
    fn target_direction_verbs_validate_args_taint_and_calls() {
        let mut s = UiScript::new().unwrap();
        assert!(s
            .run("TargetDirectionEnemy()")
            .unwrap_err()
            .to_string()
            .contains("Usage: TargetDirectionEnemy(facing)"));
        assert!(s
            .run("TargetDirectionFriend('nope')")
            .unwrap_err()
            .to_string()
            .contains("Usage: TargetDirectionFriend(facing)"));

        s.run(
            r#"
            TargetDirectionEnemy(1.5)
            TargetDirectionFriend(0.5, 0.75)
            TargetDirectionFinished()
            "#,
        )
        .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![
                ScriptCall::TargetDirection {
                    facing: 1.5,
                    cone: 0.0,
                    enemy: true,
                },
                ScriptCall::TargetDirection {
                    facing: 0.5,
                    cone: 0.75,
                    enemy: false,
                },
                ScriptCall::TargetDirectionFinished,
            ]
        );

        // Tainted caller (`0x5252d9`): fires `ADDON_ACTION_FORBIDDEN` and pushes no call;
        // `TargetDirectionFinished` (`0x515560`) has no taint check.
        s.run(
            r#"
            FORBIDDEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("ADDON_ACTION_FORBIDDEN")
            f:SetScript("OnEvent", function(_, _, addon, fnName)
                FORBIDDEN[#FORBIDDEN + 1] = tostring(addon) .. "|" .. tostring(fnName)
            end)
            "#,
        )
        .unwrap();
        s.with_addon_owner("DirAddon", || {
            s.run("TargetDirectionEnemy(0) TargetDirectionFriend(0) TargetDirectionFinished()")
        })
        .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![ScriptCall::TargetDirectionFinished]
        );
        let forbidden: Vec<String> = s.eval("return FORBIDDEN").unwrap();
        assert_eq!(
            forbidden,
            vec![
                "DirAddon|TargetDirectionEnemy()",
                "DirAddon|TargetDirectionFriend()",
            ]
        );
    }

    #[test]
    fn the_move_view_verbs_take_an_optional_factor() {
        let mut s = UiScript::new().unwrap();
        for (motion, start, stop) in VIEW_MOTIONS {
            s.run(&format!(
                "{start}() {start}(0.1) {start}('2') {start}(nil) {stop}()"
            ))
            .unwrap();
            let started = |f| BindingInput::Fire(FiredInput::MoveViewStart(motion, f));
            assert_eq!(
                binding_input(&mut s),
                [
                    started(1.0),
                    started(0.1),
                    started(2.0),
                    started(1.0),
                    BindingInput::Fire(FiredInput::MoveViewStop(motion)),
                ],
                "{start}"
            );
        }
    }

    /// `InteractUnit` (`0x527f00`): usage on non-string arg 1, taint refusal with zero return
    /// values (`0x527f81`), and `1` vs `nil` from the host's answer.
    #[test]
    fn interact_unit_validates_usage_taint_and_return_values() {
        let s = UiScript::new().unwrap();
        assert!(s
            .run("InteractUnit()")
            .unwrap_err()
            .to_string()
            .contains("Usage: InteractUnit(unitToken[, exactMatch])"));
        assert!(s
            .run("InteractUnit(true)")
            .unwrap_err()
            .to_string()
            .contains("Usage: InteractUnit(unitToken[, exactMatch])"));

        // Without a host answerer lent, untainted `InteractUnit` pushes 1 value (`nil`).
        let (n, val): (i64, Value) = s
            .eval(r##"return select("#", InteractUnit("target")), InteractUnit("target")"##)
            .unwrap();
        assert_eq!(n, 1);
        assert!(val.is_nil());

        // Tainted caller (`0x527f81`): fires `ADDON_ACTION_FORBIDDEN` and pushes 0 return values.
        s.run(
            r#"
            FORBIDDEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("ADDON_ACTION_FORBIDDEN")
            f:SetScript("OnEvent", function(_, _, addon, fnName)
                FORBIDDEN[#FORBIDDEN + 1] = tostring(addon) .. "|" .. tostring(fnName)
            end)
            "#,
        )
        .unwrap();
        let tainted_n: i64 = s
            .with_addon_owner("BadAddon", || {
                s.eval(r##"return select("#", InteractUnit("target"))"##)
            })
            .unwrap();
        assert_eq!(tainted_n, 0);
        let forbidden: Vec<String> = s.eval("return FORBIDDEN").unwrap();
        assert_eq!(forbidden, vec!["BadAddon|InteractUnit()"]);
    }
}
