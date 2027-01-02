//! Key bindings: the one chord-to-command engine every rebindable input runs through. The key
//! table and the commands live engine-side ([`benilla_ui::script::keybind`]): the commands are the
//! `Bindings.xml` rows the core and each addon loaded, the live keys what `SetBinding` and the Key
//! Bindings window write. This module derives an exact-match dispatch map from the keys whenever
//! the table's generation moves, and runs a pressed chord's command.
//!
//! Dispatch ([`run_input_pass`], in [`crate::ui_host::script::UiPress`]: each message's UI
//! handlers, then its binding, before the next message), as the reference's binding dispatch and
//! command runner do:
//! - each message carries the modifier word the messages before it left ([`ModWord`]), and a
//!   pointer move is a message of its own, moving the UI's hover before the next one;
//! - a mouse button that went to the world frame runs that frame's handler first
//!   ([`crate::player::camera::world_button`]), then its binding;
//! - a press probes its exact chord, then each subset of its modifiers ([`Chord::reductions`]);
//! - the resolved command's body runs with `keystate = "down"`, and the base key's release runs a
//!   `runOnUp` body again with `"up"`. UI focus suppresses presses and releases nothing already
//!   held; a latch ends only on its base key's release, the stuck-latch sweep (OS focus loss, the
//!   loading cover) or a VM swap;
//! - what the bodies call reaches the engine through the Lua binding functions
//!   ([`benilla_ui::script::BindingInput`]) as [`BindingsState`]'s [`Input`]s.
//!
//! Deviation: a press with Super (Cmd) held runs no binding, so a system chord such as Cmd+Tab or
//! Cmd+Q never acts in game. The reference has no such modifier and runs the bare key's binding:
//! the Mac enqueues the key with Command held and skips only its text (`0x8a519`), and Windows
//! hands `VK_LWIN`/`VK_RWIN` to the layout arm like any key.
//!
//! Persistence: `bindings-cache.wtf` in account-data slots 2 and 3 ([`wtf`]); a character slot
//! that holds anything is the character-set state, as in the reference.

use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel};
use bevy::input::ButtonState;
use bevy::prelude::*;

use benilla_ui::script::{ScriptValue, UiScript};

use crate::ui_host::script::{EguiPointerOver, PlayerUiHover, UiKeyboardCapture};

pub(crate) mod chord;
mod layout;
mod script_input;
mod wtf;

use chord::{BindKey, Chord};
pub(crate) use layout::LayoutNames;
pub(crate) use script_input::Input;

/// The chord-to-command maps, rebuilt whenever the engine table's generation moves. Probe them
/// through [`BindingDispatch::resolve`].
#[derive(Resource, Default)]
pub(crate) struct BindingDispatch {
    map: std::collections::HashMap<Chord, String>,
    /// The override bindings' active commands, checked first at each reduction.
    overrides: std::collections::HashMap<Chord, String>,
    /// The override table's generation, keyed as [`Self::seen_generation`].
    seen_overrides: crate::ui_host::script::VmMemo<Option<u64>>,
    /// The engine table's generation this map was built from, keyed per VM: a fresh VM restarts
    /// its counter at 0.
    seen_generation: crate::ui_host::script::VmMemo<Option<u64>>,
}

impl BindingDispatch {
    /// Re-derive the maps when the engine table moved (a rebind, a set switch, the seed, a load):
    /// the reference's dispatch reads the live table itself (`0x5622e0`), so each probe sees every
    /// change made before it. No event: the setters signal `UPDATE_BINDINGS` in their calls.
    fn refresh(&mut self, script: &UiScript) {
        let overrides = script.override_generation();
        if *self.seen_overrides.get(script) != Some(overrides) {
            *self.seen_overrides.get(script) = Some(overrides);
            self.overrides = script
                .override_bindings()
                .into_iter()
                .filter_map(|(key, command)| Some((Chord::parse(&key)?, command)))
                .collect();
        }
        let generation = script.keybinds_generation();
        if *self.seen_generation.get(script) == Some(generation) {
            return;
        }
        *self.seen_generation.get(script) = Some(generation);
        self.map.clear();
        for (key, command) in script.binding_keys() {
            match Chord::parse(&key) {
                Some(ch) => {
                    self.map.insert(ch, command);
                }
                None => warn!("bindings: {command}: unpressable chord '{key}' (unknown token)"),
            }
        }
    }

    /// Resolve a press as the reference's binding dispatch does (`0x5622e0`): the chord and each
    /// modifier reduction, a key's override before its binding.
    ///
    /// Deviation, dev builds only: `dev_plane` suppresses the keyboard reductions, because
    /// `Ctrl`+`Shift` is the dev overlays' plane ([`benilla_world::modkeys::DEV_CHORD`]) and
    /// `Ctrl`+`Shift`+`P` would otherwise fall back to `SHIFT-P` (`TOGGLECHARACTER3`). An exact
    /// `CTRL-SHIFT-` binding still dispatches; mouse and wheel are never suppressed.
    fn resolve(&self, chord: Chord, dev_plane: bool) -> Option<&str> {
        let probe = |c: &Chord| self.overrides.get(c).or_else(|| self.map.get(c));
        if dev_plane {
            return probe(&chord).map(String::as_str);
        }
        chord
            .reductions()
            .iter()
            .find_map(probe)
            .map(String::as_str)
    }
}

/// This frame's binding activity, which engine-side consumers read instead of raw keys: the
/// [`Input`]s the running bodies' Lua calls set.
#[derive(Resource, Default)]
pub(crate) struct BindingsState {
    /// Live latches, (base input, command): a press not yet released, whose release runs the
    /// command's `runOnUp` half. The reference replays the press-time chord at key-up; latching the
    /// resolved command is equivalent.
    latched: Vec<(Held, String)>,
    /// The held bits a Start set and no Stop has cleared.
    held: Vec<Input>,
    /// The keys we believe are down: a press of one is a repeat. The reference classifies
    /// auto-repeat off its own list, never the Win32 `lParam` repeat bit. Normalized like
    /// [`latched`](Self::latched) and reconciled against `ButtonInput` every pass, so a window
    /// deactivate empties it and a key held across an alt-tab resumes, as in the reference.
    /// Keyboard only: mouse edges cannot repeat.
    down: Vec<KeyCode>,
    /// The modifiers whose press the world frame took, whose release is then its own (`0x494490`).
    world_mods: Vec<KeyCode>,
    /// The last bit-clearing Stop's keep-smoothing argument: `CameraOrSelectOrMoveStop`'s sticky
    /// flag, false from every other Stop.
    keep_smoothing: bool,
}

/// The physical input a latch waits on: a keyboard key by its code, not its name, so its release
/// ends the latch whatever the layout names it by then.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Held {
    Key(KeyCode),
    Mouse(MouseButton),
    Wheel,
}

impl BindingsState {
    /// The keep-smoothing argument of the Stop that last cleared a bit ([`Self::keep_smoothing`]).
    pub(crate) fn keep_smoothing(&self) -> bool {
        self.keep_smoothing
    }
    /// Is a held bit set right now (the reference's input-control flag word)?
    pub(crate) fn pressed(&self, i: Input) -> bool {
        self.held.contains(&i)
    }

    /// Both mouse bits held by their Lua Starts, the both-button run: MOVEANDSTEER's body
    /// (`Bindings.xml:3-11`) runs `CameraOrSelectOrMoveStart` and `TurnOrActionStart`.
    pub(crate) fn steering(&self) -> bool {
        self.pressed(Input::TurnOrAction) && self.pressed(Input::CameraOrSelectOrMove)
    }
}

/// The input pass ([`run_input_pass`]) inside [`crate::ui_host::script::UiPress`]: each message's
/// UI handlers and then its binding, so a key a focused box took is in the capture gate when its
/// binding would run.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BindingSet;

pub(crate) struct BindingsPlugin;

impl Plugin for BindingsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(layout::plugin)
            .init_resource::<BindingDispatch>()
            .init_resource::<BindingsState>()
            .init_resource::<crate::runtime::async_clock::InputEventTime>()
            .add_systems(
                Update,
                // The key sets are seeded at the VM's birth, not here: `seed_bindings_for_vm` runs
                // at the in-game UI load's start, before FrameXML and every addon; the commands
                // come with the load. The pass runs at the glue screens too, its world half only
                // in the world.
                run_input_pass
                    .in_set(crate::ui_host::script::UiPress)
                    .in_set(crate::ui_host::script::PointerArbiter)
                    .in_set(BindingSet),
            );
    }
}

/// Seed the key sets at the VM's birth, before any interface file runs: the defaults off the
/// player's chain (`WTF\DefaultBindings.wtf`), then the two slots' loads (`0x5643b0`), the
/// account's `bindings-cache.wtf` (slot 2) and the character's (slot 3), each now or when the
/// server frees it ([`slot_loaded`]). The keys are their own table, so a command a later file
/// declares finds its keys there, and stock `ActionButton_OnLoad` paints its hotkey corner from
/// `GetBindingKey` at load.
///
/// Deviation: the reference loads the sets after the addons (`0x52adec`), so a load-time
/// `GetBindingKey` answers nil there; here, when both slots are already ready (such as `/reload`),
/// they seat before the files run, silently, and [`signal_seeded_load`] signals the load's finish
/// at the reference's step. On a fresh login slot 3 waits for the character's times, and
/// [`slot_loaded`] activates the live set and fires `UPDATE_BINDINGS` then.
pub(crate) fn seed_bindings_for_vm(world: &mut World, script: &mut UiScript) {
    use crate::runtime::account_data::store::{BINDINGS_ACCOUNT, BINDINGS_CHARACTER};
    let defaults = crate::ui_host::script::default_bindings();
    script.set_default_bindings(defaults);
    world.insert_resource(BindingSlotsOwed(0b11));
    for slot in [BINDINGS_ACCOUNT, BINDINGS_CHARACTER] {
        let bytes = match world.get_resource_mut::<crate::runtime::account_data::AccountData>() {
            Some(mut data) => data.load(slot),
            None => Some(Vec::new()),
        };
        if bytes.is_some_and(|bytes| seat_slot(world, script, slot, &bytes)) {
            activate_live_set(script);
        }
    }
}

/// The bindings' load step after the addons (`0x52adec`): when [`seed_bindings_for_vm`] already
/// seated both slots, the finish's `UPDATE_BINDINGS` (`0x562d4f`) fires now, so the loaded files'
/// listeners hear it; a slot still owed fires it from [`slot_loaded`] when it lands.
pub(crate) fn signal_seeded_load(world: &mut World, script: &mut UiScript) {
    if world
        .get_resource::<BindingSlotsOwed>()
        .is_none_or(|owed| owed.0 != 0)
    {
        return;
    }
    crate::ui_host::script::live::lend_world(world, script, |script| {
        script.fire_event("UPDATE_BINDINGS", vec![]);
    });
}

/// The binding slots the load still waits on (`0xbeadd4`), one bit per slot.
#[derive(Resource, Default)]
pub(crate) struct BindingSlotsOwed(u8);

/// One binding slot in (`0x564310`): its keys into its stored set; once both are in, the
/// character's set goes live when it holds anything, else the account's (`0x562d60`).
pub(crate) fn slot_loaded(world: &mut World, script: &mut UiScript, slot: usize, bytes: &[u8]) {
    if !seat_slot(world, script, slot, bytes) {
        return;
    }
    activate_live_set(script);
    // `0x562d60` copies the chosen set into the live set, which fires `UPDATE_BINDINGS` so action
    // buttons repaint their hotkeys once a deferred slot lands after FrameXML loaded.
    crate::ui_host::script::live::lend_world(world, script, |script| {
        script.fire_event("UPDATE_BINDINGS", vec![]);
    });
}

/// One slot's keys into its stored set (`0x564310`); true once no slot is owed.
fn seat_slot(world: &mut World, script: &mut UiScript, slot: usize, bytes: &[u8]) -> bool {
    use crate::runtime::account_data::store::BINDINGS_ACCOUNT;
    let defaults = script.default_binding_modes();
    let text = String::from_utf8_lossy(bytes);
    let (set, bit) = if slot == BINDINGS_ACCOUNT {
        (1, 1)
    } else {
        (2, 2)
    };
    if set == 2 && text.is_empty() {
        script.seed_binding_set_modes(2, None);
        script.seed_modified_click_set(2, None);
    } else {
        let (keys, clicks) = wtf::decode(&text, &defaults);
        script.seed_binding_set_modes(set, Some(keys));
        script.seed_modified_click_set(set, Some(clicks));
    }
    let mut owed = world.get_resource_or_init::<BindingSlotsOwed>();
    owed.0 &= !bit;
    owed.0 == 0
}

/// The load's finish (`0x562d60`): the character's set goes live when it holds anything, else the
/// account's.
fn activate_live_set(script: &mut UiScript) {
    if script.character_bindings_exist() {
        script.load_binding_set(2);
        info!("bindings: character-specific set loaded");
    } else {
        script.load_binding_set(1);
    }
}

/// The reference's binding save (`0x55f3d0`) at the UI shutdown: the account set saved writes both
/// files, the character's empty unless it keeps a set of its own; the character set alone writes
/// its file. A slot still owed writes nothing (`0x55f3d0`, `jne 0x55f425`).
pub(crate) fn save_to_account_data(world: &mut World) {
    use crate::runtime::account_data::store::{BINDINGS_ACCOUNT, BINDINGS_CHARACTER};
    if world
        .get_resource::<BindingSlotsOwed>()
        .is_some_and(|owed| owed.0 != 0)
    {
        return;
    }
    let Some(script) = world.get_non_send_resource::<UiScript>() else {
        return;
    };
    // The sets a copy marked since the load: the account's (`0x55f3e8`) writes both files, else
    // the character's (`0x55f410`) its own.
    let dirty = script.binding_sets_dirty();
    if dirty & 0b110 == 0 {
        return;
    }
    let defaults = script.default_binding_modes();
    let file = |set: u32| -> Vec<u8> {
        match script.stored_binding_set_modes(set) {
            Some(keys) => wtf::encode(
                &keys,
                &defaults,
                &script.stored_modified_click_set(set).unwrap_or_default(),
            )
            .into_bytes(),
            None => Vec::new(),
        }
    };
    let mut slots = Vec::new();
    if dirty & 0b10 != 0 {
        slots.push((BINDINGS_ACCOUNT, file(1)));
    }
    slots.push((BINDINGS_CHARACTER, file(2)));
    crate::runtime::account_data::save_slots(world, &slots);
}

/// `0x5206e0`: enable combat binding mode 1 (`0x55e550`) when our active player is in combat
/// (`UNIT_FIELD_FLAGS & 0x80000`), in auto-ranged combat mode (`[+0x1858] & 0x2`), or attacking
/// in melee (`0x71af90`). No-op without an active player object.
pub(crate) fn refresh_combat_binding_layer(world: &mut World) {
    let mut me = world.query_filtered::<(
        &benilla_session::net::ObjectStore,
        Has<crate::units::creature_anim::Engaged>,
        Has<crate::units::creature_anim::AttackSent>,
    ), With<benilla_session::net::SelfPlayer>>();
    let Some((store, engaged, sent)) = me.iter(world).next() else {
        return;
    };
    let in_combat = store.0.unit_flags() & 0x0008_0000 != 0;
    let auto_mode = world
        .get_resource::<crate::spell::auto_combat::CombatModeFlags>()
        .is_some_and(|m| m.auto());
    let enable = in_combat || auto_mode || engaged || sent;
    crate::ui_host::script::safe_world::lend(world, |script| {
        script.set_binding_mode(1, enable);
    });
}

/// A wheel delta in lines (notches), whatever unit the OS reported: a trackpad's `Pixel` deltas
/// go through Bevy's own conversion factor. Every wheel reader shares it.
pub(crate) fn wheel_lines(unit: MouseScrollUnit, dy: f32) -> f32 {
    match unit {
        MouseScrollUnit::Line => dy,
        MouseScrollUnit::Pixel => dy / MouseScrollUnit::SCROLL_UNIT_CONVERSION_FACTOR,
    }
}

/// Whole notches out of a stream of line deltas, carrying the fraction between frames.
///
/// For consumers that act per notch off the sign alone: the UI's `OnMouseWheel` (stock
/// `ScrollFrameTemplate_OnMouseWheel` moves half a pane per call, `UIPanelTemplates.lua:150`) and
/// the realm list's row step. A reversal drops the carried fraction: it is a new gesture.
#[derive(Default)]
pub(crate) struct WheelNotches {
    carry: f32,
}

impl WheelNotches {
    /// Add `lines` of travel; returns the signed whole notches it completes (usually 0 or ±1).
    pub(crate) fn feed(&mut self, lines: f32) -> i32 {
        if lines == 0.0 || !lines.is_finite() {
            return 0;
        }
        if self.carry != 0.0 && self.carry.signum() != lines.signum() {
            self.carry = 0.0;
        }
        self.carry += lines;
        let whole = self.carry.trunc();
        self.carry -= whole;
        whole as i32
    }
}

/// Where [`run_input_pass`] reads the relative moves. 12340 takes each as its own input event,
/// the cursor's offset from the centre read as its message is handled (`0x86a627`-`0x86a661`):
/// [`Self::Messages`], the window's motion messages in their order, and the pass's reading when
/// the resource is absent. [`Self::Polled`] deviates: on macOS winit delivers a zero drag delta
/// on every other frame, so the player plugin there reads the frame's delta off
/// `CGGetLastMouseDelta` (`camera::poll_macos_mouse_delta`) and the pass takes it as one move
/// after the rest. A resource, not a `cfg`, so every host tests both readings and no test reads
/// the machine's mouse.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum RelativeMoves {
    #[default]
    Messages,
    Polled,
}

/// What [`run_input_pass`]'s world half reads and writes between its calls into Lua.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DispatchInputs<'w, 's> {
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    // What the active layout names a letter, digit or punctuation key.
    layout: Res<'w, LayoutNames>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    buttons: Res<'w, ButtonInput<MouseButton>>,
    // Each button edge and wheel message, taken in the window's order with the keys.
    button_edges: MessageReader<'w, 's, MouseButtonInput>,
    wheels: MessageReader<'w, 's, MouseWheel>,
    capture: Res<'w, UiKeyboardCapture>,
    hover: Res<'w, PlayerUiHover>,
    // The dev overlay's pointer flag, which a press and a wheel notch read.
    egui: Option<Res<'w, EguiPointerOver>>,
    dispatch: ResMut<'w, BindingDispatch>,
    state: ResMut<'w, BindingsState>,
    focus_lost: MessageReader<'w, 's, bevy::input::keyboard::KeyboardFocusLost>,
    cover: Option<Res<'w, crate::ui_host::loading_screen::LoadingScreen>>,
    // The clock read as the pass takes each event, stored as its time (`0x868d77`, `0xb499a4`).
    clock: crate::runtime::async_clock::AsyncClock<'w>,
    event_time: ResMut<'w, crate::runtime::async_clock::InputEventTime>,
    // The relative moves this pass, each handled at its own clock read for the look's sets; under
    // `RelativeMoves::Polled` the accumulated delta, which the poll writes.
    moves_from: Option<Res<'w, RelativeMoves>>,
    motion: Res<'w, bevy::input::mouse::AccumulatedMouseMotion>,
    motions: MessageReader<'w, 's, bevy::input::mouse::MouseMotion>,
    // The window's messages in arrival order, which orders the keys against the relative moves.
    window_events: Option<Res<'w, Messages<bevy::window::WindowEvent>>>,
    window_cursor: Local<'s, bevy::ecs::message::MessageCursor<bevy::window::WindowEvent>>,
}

/// The mouse buttons a binding names (`BUTTON1`-`BUTTON5`).
const BINDABLE_BUTTONS: [MouseButton; 5] = [
    MouseButton::Left,
    MouseButton::Right,
    MouseButton::Middle,
    MouseButton::Forward,
    MouseButton::Back,
];

/// An input message the pass takes, in arrival order (`0x869e00`).
pub(crate) enum Taken {
    Key(KeyboardInput),
    /// One relative move: the motion since the last one the pass took.
    Look(Vec2),
    /// One move of the pointer (`0x47fea0` posts it): where it is now in window pixels, `None` when
    /// it left the window.
    Pointer(Option<Vec2>),
    Button(MouseButton, ButtonState),
    /// The wheel's vertical travel in lines.
    Wheel(f32),
    /// The window lost the pointer's capture with its focus (`WM_CAPTURECHANGED` posts it,
    /// `0x869e00`): its dispatch releases each button the event layer's word holds, lowest first,
    /// each a mouse-up of its own at the clock as it goes (`0x4800f0` at `0x480170`, `0x47ff10` at
    /// `0x480117`).
    CaptureLost,
}

/// The modifier keys by side as the pass dispatches each message, the reference's word
/// (`0xb41830`): bit `n` for its key `n` (left and right shift, control, alt), a key down setting
/// its bit (`0x47f9da`) and a key up clearing it (`0x47fa2c`), each message carrying the word as it
/// then stands (`0x47f9eb`, `0x47fe4c`). Super rides above them for the Super deviation (module
/// doc); the reference has no such key.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct ModWord(u8);

/// [`ModWord`]'s keys, bit by bit.
const MOD_KEYS: [KeyCode; 8] = [
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
    KeyCode::ControlLeft,
    KeyCode::ControlRight,
    KeyCode::AltLeft,
    KeyCode::AltRight,
    KeyCode::SuperLeft,
    KeyCode::SuperRight,
];

impl ModWord {
    fn bit(code: KeyCode) -> Option<u8> {
        MOD_KEYS.iter().position(|k| *k == code).map(|i| 1 << i)
    }

    /// The word ahead of this pass's first message: the key planes as the pass's own key messages
    /// found them, each modifier with a message read before its first one (a press that is no
    /// repeat found it up, any other found it down), every other one as the planes hold it.
    pub(crate) fn before(keys: &ButtonInput<KeyCode>, messages: &[Taken]) -> Self {
        let mut word = 0;
        for (i, code) in MOD_KEYS.iter().enumerate() {
            let first = messages.iter().find_map(|m| match m {
                Taken::Key(ev) if ev.key_code == *code => Some(ev),
                _ => None,
            });
            let down = match first {
                Some(ev) => ev.state == ButtonState::Released || ev.repeat,
                None => keys.pressed(*code),
            };
            word |= u8::from(down) << i;
        }
        Self(word)
    }

    /// A key message's change to the word; `false` when the reference posts nothing for it, a
    /// modifier's down while its bit is set (`0x47f9d8`) or its up while clear (`0x47fa28`).
    pub(crate) fn take(&mut self, ev: &KeyboardInput) -> bool {
        let Some(bit) = Self::bit(ev.key_code) else {
            return true;
        };
        let down = ev.state == ButtonState::Pressed;
        if (self.0 & bit != 0) == down {
            return false;
        }
        self.0 ^= bit;
        true
    }

    /// The six reference keys by side, as `UiScript::set_modifier_keys` takes them.
    pub(crate) fn sides(self) -> u8 {
        self.0 & 0x3f
    }
    pub(crate) fn shift(self) -> bool {
        self.0 & 0x3 != 0
    }
    pub(crate) fn ctrl(self) -> bool {
        self.0 & 0xc != 0
    }
    pub(crate) fn alt(self) -> bool {
        self.0 & 0x30 != 0
    }
    pub(crate) fn sup(self) -> bool {
        self.0 & 0xc0 != 0
    }
}

/// This pass's keys, button edges, wheel messages and relative moves in the order the window
/// posted them, each message matched to the window's post of it, then any the window did not post
/// (a test's or a probe's own message) in their own order. A relative move is the cursor's offset
/// from the centre read as its message is handled (`0x86a627`-`0x86a661`), so the motion between
/// two other events is one move: a run of device motions with no other event between them is
/// taken as their sum. The pointer's moves are the window's, and a run of them with no other event
/// between is one move to where the run ends, as the OS posts one mouse move for the pointer's
/// travel while no other message is waiting. Under [`RelativeMoves::Polled`] the frame's polled
/// delta is the one relative move, taken after the rest.
fn taken_in_order(keys: Vec<KeyboardInput>, p: &mut DispatchInputs) -> Vec<Taken> {
    use bevy::window::WindowEvent;
    use std::collections::VecDeque;
    // The first of `queue` the window's post `posted` names, taken out.
    fn matched<T>(queue: &mut VecDeque<T>, posted: impl Fn(&T) -> bool) -> Option<T> {
        let at = queue.iter().position(posted)?;
        queue.remove(at)
    }
    // The run of moves the pass's messages end in, relative and pointer alike.
    fn trailing_moves(out: &mut [Taken]) -> impl Iterator<Item = &mut Taken> {
        let run = out
            .iter()
            .rev()
            .take_while(|t| matches!(t, Taken::Look(_) | Taken::Pointer(_)))
            .count();
        let len = out.len();
        out[len - run..].iter_mut()
    }
    // A relative move joins the one in the run just taken: nothing came between them.
    fn push_move(out: &mut Vec<Taken>, d: Vec2) {
        for t in trailing_moves(out) {
            if let Taken::Look(sum) = t {
                *sum += d;
                return;
            }
        }
        out.push(Taken::Look(d));
    }
    // A pointer move replaces the one in the run just taken.
    fn push_pointer(out: &mut Vec<Taken>, at: Option<Vec2>) {
        for t in trailing_moves(out) {
            if let Taken::Pointer(last) = t {
                *last = at;
                return;
            }
        }
        out.push(Taken::Pointer(at));
    }
    let mut keys = VecDeque::from(keys);
    let mut edges: VecDeque<MouseButtonInput> = p.button_edges.read().copied().collect();
    let mut wheels: VecDeque<MouseWheel> = p.wheels.read().copied().collect();
    let read: Vec<Vec2> = p.motions.read().map(|m| m.delta).collect();
    let polled = p.moves_from.as_deref() == Some(&RelativeMoves::Polled);
    let moves: Vec<Vec2> = if polled {
        (p.motion.delta != Vec2::ZERO)
            .then_some(p.motion.delta)
            .into_iter()
            .collect()
    } else {
        read
    };
    let mut moves = VecDeque::from(moves);
    let button = |e: &MouseButtonInput| Taken::Button(e.button, e.state);
    let wheel = |w: &MouseWheel| Taken::Wheel(wheel_lines(w.unit, w.y));
    let mut out = Vec::new();
    if let Some(window) = p.window_events.as_ref() {
        for e in p.window_cursor.read(window) {
            match e {
                WindowEvent::KeyboardInput(k) => {
                    if let Some(ev) = matched(&mut keys, |ev| ev == k) {
                        out.push(Taken::Key(ev));
                    }
                }
                WindowEvent::MouseButtonInput(b) => {
                    out.extend(matched(&mut edges, |e| e == b).as_ref().map(button));
                }
                WindowEvent::MouseWheel(w) => {
                    out.extend(matched(&mut wheels, |e| e == w).as_ref().map(wheel));
                }
                WindowEvent::MouseMotion(m) if !polled => {
                    if let Some(d) = matched(&mut moves, |d| *d == m.delta) {
                        push_move(&mut out, d);
                    }
                }
                WindowEvent::CursorMoved(m) => push_pointer(&mut out, Some(m.position)),
                WindowEvent::CursorLeft(_) => push_pointer(&mut out, None),
                WindowEvent::WindowFocused(f) if !f.focused => out.push(Taken::CaptureLost),
                _ => {}
            }
        }
    }
    out.extend(keys.into_iter().map(Taken::Key));
    out.extend(edges.iter().map(button));
    out.extend(wheels.iter().map(wheel));
    for d in moves {
        push_move(&mut out, d);
    }
    out
}

/// [`run_input_pass`]'s memory across frames.
#[derive(Default)]
pub(crate) struct DispatchLocals {
    same_vm: crate::ui_host::script::VmMemo<bool>,
    notches: WheelNotches,
}

/// The input pass (`0x480410` at `0x47f12d`): it takes the frame's input messages one at a time in
/// the window's order (`0x869e00` at `0x480455`, `0x480491`), each stamped with the clock read as
/// it is taken (`0x868d77`), and dispatches each whole (`0x480130` at `0x480478`) before taking the
/// next: the UI's handlers ([`UiWalk`]), then, for what reaches the world frame, its binding
/// (`0x563150`) or the world's look (see the module doc). The world half runs in the world alone.
///
/// Exclusive: every handler and binding body runs with the `World` lent, so the script calls it
/// makes apply inside it, and no parameter is held across it.
pub(crate) fn run_input_pass(
    world: &mut World,
    inputs: &mut bevy::ecs::system::SystemState<DispatchInputs>,
    ui_inputs: &mut bevy::ecs::system::SystemState<crate::ui_host::script::UiInputParams>,
    mut locals: Local<DispatchLocals>,
    mut ui_locals: Local<crate::ui_host::script::UiLocals>,
) {
    use crate::ui_host::script::UiWalk;
    // The pass's messages in the window's order, and the modifier word ahead of the first.
    let (events, mut mods) = {
        let mut p = inputs.get_mut(world);
        let keyboard: Vec<KeyboardInput> = p.keyboard.read().cloned().collect();
        let events = taken_in_order(keyboard, &mut p);
        let mods = ModWord::before(&p.keys, &events);
        (events, mods)
    };
    let mut ui = UiWalk::begin(world, ui_inputs, &mut ui_locals, mods, &events);
    let in_world = world
        .get_resource::<State<benilla_session::char_select::ClientState>>()
        .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    let mut script = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share);
    // Autorun's bit of the input control's word (`0x1000`), which the controller keeps.
    let autorun = world
        .get_resource::<crate::player::Player>()
        .is_some_and(|p| p.autorun);
    // The word's mouse bits ahead of the head's clears, whose last clear ends the free look and
    // returns the mouse to normal mode (`0x5fa450` at `0x5fac72`, `0x5fa538`, `0x5fa569`).
    let was_mouse = in_world && crate::player::mover_sync::mouse_bits(world);
    let mut p = inputs.get_mut(world);
    // A chord against the live table as it stands now.
    macro_rules! resolve {
        ($chord:expr, $dev:expr) => {{
            if let Some(s) = script.as_ref() {
                p.dispatch.refresh(s);
            }
            p.dispatch.resolve($chord, $dev)
        }};
    }
    // One binding body, down or up, with the `World` lent.
    macro_rules! run {
        ($command:expr, $down:expr) => {{
            let command: &str = $command;
            let ran = crate::ui_host::script::safe_world::lua!(world, inputs, p, |s| s
                .execute_binding(command, $down));
            if let Some(Err(e)) = ran {
                warn!("bindings({command}): {e}");
            }
        }};
    }
    // One matching press: the command's body with `keystate = "down"`, and a latch on its input
    // so the release can run the up-half.
    macro_rules! press {
        ($command:expr, $key:expr) => {{
            let command: String = $command;
            run!(&command, true);
            p.state.latched.push(($key, command));
        }};
    }
    // A base key's release: drop its latch and run the command's `runOnUp` up-half, even while
    // typing (the reference completes a pressed binding's release regardless of focus, `0x4f6b70`,
    // a button's `0x4f6c90`).
    macro_rules! release {
        ($key:expr) => {{
            let key: Held = $key;
            let mut i = 0;
            while i < p.state.latched.len() {
                if p.state.latched[i].0 == key {
                    let (_, command) = p.state.latched.remove(i);
                    run!(&command, false);
                } else {
                    i += 1;
                }
            }
        }};
    }
    if in_world {
        // Deviation: latches die with the VM that made them, because a latch names a command of
        // that VM's table and releasing it against a new one would run another load's up-half. The
        // reference keeps a held key running through `ReloadUI`; here it re-latches on its next
        // press. The held bits die with it, as the key's Stop would have cleared them.
        let mut resync = false;
        if let Some(script) = script.as_ref() {
            if locals.same_vm.claim(script) {
                p.state.latched.clear();
                p.state.world_mods.clear();
                resync = !p.state.held.is_empty();
                p.state.held.clear();
            }
        }
        // The reference's two bulk clears: the window deactivate (`and [esi+4],0xfffff00f` at
        // `0x5fc970`, bits `0x10`-`0x800` only, so the mouse pair, autorun, ascend and descend
        // survive), which syncs the mover (`0x5fbbc0` at `0x5fc981`), and the world enter behind
        // the loading cover, which clears every bit, the started ones too, and sends nothing
        // (`0x5fac60`). A key's latch meets them in the stuck-latch sweep too, whose up-half runs
        // the Stop.
        let covered = p.cover.as_ref().is_some_and(|c| c.covering());
        let mut deactivated = false;
        if covered {
            p.state.held.clear();
        } else if p.focus_lost.read().count() > 0 {
            p.state.held.retain(|&i| {
                matches!(
                    i,
                    Input::TurnOrAction
                        | Input::CameraOrSelectOrMove
                        | Input::Ascend
                        | Input::Descend
                )
            });
            deactivated = true;
        }
        if covered || resync || deactivated {
            crate::ui_host::script::safe_world::release(p);
            if covered {
                if let Some(mut player) = world.get_resource_mut::<crate::player::Player>() {
                    player.synced.reset();
                }
            } else if deactivated {
                crate::player::mover_sync::deactivate_sync(world);
            } else {
                // The reload's clear syncs at the last input event's time, as the key's Stop would,
                // and lets go of the armed press as the clear of the last mouse bit does
                // (`0x5fa695`).
                crate::player::camera::forget_armed_presses(world);
                crate::ui_host::script_calls::in_call_step(
                    world,
                    crate::player::mover_sync::resync_mover,
                );
            }
            p = inputs.get_mut(world);
        }
        if let Some(s) = script.as_mut() {
            // The word the verbs' change tests read as this pass's bodies move it (`0x5fa170`).
            s.set_control_word(p.state.control_word() | if autorun { 0x1000 } else { 0 });
        }
        crate::ui_host::script::safe_world::release(p);
        crate::player::camera::world_mouse_head(world, covered);
        if was_mouse && !crate::player::mover_sync::mouse_bits(world) {
            crate::player::mover_sync::last_mouse_bit_cleared(world, false);
        }
        p = inputs.get_mut(world);
    }
    let keys = p.keys.clone();
    let buttons = p.buttons.clone();
    let dev_affordances = crate::runtime::run_mode::dev_affordances();

    // ── Who owns a key ── a focused EditBox eats every key while it holds focus; a shown keyboard
    // frame eats the key whose message it took. Both suppress a press and nothing
    // else: in the reference a focused box makes the movement handlers no-ops, so the direction
    // bits are frozen, not cleared. What does clear them is the OS window-deactivate handler (off
    // the root's WM_ACTIVATE slot `[root+0x1134]`); here bevy's `KeyboardFocusLost` and
    // `ButtonInput::release_all` reach the stuck-latch sweep below.
    //
    // ── The pressed-key reconcile ── against bevy's button planes, before this frame's messages: a
    // release the window never saw drops off the list, and a window deactivate empties it, the
    // reference's wipe, so a key held across an alt-tab re-latches on its next repeat.
    if in_world {
        p.state
            .down
            .retain(|&kc| physically_down(Held::Key(kc), &keys, &buttons));
    }

    // ── Keyboard ── press edges run their command, gated on ownership and the capture arm;
    // release edges unlatch and run the `runOnUp` up-half.
    let mut events = std::collections::VecDeque::from(events);
    while let Some(taken) = events.pop_front() {
        let taken = &taken;
        // A capture loss releases the word's lowest held button as a message of its own, then
        // reads the word again (`0x48011c`).
        if let Taken::CaptureLost = taken {
            if let Some(b) = ui.as_ref().and_then(UiWalk::lowest_held_button) {
                events.push_front(Taken::CaptureLost);
                events.push_front(Taken::Button(b, ButtonState::Released));
            }
            continue;
        }
        // A modifier's key message moves the word as it is dispatched, or is no message at all.
        if let Taken::Key(ev) = taken {
            if !mods.take(ev) {
                continue;
            }
        }
        let (shift, ctrl, alt, sup) = (mods.shift(), mods.ctrl(), mods.alt(), mods.sup());
        // The dev overlays' plane, Ctrl+Shift without Alt (`modkeys::dev_chord`, which Super blocks
        // too, as the `sup` gate below keeps any Super-held press from dispatching), which costs the
        // keyboard its fallback probe (`BindingDispatch::resolve`). Only in a build with dev
        // affordances: a player build keeps the reference's `CTRL-SHIFT-P` fallback to `SHIFT-P`.
        let dev_plane = ctrl && shift && !alt && dev_affordances;
        // The message's time, the clock read as the pass takes it (`0x868d77`), which each of its
        // handlers stores (`0xb499a4`).
        let at = p.clock.now();
        p.event_time.0 = at;
        // Whether a frame took this key message (`0x4943c0`), so it never reaches the world
        // frame's binding (`0x4f6aeb` -> `0x4f6b56`), or a frame other than the world frame took
        // this press (`0x495597`), whose binding only the world frame's handler runs (`0x4f6c76`).
        let mut eaten = false;
        // The message went straight to the world frame, past every UI frame (`0x51fac0`).
        let mut straight = false;
        // A press has a taker the world frame may be, read ahead of the handlers as the mouse-down
        // handler reads it: the frame holding the capture (`0x495527`), else the mouse focus
        // (`0x49552e`), else none (`0x495533` -> `0x4955c1`).
        let taker = matches!(taken, Taken::Button(_, ButtonState::Pressed))
            && script
                .as_ref()
                .is_some_and(|s| s.mouse_capture_held() || s.world_holds_mouse_focus());
        // The mouse mode this message is dispatched in (`[event+0x10]`, from `0xb41828` at
        // `0x47fe3c`): relative while the word holds a mouse bit, as the set and the clear switch
        // it inside their calls (`0x512d60` at `0x5fa275`, `0x512dc0` at `0x5fa569`).
        crate::ui_host::script::safe_world::release(p);
        let relative = crate::player::mover_sync::mouse_bits(world);
        p = inputs.get_mut(world);
        if let Some(ui) = ui.as_mut() {
            crate::ui_host::script::safe_world::release(p);
            ui.hold_button(taken);
            // The game UI's filter, installed in the world only (`0x52aa83`).
            let filtered = if in_world {
                ui.filter_mouse(world, taken, relative)
            } else {
                crate::ui_host::script::Filtered::Passed
            };
            if filtered == crate::ui_host::script::Filtered::Passed {
                eaten = ui.take(world, ui_inputs, taken, mods);
            }
            p = inputs.get_mut(world);
            match filtered {
                crate::ui_host::script::Filtered::Taken => continue,
                crate::ui_host::script::Filtered::World => straight = true,
                crate::ui_host::script::Filtered::Passed => {}
            }
        }
        // ── Wheel ── each notch walks the wheel frames down (`0x494915`), and only one the world
        // frame takes runs its binding, a press and its release back to back: the reference hands
        // one chord to its binding dispatch with `isDown=1` then `isDown=0` per wheel message
        // (`0x4f5cce`, `0x4f5ce9`). A `runOnUp` command runs both halves; a plain one's up leg is a
        // no-op in the command runner. A trackpad's fractional lines carry to whole notches.
        if let &Taken::Wheel(lines) = taken {
            let steps = locals.notches.feed(lines);
            let key = if steps > 0 {
                BindKey::WheelUp
            } else {
                BindKey::WheelDown
            };
            let chord = Chord {
                alt,
                ctrl,
                shift,
                key,
            };
            for _ in 0..steps.unsigned_abs() {
                // The wheel message's one time, for each of its notches (`0x4948d0`).
                p.event_time.0 = at;
                let mut walked = None;
                if let Some(ui) = ui.as_mut() {
                    crate::ui_host::script::safe_world::release(p);
                    walked = ui.wheel_notch(world, steps.signum() as f32);
                    p = inputs.get_mut(world);
                }
                // With no UI pointer to walk from, the notch is the world frame's where that frame
                // holds the last mouse event's point (`0x494939`, `0x494940`).
                let to_world = walked.unwrap_or_else(|| {
                    script
                        .as_ref()
                        .and_then(UiScript::world_frame_rect)
                        .is_some_and(|w| w.wheel)
                });
                // `sup`: the Super deviation (module doc). The dev overlay keeps its own wheel.
                if !in_world || !to_world || sup || p.egui.as_ref().is_some_and(|e| e.0) {
                    continue;
                }
                if let Some(command) = resolve!(chord, false).map(str::to_owned) {
                    press!(command, Held::Wheel);
                    release!(Held::Wheel);
                }
            }
            continue;
        }
        if !in_world {
            continue;
        }
        let ev = match taken {
            Taken::Key(ev) => ev,
            // A pointer move's only handler is the UI's (`0x4945a0`); the wheel's ran above.
            Taken::Pointer(_) | Taken::CaptureLost | Taken::Wheel(_) => continue,
            Taken::Look(delta) => {
                // The relative move's handler (`0x5fba60` at `0x512ce7`) stores its time
                // (`0x494775`), turns the look and syncs the body to it (`0x6023d0` at
                // `0x5fbbb4`) at its own clock read (`0x6025aa`), as the pass takes it.
                let m = crate::runtime::async_clock::LookMove { delta: *delta, at };
                crate::ui_host::script::safe_world::release(p);
                crate::player::take_relative_move(world, m);
                p = inputs.get_mut(world);
                continue;
            }
            // ── Mouse buttons ── a press only when it went to the world frame, a release always:
            // it ends what its press latched, wherever the pointer is by then, and nothing for a
            // press the world frame did not get; each at its own message's time (button down
            // `0x4954ad`, button up `0x4947e0`).
            &Taken::Button(b, state) => {
                let down = state == ButtonState::Pressed;
                // The dev overlay under the free pointer takes a press ahead of the frames.
                let overlay =
                    !relative && p.egui.as_ref().is_some_and(|e| e.0) && p.hover.0.is_none();
                let worlds = straight || (taker && !eaten && !overlay);
                // The world frame's own handler, ahead of the button's binding (`0x4f6c10`:
                // `0x51fb00` at `0x4f6c34`, then `0x563150` at `0x4f6c76`).
                crate::ui_host::script::safe_world::release(p);
                crate::player::camera::world_button(world, b, down, worlds);
                p = inputs.get_mut(world);
                if !BINDABLE_BUTTONS.contains(&b) {
                    continue;
                }
                if !down {
                    release!(Held::Mouse(b));
                } else if !sup
                    && worlds
                    && !p.state.latched.iter().any(|(k, _)| *k == Held::Mouse(b))
                {
                    let chord = Chord {
                        alt,
                        ctrl,
                        shift,
                        key: BindKey::Mouse(b),
                    };
                    if let Some(command) = resolve!(chord, false).map(str::to_owned) {
                        press!(command, Held::Mouse(b));
                    }
                }
                continue;
            }
        };
        let typing = p.capture.typing;
        // A modifier runs no binding: the world frame tells the UI of its press (`0x4f6b15`), which
        // a focused box or a keyboard frame takes ahead of it, and of the release of one it had.
        if let Some(name) = chord::modifier_name(ev.key_code) {
            let down = ev.state == ButtonState::Pressed;
            let had = p.state.world_mods.contains(&ev.key_code);
            p.state.world_mods.retain(|&k| k != ev.key_code);
            let told = if down { !typing && !eaten } else { had };
            if told {
                if down {
                    p.state.world_mods.push(ev.key_code);
                }
                let args = vec![
                    ScriptValue::Str(name.to_string()),
                    ScriptValue::Int(i64::from(down)),
                ];
                crate::ui_host::script::safe_world::lua!(world, inputs, p, |s| s
                    .fire_event("MODIFIER_STATE_CHANGED", args));
            }
            continue;
        }
        let key = chord::normalize_key(ev.key_code);
        match ev.state {
            ButtonState::Pressed => {
                // A focused box in alt-arrow mode declines the four arrows, so their bindings
                // fire while typing (`UiKeyboardCapture::arrows_fall_through`).
                let arrow_exempt = p.capture.arrows_fall_through
                    && matches!(
                        ev.key_code,
                        KeyCode::ArrowLeft
                            | KeyCode::ArrowRight
                            | KeyCode::ArrowUp
                            | KeyCode::ArrowDown
                    );
                // A repeat is a key we already believe is down, the reference's test. Recorded
                // before the gates below, so a key held through a focused box stays down.
                let repeat = p.state.down.contains(&key);
                if !repeat {
                    p.state.down.push(key);
                }
                // `sup`: the Super deviation (module doc).
                if (typing && !arrow_exempt) || eaten || sup || repeat {
                    continue;
                }
                if p.state.latched.iter().any(|(k, _)| *k == Held::Key(key)) {
                    continue; // already latched (missed release would double-latch)
                }
                // Named under the layout this press was typed in; a key 1.12 cannot name binds
                // nothing.
                let Some(name) = chord::key_token(ev.key_code, &p.layout) else {
                    continue;
                };
                let chord = Chord {
                    alt,
                    ctrl,
                    shift,
                    key: BindKey::Key(name),
                };
                if let Some(command) = resolve!(chord, dev_plane).map(str::to_owned) {
                    press!(command, Held::Key(key));
                }
            }
            ButtonState::Released => {
                p.state.down.retain(|&kc| kc != key);
                release!(Held::Key(key));
            }
        }
    }

    // ── The stuck-latch sweep ── a release the window never saw: a latch whose base key reads up
    // unlatches now and runs its up-half. The reference's two bulk clears land here too, since
    // bevy zeroes `ButtonInput` for both (see the clears above). UI keyboard focus never reaches
    // here.
    let mut stuck: Vec<Held> = Vec::new();
    for (k, _) in &p.state.latched {
        if in_world && !physically_down(*k, &keys, &buttons) && !stuck.contains(k) {
            stuck.push(*k);
        }
    }
    // No input event: the release reads the last event's time, which only an event's handler
    // writes (`0xb499a4`).
    for k in stuck {
        release!(k);
    }
    if let Some(ui) = ui {
        crate::ui_host::script::safe_world::release(p);
        ui.finish(world, ui_inputs, &mut ui_locals);
    }
}

/// Is this input physically down, per bevy's button planes? The stuck-latch sweep and the
/// pressed-key reconcile must agree, so both ask here. `ENTER` is down while either physical
/// key is, since [`chord::normalize_key`] folds `NUMPADENTER` into it.
fn physically_down(
    key: Held,
    keys: &ButtonInput<KeyCode>,
    buttons: &ButtonInput<MouseButton>,
) -> bool {
    match key {
        Held::Key(KeyCode::Enter) => {
            keys.pressed(KeyCode::Enter) || keys.pressed(KeyCode::NumpadEnter)
        }
        Held::Key(kc) => keys.pressed(kc),
        Held::Mouse(b) => buttons.pressed(b),
        // A notch is a press and a release in one frame; it is never "held".
        Held::Wheel => false,
    }
}

#[cfg(test)]
mod tests {
    use bevy::input::keyboard::{Key, KeyboardInput};
    use bevy::input::mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel};

    use super::*;

    /// A core `Bindings.xml` in the reference's shapes over the real binding functions, and bodies
    /// that count their runs where the stock one would open a window; plus its defaults.
    const CORE: &str = r#"<Bindings>
        <Binding name="MOVEANDSTEER" runOnUp="true" header="MOVEMENT">
            if keystate == "down" then CameraOrSelectOrMoveStart() TurnOrActionStart()
            else CameraOrSelectOrMoveStop() TurnOrActionStop() end
        </Binding>
        <Binding name="MOVEFORWARD" runOnUp="true">
            if keystate == "down" then MoveForwardStart() else MoveForwardStop() end
        </Binding>
        <Binding name="TURNLEFT" runOnUp="true">
            if keystate == "down" then TurnLeftStart() else TurnLeftStop() end
        </Binding>
        <Binding name="JUMP" runOnUp="true">
            if ( keystate == "down" ) then
                JumpOrAscendStart();
            else
                AscendStop();
            end
        </Binding>
        <Binding name="SITORSTAND" runOnUp="true">
            if ( keystate == "down" ) then
                SitStandOrDescendStart();
            else
                DescendStop();
            end
        </Binding>
        <Binding name="TOGGLESHEATH">ToggleSheath()</Binding>
        <Binding name="TOGGLEAUTORUN">ToggleAutoRun()</Binding>
        <Binding name="ACTIONBUTTON1" runOnUp="true" header="ACTIONBAR">AB1 = keystate</Binding>
        <Binding name="BONUSACTIONBUTTON1" runOnUp="true">PET1 = keystate</Binding>
        <Binding name="BONUSACTIONBUTTON10" runOnUp="true">PET10 = keystate</Binding>
        <Binding name="TARGETNEARESTENEMY" header="TARGETING">TABS = (TABS or 0) + 1</Binding>
        <Binding name="TARGETPREVIOUSENEMY">STABS = (STABS or 0) + 1</Binding>
        <Binding name="TOGGLECHARACTER3" header="INTERFACE">PETPAPER = 1</Binding>
        <Binding name="TOGGLEUI" header="MISC">UITOGGLES = (UITOGGLES or 0) + 1</Binding>
        <Binding name="CAMERAZOOMIN" header="CAMERA">CameraZoomIn(1.0)</Binding>
        <Binding name="CAMERAZOOMOUT">CameraZoomOut(1.0)</Binding>
    </Bindings>"#;
    const DEFAULTS: &str = "bind BUTTON3 MOVEANDSTEER\r\nbind W MOVEFORWARD\r\nbind UP MOVEFORWARD\r\n\
        bind A TURNLEFT\r\nbind LEFT TURNLEFT\r\nbind SPACE JUMP\r\nbind X SITORSTAND\r\n\
        bind Z TOGGLESHEATH\r\nbind NUMLOCK TOGGLEAUTORUN\r\nbind BUTTON4 TOGGLEAUTORUN\r\n\
        bind 1 ACTIONBUTTON1\r\nbind CTRL-1 BONUSACTIONBUTTON1\r\nbind CTRL-0 BONUSACTIONBUTTON10\r\n\
        bind TAB TARGETNEARESTENEMY\r\nbind SHIFT-TAB TARGETPREVIOUSENEMY\r\n\
        bind SHIFT-P TOGGLECHARACTER3\r\nbind ALT-Z TOGGLEUI\r\n\
        bind MOUSEWHEELUP CAMERAZOOMIN\r\nbind MOUSEWHEELDOWN CAMERAZOOMOUT\r\n";

    /// A VM with [`CORE`] declared and [`DEFAULTS`] live, as a first login has them.
    fn core_script() -> UiScript {
        let mut script = UiScript::new().expect("VM");
        script.set_default_bindings(benilla_ui::script::keybind::parse_bindings_wtf(DEFAULTS));
        script.load_binding_set(1);
        script.register_bindings(&benilla_ui::bindings_xml::parse(CORE).expect("well-formed"));
        script
    }

    /// The dispatch harness over [`core_script`].
    fn harness() -> App {
        vm_harness(core_script())
    }

    fn key(app: &mut App, k: KeyCode, state: bevy::input::ButtonState, repeat: bool) {
        app.world_mut().write_message(KeyboardInput {
            key_code: k,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state,
            text: None,
            repeat,
            window: Entity::PLACEHOLDER,
        });
    }
    fn press_key(app: &mut App, k: KeyCode) {
        key(app, k, bevy::input::ButtonState::Pressed, false);
    }
    fn release_key(app: &mut App, k: KeyCode) {
        key(app, k, bevy::input::ButtonState::Released, false);
    }
    /// A press the OS has flagged as auto-repeat; whether it acts as one is ours to decide.
    fn repeat_key(app: &mut App, k: KeyCode) {
        key(app, k, bevy::input::ButtonState::Pressed, true);
    }
    fn state(app: &App) -> &BindingsState {
        app.world().resource::<BindingsState>()
    }
    fn mouse(app: &mut App, button: MouseButton, state: bevy::input::ButtonState) {
        app.world_mut().write_message(MouseButtonInput {
            button,
            state,
            window: Entity::PLACEHOLDER,
        });
    }
    fn wheel(app: &mut App, y: f32) {
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y,
            window: Entity::PLACEHOLDER,
        });
    }

    /// A primary window, so the input pass's UI half runs and its key handlers answer.
    fn with_window(app: &mut App) {
        app.world_mut()
            .spawn((Window::default(), bevy::window::PrimaryWindow));
    }

    /// Show or hide `EATER`, a keyboard frame whose `OnKeyDown` takes every key (the existence
    /// gate), made on first use.
    fn eater(app: &mut App, shown: bool) {
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(&format!(
                "if not EATER then \
                   EATER = CreateFrame('Frame', 'EATER') EATER:EnableKeyboard(true) \
                   EATER:SetScript('OnKeyDown', function() end) \
                 end \
                 if {shown} then EATER:Show() else EATER:Hide() end"
            ))
            .expect("the eater loads");
    }

    /// One addon's `Bindings.xml` in the reference's shape: a `runOnUp` binding forking on
    /// `keystate`, and a one-shot. Each half counts itself in a global.
    const PROBE_BINDINGS: &str = r#"<Bindings>
        <Binding name="PROBEHOLD" runOnUp="true" header="PROBE">
            if ( keystate == "down" ) then
                PROBE_DOWN = (PROBE_DOWN or 0) + 1;
            else
                PROBE_UP = (PROBE_UP or 0) + 1;
            end
            PROBE_LAST = keystate;
        </Binding>
        <Binding name="PROBEEDGE">
            PROBE_EDGE = (PROBE_EDGE or 0) + 1;
        </Binding>
    </Bindings>"#;

    /// The with-VM harness: a real engine table under the real [`run_input_pass`], in the world
    /// and with no window, so its world half runs alone; its probes derive the map, so the
    /// derivation is under test too. The world frame covers the screen, as `WorldFrame.xml` has it,
    /// with the pointer on it.
    fn vm_harness(script: UiScript) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::input::InputPlugin));
        crate::ui_host::script::init_ui_half(&mut app);
        app.insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ))
        .init_resource::<BindingsState>()
        .init_resource::<BindingDispatch>()
        .init_resource::<crate::runtime::async_clock::InputEventTime>()
        .init_resource::<FrameEdges>()
        // The frame's edges, read off the word and the one-shot verbs' calls by the tests.
        .add_systems(
            Update,
            (
                run_input_pass,
                apply_waiting_binding_calls,
                observe_frame_edges,
            )
                .chain(),
        );
        script
            .run(
                "SEEN = {} \
                 for _, n in ipairs({ 'JumpOrAscendStart', 'ToggleRun', 'ToggleAutoRun', \
                   'ToggleSheath', 'CameraZoomIn', 'CameraZoomOut' }) do \
                   local f = _G[n] \
                   _G[n] = function(...) \
                     SEEN[n] = (SEEN[n] or 0) + (tonumber((...)) or 1) return f(...) end \
                 end",
            )
            .expect("the one-shot watch loads");
        script
            .run("CreateFrame('WorldFrame', 'WorldFrame'):SetAllPoints()")
            .expect("the world frame loads");
        let mut script = script;
        script.resolve();
        script.mouse_move(300.0, 300.0);
        assert!(script.world_holds_mouse_focus(), "the pointer on the world");
        app.insert_non_send_resource(script);
        app
    }

    /// What a frame moved: the bits its Starts set, whether the word changed, whether the
    /// both-button run began, and the one-shot verbs called since the last frame, with amounts.
    #[derive(Resource, Default)]
    struct FrameEdges {
        word: u32,
        set: u32,
        changed: bool,
        steering: bool,
        steering_began: bool,
        fired: Vec<(String, f64)>,
    }

    fn observe_frame_edges(
        script: NonSend<UiScript>,
        state: Res<BindingsState>,
        mut edges: ResMut<FrameEdges>,
    ) {
        let word = state.control_word();
        edges.set = word & !edges.word;
        edges.changed = word != edges.word;
        edges.word = word;
        edges.steering_began = state.steering() && !edges.steering;
        edges.steering = state.steering();
        edges.fired = script
            .eval::<Vec<String>>(
                "local t = {} for n, v in pairs(SEEN) do t[#t + 1] = n .. '=' .. v end SEEN = {} \
                 return t",
            )
            .expect("the watch reads")
            .iter()
            .filter_map(|l| l.split_once('='))
            .map(|(n, v)| (n.to_string(), v.parse().expect("an amount")))
            .collect();
    }

    /// The amount the frame's calls of `verb` carried, 0.0 when none ran.
    fn amount(app: &App, verb: &str) -> f64 {
        app.world()
            .resource::<FrameEdges>()
            .fired
            .iter()
            .filter(|(n, _)| n == verb)
            .map(|(_, v)| v)
            .sum()
    }

    /// Whether the one-shot `verb` ran in the frame.
    fn fired(app: &App, verb: &str) -> bool {
        app.world()
            .resource::<FrameEdges>()
            .fired
            .iter()
            .any(|(n, _)| n == verb)
    }

    /// Whether the frame's Starts set `i`'s bit.
    fn just_pressed(app: &App, i: Input) -> bool {
        let mut probe = BindingsState::default();
        probe.held.push(i);
        app.world().resource::<FrameEdges>().set & probe.control_word() != 0
    }

    fn control_changed(app: &App) -> bool {
        app.world().resource::<FrameEdges>().changed
    }

    fn steering_began(app: &App) -> bool {
        app.world().resource::<FrameEdges>().steering_began
    }

    /// The frame's call apply after the pass, which this world has no appliers for but the
    /// binding state's: a call that waits (made with nothing lent, or behind one that cannot
    /// apply here) lands at the frame's end, its others dropped.
    fn apply_waiting_binding_calls(
        mut script: NonSendMut<UiScript>,
        mut state: ResMut<BindingsState>,
    ) {
        for call in script.take_script_calls() {
            if let benilla_ui::script::ScriptCall::Binding(input) = call {
                state.apply_script_input(input);
            }
        }
    }

    /// A counter a binding body left in the VM; `0` when the body never ran.
    fn lua_count(app: &App, global: &str) -> i64 {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<i64>(&format!("return {global} or 0"))
            .expect("eval")
    }

    /// A string a binding body left in the VM; `""` when it never ran.
    fn lua_str(app: &App, global: &str) -> String {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<String>(&format!(r#"return {global} or """#))
            .expect("eval")
    }

    fn with_addon(bindings: &str) -> UiScript {
        let mut script = core_script();
        script.register_addon_bindings(
            "ProbeAddon",
            &benilla_ui::bindings_xml::parse(bindings).expect("well-formed"),
        );
        script
    }

    /// A `runOnUp` body is one chunk run twice, `keystate` "down" then "up"; a plain one runs on
    /// the press alone. The core's and an addon's rows dispatch the same way.
    #[test]
    fn a_binding_fires_its_lua_and_runs_again_on_release_when_it_asked_to() {
        let script = with_addon(PROBE_BINDINGS);
        // A 1.12 `<Binding>` ships no default chord, so an addon binding starts unbound.
        script
            .run(r#"SetBinding("J", "PROBEHOLD"); SetBinding("G", "PROBEEDGE")"#)
            .expect("bind");
        let mut app = vm_harness(script);

        // Press: one run, `keystate == "down"`.
        press_key(&mut app, KeyCode::KeyJ);
        app.update();
        assert_eq!(
            lua_count(&app, "PROBE_DOWN"),
            1,
            "the press reaches the body"
        );
        assert_eq!(lua_str(&app, "PROBE_LAST"), "down");
        assert_eq!(
            lua_count(&app, "PROBE_UP"),
            0,
            "no release has happened yet"
        );

        // Release: the SAME body again, with `keystate == "up"`.
        release_key(&mut app, KeyCode::KeyJ);
        app.update();
        assert_eq!(lua_count(&app, "PROBE_UP"), 1);
        assert_eq!(lua_str(&app, "PROBE_LAST"), "up");
        assert_eq!(
            lua_count(&app, "PROBE_DOWN"),
            1,
            "the release runs the chunk with keystate=up, not the down half a second time"
        );

        // The one-shot binding (no `runOnUp`): press runs it, release does not.
        press_key(&mut app, KeyCode::KeyG);
        app.update();
        assert_eq!(lua_count(&app, "PROBE_EDGE"), 1);
        release_key(&mut app, KeyCode::KeyG);
        app.update();
        assert_eq!(
            lua_count(&app, "PROBE_EDGE"),
            1,
            "no runOnUp, no second run — an addon that toggled here would toggle back"
        );

        // The core's rows dispatch beside them.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert_eq!(lua_count(&app, "PROBE_DOWN"), 1, "W is nobody else's");

        // `keystate` does not outlive the call: the reference's command runner sets it to nil.
        assert_eq!(lua_str(&app, "tostring(keystate)"), "nil");
    }

    /// A focused EditBox swallows every key (the reference's handler returns 1 on every path),
    /// except that in alt-arrow mode (`ignoreArrows`, `SetAltArrowKeyMode`) with ALT up it returns
    /// 0 for the four arrows and their bindings run. The stock chat box ships the flag.
    #[test]
    fn a_flagged_editbox_lets_the_arrow_keys_through_to_their_bindings() {
        let mut app = harness();

        // Typing with no exemption: the arrow is swallowed, exactly like every other key.
        app.world_mut().resource_mut::<UiKeyboardCapture>().typing = true;
        press_key(&mut app, KeyCode::ArrowLeft);
        app.update();
        assert!(
            !state(&app).pressed(Input::TurnLeft),
            "an unflagged focused box eats the arrow"
        );
        release_key(&mut app, KeyCode::ArrowLeft);
        app.update();

        // Same key, same focus, exemption armed: the binding fires.
        app.world_mut()
            .resource_mut::<UiKeyboardCapture>()
            .arrows_fall_through = true;
        press_key(&mut app, KeyCode::ArrowLeft);
        app.update();
        assert!(
            state(&app).pressed(Input::TurnLeft),
            "a flagged box declines the arrow, so TURNLEFT runs"
        );

        // The exemption is four keys, not a hole in the typing gate: W is still swallowed.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "only the arrows are exempt — every other key a focused box still eats"
        );
    }

    /// A box taking focus releases nothing already held: the reference's focused box freezes the
    /// direction bits rather than clearing them (only the OS window deactivate clears them).
    #[test]
    fn a_held_latch_rides_out_a_box_taking_focus_and_still_releases() {
        let script = with_addon(PROBE_BINDINGS);
        script.run(r#"SetBinding("J", "PROBEHOLD")"#).expect("bind");
        let mut app = vm_harness(script);

        press_key(&mut app, KeyCode::KeyW);
        press_key(&mut app, KeyCode::KeyJ);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert_eq!(lua_count(&app, "PROBE_DOWN"), 1);

        // A box takes focus; both latches ride it out.
        app.world_mut().resource_mut::<UiKeyboardCapture>().typing = true;
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "holding W and opening the chat box keeps you running"
        );
        assert_eq!(
            lua_count(&app, "PROBE_UP"),
            0,
            "the focus edge is not a release — nothing has run the up half yet"
        );

        // The keys still stop when the player lets go, box focused or not.
        release_key(&mut app, KeyCode::KeyW);
        release_key(&mut app, KeyCode::KeyJ);
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "releasing W stops you, while typing exactly as otherwise"
        );
        assert_eq!(
            lua_count(&app, "PROBE_UP"),
            1,
            "the up half is delivered even while typing, like every other pressed binding's"
        );
    }

    /// A notch is a press and its release, so a `runOnUp` binding on the wheel runs both halves in
    /// one frame.
    #[test]
    fn a_wheel_notch_runs_both_halves_of_a_press_and_release_binding() {
        let mut script = with_addon(PROBE_BINDINGS);
        script.seed_binding_set(
            1,
            Some(vec![("MOUSEWHEELUP".to_string(), "PROBEHOLD".to_string())]),
        );
        script.load_binding_set(1);
        let mut app = vm_harness(script);

        wheel(&mut app, 1.0);
        app.update();
        assert_eq!(lua_count(&app, "PROBE_DOWN"), 1, "the notch's press half");
        assert_eq!(
            lua_count(&app, "PROBE_UP"),
            1,
            "…and its release half, in the same frame — a notch has no key left to lift"
        );
        assert_eq!(lua_str(&app, "PROBE_LAST"), "up");
        // Nothing is left latched: no key could end a wheel latch.
        assert!(app.world().resource::<BindingsState>().latched.is_empty());
    }

    /// Auto-repeat is classified off our pressed-key set, as the reference classifies it, not off
    /// the OS bit:
    /// 1. a repeat of a key we have down does not re-run its binding (a held SPACE jumps once);
    /// 2. a flagged repeat of a key we do not have down is a fresh press;
    /// 3. so after a window deactivate, the first repeat of a key still held re-latches, and
    ///    running resumes without lifting the key.
    #[test]
    fn a_repeat_is_a_key_we_already_have_down_so_a_held_key_resumes_after_an_alt_tab() {
        let mut app = harness();
        press_key(&mut app, KeyCode::Space);
        app.update();
        assert!(fired(&app, "JumpOrAscendStart"), "the first press jumps");

        // (1) Only the pressed-key set stops a jump per repeat.
        repeat_key(&mut app, KeyCode::Space);
        app.update();
        assert!(
            !fired(&app, "JumpOrAscendStart"),
            "a repeat of a key already down is not a press"
        );

        // Movement, so the resume below has something to observe.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));

        // (3) The window is deactivated: bevy empties the keyboard plane, which unlatches through
        // the stuck-latch sweep, whose up-half runs the Stop, and empties our pressed-key set.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release_all();
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "the deactivate releases the direction bits"
        );

        // (2) and (3): back in the window, still holding W. The OS calls this a repeat; we do not
        // have the key down, so it is a fresh press.
        repeat_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "the first repeat after re-activation re-latches"
        );
    }

    /// An addon's bindings that call the movement functions: a Start and a Stop alone.
    const MOVE_BINDINGS: &str = r#"<Bindings>
        <Binding name="PROBEGO">MoveForwardStart()</Binding>
        <Binding name="PROBESTOP">MoveForwardStop()</Binding>
    </Bindings>"#;

    /// `MoveForwardStart`/`Stop` set and clear the bit the W key's body does: a Start with no Stop
    /// keeps moving, a Stop clears it whoever set it, and outside a binding body the gate refuses
    /// the call.
    #[test]
    fn the_movement_functions_drive_the_held_state_as_the_key_does() {
        let script = with_addon(MOVE_BINDINGS);
        script
            .run(r#"SetBinding("K", "PROBEGO"); SetBinding("L", "PROBESTOP")"#)
            .expect("bind");
        let mut app = vm_harness(script);
        let tap = |app: &mut App, k: KeyCode| {
            press_key(app, k);
            app.update();
            release_key(app, k);
            app.update();
        };

        // The `runOnUp` pair: forward from the press frame, stopped on the release.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert!(just_pressed(&app, Input::MoveForward), "the press edge");
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "held across frames"
        );
        assert!(!just_pressed(&app, Input::MoveForward));
        release_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(!state(&app).pressed(Input::MoveForward));

        // A Start with no Stop keeps moving past its key's release; the Stop ends it.
        tap(&mut app, KeyCode::KeyK);
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "no Stop, still moving"
        );
        tap(&mut app, KeyCode::KeyL);
        assert!(!state(&app).pressed(Input::MoveForward));

        // W's release runs MOVEFORWARD's Stop, which clears a Lua Start too.
        tap(&mut app, KeyCode::KeyK);
        tap(&mut app, KeyCode::KeyW);
        assert!(!state(&app).pressed(Input::MoveForward));
        // And a Stop clears the bit under a held key, which stays stopped until pressed again.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        tap(&mut app, KeyCode::KeyL);
        assert!(!state(&app).pressed(Input::MoveForward));
        release_key(&mut app, KeyCode::KeyW);
        app.update();

        // Outside a binding body (a macro, `RunScript`, an addon's own code) nothing moves.
        app.world()
            .non_send_resource::<UiScript>()
            .run("MoveForwardStart() JumpOrAscendStart() ToggleAutoRun() RunBinding('MOVEFORWARD')")
            .expect("the calls answer");
        assert!(
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .take_script_calls()
                .is_empty(),
            "no call made: no jump, no autorun toggle"
        );
        app.update();
        assert!(!state(&app).pressed(Input::MoveForward));
        assert!(!state(&app).pressed(Input::Ascend));
    }

    /// The stock 3.3.5a `JUMP` and `SITORSTAND` on SPACE and X: the press starts its vertical half
    /// (SPACE with the jump beside it; X's stand toggle acts inside its call), holding changes
    /// nothing, and the release stops the half without a second jump; each bit change is a resync
    /// edge.
    #[test]
    fn space_and_x_hold_their_vertical_half_until_released() {
        let mut app = harness();
        for (key, half, one_shot) in [
            (KeyCode::Space, Input::Ascend, Some("JumpOrAscendStart")),
            (KeyCode::KeyX, Input::Descend, None),
        ] {
            let fired = |app: &App| one_shot.is_some_and(|i| fired(app, i));
            press_key(&mut app, key);
            app.update();
            assert!(state(&app).pressed(half), "{half:?} starts on the press");
            assert_eq!(
                fired(&app),
                one_shot.is_some(),
                "{one_shot:?} fires on the press"
            );
            assert!(control_changed(&app));
            app.update();
            assert!(state(&app).pressed(half), "held across frames");
            assert!(!fired(&app), "once per press");
            assert!(!control_changed(&app));
            release_key(&mut app, key);
            app.update();
            assert!(!state(&app).pressed(half), "{half:?} stops on the release");
            assert!(!fired(&app), "the release fires nothing");
            assert!(control_changed(&app));
        }
    }

    /// The ungated one-shots fire as the keys do: `CameraZoomIn(yards)` carries its amount to the
    /// zoom (1.0 when absent) and `ToggleSheath` fires; `SitStandOrDescendStart`'s stand toggle
    /// leaves no edge, as it acts inside its call.
    #[test]
    fn the_one_shot_functions_fire_their_inputs() {
        let mut app = harness();
        let run = |app: &mut App, lua: &str| {
            app.world()
                .non_send_resource::<UiScript>()
                .run(lua)
                .expect("the call answers");
            app.update();
        };
        run(&mut app, "CameraZoomIn(3)");
        assert!(fired(&app, "CameraZoomIn"));
        assert_eq!(amount(&app, "CameraZoomIn"), 3.0);
        run(&mut app, "CameraZoomOut()");
        assert_eq!(amount(&app, "CameraZoomOut"), 1.0);
        assert_eq!(amount(&app, "CameraZoomIn"), 0.0, "one frame only");
        run(&mut app, "ToggleSheath()");
        assert!(fired(&app, "ToggleSheath"));
    }

    /// Two keys on one command share its one bit: W and UP both run MOVEFORWARD's body, so the
    /// second Start is no new edge and either release's Stop clears the bit whoever set it.
    #[test]
    fn two_keys_on_one_command_share_its_bit_so_either_release_stops_it() {
        let mut app = harness();
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert!(just_pressed(&app, Input::MoveForward), "press edge");
        press_key(&mut app, KeyCode::ArrowUp);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert!(
            !just_pressed(&app, Input::MoveForward),
            "second key on an already-held command is no new edge"
        );
        release_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "W's Stop clears the bit though UP is still down"
        );
        release_key(&mut app, KeyCode::ArrowUp);
        app.update();
        assert!(!state(&app).pressed(Input::MoveForward));
        // A repeat press (held-key auto-repeat) neither re-runs nor re-edges.
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        repeat_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert!(!just_pressed(&app, Input::MoveForward));
    }

    /// The two-probe lookup: the exact chord, then one retry with the leftmost modifier dropped,
    /// never a third.
    #[test]
    fn a_press_probes_its_chord_then_its_modifier_reductions() {
        // Shift held, W pressed: `SHIFT-W` is unbound, so the reduction drops SHIFT and
        // MOVEFORWARD runs.
        let mut app = harness();
        press_key(&mut app, KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "an unbound SHIFT-W falls back to W, the modifier dropped"
        );
        // It releases on the base key with the modifier still down (the reference replays the
        // press-time chord at key-up).
        release_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(!state(&app).pressed(Input::MoveForward));
        // Bare Z is the sheath toggle, ALT-Z is TOGGLEUI: the exact probe runs first, so a
        // reduction never overrides a real entry.
        let mut app = harness();
        press_key(&mut app, KeyCode::KeyZ);
        app.update();
        assert!(fired(&app, "ToggleSheath"));
        assert_eq!(lua_count(&app, "UITOGGLES"), 0);
        release_key(&mut app, KeyCode::KeyZ);
        press_key(&mut app, KeyCode::AltLeft);
        press_key(&mut app, KeyCode::KeyZ);
        app.update();
        assert_eq!(
            lua_count(&app, "UITOGGLES"),
            1,
            "ALT-Z is TOGGLEUI: the exact chord probes first"
        );
        assert!(!fired(&app, "ToggleSheath"));
        // CTRL-ALT-Z reduces to `CTRL-Z`, unbound, then `ALT-Z` (`0x5622e0`).
        release_key(&mut app, KeyCode::KeyZ);
        press_key(&mut app, KeyCode::ControlLeft);
        press_key(&mut app, KeyCode::KeyZ);
        app.update();
        assert!(
            lua_count(&app, "UITOGGLES") == 2 && !fired(&app, "ToggleSheath"),
            "ALT-CTRL-Z runs on through CTRL-Z to ALT-Z, short of the bare Z"
        );
        // TAB and SHIFT-TAB are both bound, so each resolves exactly.
        let mut app = harness();
        press_key(&mut app, KeyCode::Tab);
        app.update();
        assert_eq!(lua_count(&app, "TABS"), 1);
        release_key(&mut app, KeyCode::Tab);
        press_key(&mut app, KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::Tab);
        app.update();
        assert_eq!(lua_count(&app, "STABS"), 1);
        assert_eq!(lua_count(&app, "TABS"), 1);
        // The Super deviation: a Super-held press runs no binding, not even its bare key's.
        let mut app = harness();
        press_key(&mut app, KeyCode::SuperLeft);
        press_key(&mut app, KeyCode::KeyZ);
        app.update();
        assert!(!fired(&app, "ToggleSheath"));
    }

    /// What the layout names `k`, as `layout::record_layout_names` records it from the key's own
    /// OS message, ahead of the press.
    fn layout_key(app: &mut App, k: KeyCode, name: char) {
        app.world_mut()
            .resource_mut::<LayoutNames>()
            .set(k, Some(layout::LayoutName::Char(name)));
    }

    /// A press with the logical key the OS reports, modifiers applied.
    fn type_key(app: &mut App, k: KeyCode, logical: &str) {
        app.world_mut().write_message(KeyboardInput {
            key_code: k,
            logical_key: Key::Character(logical.into()),
            state: bevy::input::ButtonState::Pressed,
            text: Some(logical.into()),
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
    }

    /// 1.12 binds a key by what its layout names it: on AZERTY the key where a US W sits is
    /// `VK_Z` and runs `Z`'s binding, and `W`'s moves to the key labelled W. Shift is a prefix,
    /// never part of the name.
    #[test]
    fn a_key_runs_the_binding_of_what_its_layout_names_it() {
        let script = core_script();
        script
            .run(
                r#"SetBinding("SHIFT-Z", "TOGGLEUI"); SetBinding("SHIFT-1", "TARGETPREVIOUSENEMY");
                SetBinding("SHIFT-;", "TARGETNEARESTENEMY")"#,
            )
            .expect("bind");
        let mut app = vm_harness(script);
        layout_key(&mut app, KeyCode::KeyW, 'Z');
        layout_key(&mut app, KeyCode::KeyZ, 'W');
        type_key(&mut app, KeyCode::KeyW, "z");
        app.update();
        assert!(fired(&app, "ToggleSheath"), "the key labelled Z is Z");
        assert!(!state(&app).pressed(Input::MoveForward));
        release_key(&mut app, KeyCode::KeyW);
        type_key(&mut app, KeyCode::KeyZ, "w");
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "the key labelled W is W"
        );
        release_key(&mut app, KeyCode::KeyZ);
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "its release ends it"
        );
        // Shift makes the character `Z`, and the chord `SHIFT-Z`.
        press_key(&mut app, KeyCode::ShiftLeft);
        type_key(&mut app, KeyCode::KeyW, "Z");
        app.update();
        assert_eq!(lua_count(&app, "UITOGGLES"), 1, "SHIFT-Z");
        release_key(&mut app, KeyCode::KeyW);
        // Shift+1 makes `!` on a US layout, and is `SHIFT-1`.
        type_key(&mut app, KeyCode::Digit1, "!");
        app.update();
        assert_eq!(lua_count(&app, "STABS"), 1, "SHIFT-1, never SHIFT-!");
        release_key(&mut app, KeyCode::Digit1);
        // And Shift+; makes `:`, and is `SHIFT-;`.
        type_key(&mut app, KeyCode::Semicolon, ":");
        app.update();
        assert_eq!(lua_count(&app, "TABS"), 1, "SHIFT-;, never SHIFT-:");
    }

    /// A key's name follows a layout switch while running: its next press is named under the
    /// layout it was typed in.
    #[test]
    fn a_layout_switch_renames_a_key_at_its_next_press() {
        let mut app = harness();
        layout_key(&mut app, KeyCode::KeyW, 'Z');
        type_key(&mut app, KeyCode::KeyW, "z");
        app.update();
        assert!(fired(&app, "ToggleSheath"));
        release_key(&mut app, KeyCode::KeyW);
        app.update();
        // Back on a US layout, the key's next message reports `w`.
        layout_key(&mut app, KeyCode::KeyW, 'W');
        type_key(&mut app, KeyCode::KeyW, "w");
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        assert!(!fired(&app, "ToggleSheath"));
    }

    /// The dev plane spends the keyboard's fallback probe and nothing else, asserted on
    /// [`BindingDispatch::resolve`] itself.
    #[test]
    fn the_dev_plane_keeps_its_letters_without_stealing_bound_chords() {
        let mut app = harness();
        app.update();
        let mut dispatch = app
            .world_mut()
            .remove_resource::<BindingDispatch>()
            .expect("synced");
        dispatch.refresh(app.world().non_send_resource::<UiScript>());
        let plane_p = Chord::parse("CTRL-SHIFT-P").expect("parses");
        // Ctrl+Shift+P is the perf HUD's; off the plane it falls back onto SHIFT-P...
        assert_eq!(
            dispatch.resolve(plane_p, false),
            Some("TOGGLECHARACTER3"),
            "without the plane rule the retry does reach SHIFT-P — this is what is being blocked"
        );
        // ...so on the plane the retry is suppressed.
        assert_eq!(dispatch.resolve(plane_p, true), None);
        // Only the fallback is suppressed: an exact CTRL-SHIFT- entry, as a player would bind,
        // still resolves.
        dispatch.map.insert(plane_p, "TOGGLECHARACTER3".into());
        assert_eq!(
            dispatch.resolve(plane_p, true),
            Some("TOGGLECHARACTER3"),
            "the plane spends the retry, never the exact probe"
        );
        let shift_p = Chord::parse("SHIFT-P").expect("parses");
        assert_eq!(dispatch.resolve(shift_p, false), Some("TOGGLECHARACTER3"));
    }

    /// The pet bar routes on the CTRL digits and the number row is untouched: the two share base
    /// keys, kept apart only by the exact-modifier probe. CTRL-0 is slot 10.
    #[test]
    fn the_pet_lane_dispatches_on_the_ctrl_digits() {
        let mut app = harness();
        press_key(&mut app, KeyCode::ControlLeft);
        press_key(&mut app, KeyCode::Digit1);
        app.update();
        assert_eq!(lua_str(&app, "PET1"), "down");
        assert_eq!(
            lua_str(&app, "AB1"),
            "",
            "the modifier decides: CTRL-1 is not the number row's"
        );
        // The release runs the up half with Ctrl still held.
        release_key(&mut app, KeyCode::Digit1);
        app.update();
        assert_eq!(lua_str(&app, "PET1"), "up");
        press_key(&mut app, KeyCode::Digit0);
        app.update();
        assert_eq!(lua_str(&app, "PET10"), "down", "CTRL-0 is slot 10");
        // Bare 1 is still the action bar's.
        let mut app = harness();
        press_key(&mut app, KeyCode::Digit1);
        app.update();
        assert_eq!(lua_str(&app, "AB1"), "down");
        assert_eq!(lua_str(&app, "PET1"), "");
    }

    /// Each key message carries the modifier word as the messages before it in the pass left it
    /// (key down sets its bit at `0x47f9da`, key up clears it at `0x47fa2c`, the event takes it at
    /// `0x47f9eb`): Ctrl down, 1 down, Ctrl up in one pass is `CTRL-1`, and Ctrl up after a 1 down
    /// that came first leaves it the bare `1`.
    #[test]
    fn a_key_binds_with_the_modifiers_its_own_message_carries() {
        let mut app = harness();
        press_key(&mut app, KeyCode::ControlLeft);
        press_key(&mut app, KeyCode::Digit1);
        release_key(&mut app, KeyCode::ControlLeft);
        app.update();
        assert_eq!(lua_str(&app, "PET1"), "down", "Ctrl was down at the 1");
        assert_eq!(lua_str(&app, "AB1"), "");
        let mut app = harness();
        press_key(&mut app, KeyCode::Digit1);
        press_key(&mut app, KeyCode::ControlLeft);
        app.update();
        assert_eq!(lua_str(&app, "AB1"), "down", "Ctrl came after the 1");
        assert_eq!(lua_str(&app, "PET1"), "");
    }

    /// The typing gate blocks new presses and releases nothing already held: holding W and
    /// pressing ENTER keeps you running.
    #[test]
    fn the_typing_gate_blocks_new_input_but_a_held_binding_keeps_running() {
        let mut app = harness();
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));
        // A box takes focus. You keep running, and new presses type instead of binding.
        app.world_mut().resource_mut::<UiKeyboardCapture>().typing = true;
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "the capture edge is not a release — holding W keeps you running while you type"
        );
        press_key(&mut app, KeyCode::KeyX);
        app.update();
        assert!(
            !state(&app).pressed(Input::Descend),
            "typed keys are not bindings"
        );
        // Letting go still stops you, box focused or not.
        release_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(
            !state(&app).pressed(Input::MoveForward),
            "the release is delivered regardless of focus"
        );
        // Focus drops; keys work again.
        release_key(&mut app, KeyCode::KeyX);
        app.world_mut().resource_mut::<UiKeyboardCapture>().typing = false;
        app.update();
        press_key(&mut app, KeyCode::KeyX);
        app.update();
        assert!(state(&app).pressed(Input::Descend));
    }

    /// A shown keyboard frame eating the key that closes it costs that key its binding and
    /// nothing else. `WorldMapFrame` is a keyboard-enabled fullscreen frame whose `OnKeyDown`
    /// runs `RunBinding("TOGGLEWORLDMAP")` itself (`WorldMapFrame.xml:629`), so it eats every key.
    #[test]
    fn a_keyboard_frame_eating_its_own_toggle_key_does_not_stop_a_held_run() {
        let mut app = harness();
        with_window(&mut app);
        press_key(&mut app, KeyCode::KeyW);
        app.update();
        assert!(state(&app).pressed(Input::MoveForward));

        eater(&mut app, true);
        press_key(&mut app, KeyCode::KeyM);
        app.update();
        assert!(
            state(&app).pressed(Input::MoveForward),
            "the frame ate the toggle key; you are still running"
        );

        // The eaten key loses its binding...
        release_key(&mut app, KeyCode::KeyM);
        app.update();
        press_key(&mut app, KeyCode::KeyX);
        app.update();
        assert!(
            !state(&app).pressed(Input::Descend),
            "the frame ate this key: its binding must not also fire"
        );

        // ...and a key no frame takes keeps its own.
        release_key(&mut app, KeyCode::KeyX);
        app.update();
        eater(&mut app, false);
        press_key(&mut app, KeyCode::KeyX);
        app.update();
        assert!(
            state(&app).pressed(Input::Descend),
            "consumption is the key message's own answer"
        );
        assert!(
            state(&app).pressed(Input::MoveForward),
            "and W has been held throughout"
        );
    }

    /// `0x4f6b15`, `0x4f6bad`: a modifier the world frame takes raises `MODIFIER_STATE_CHANGED` by
    /// its side and 1, then 0 at its release; one a keyboard frame or a focused box took raises
    /// neither, its release after the box let go included (`0x494490`).
    #[test]
    fn a_modifier_the_world_frame_takes_is_told_to_the_ui() {
        let mut app = harness();
        with_window(&mut app);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "MODS = {} local f = CreateFrame('Frame') \
                 f:RegisterEvent('MODIFIER_STATE_CHANGED') \
                 f:SetScript('OnEvent', function(_, _, key, down) \
                   MODS[#MODS + 1] = key .. ' ' .. down .. ' ' .. tostring(IsModifierKeyDown()) \
                 end)",
            )
            .expect("the watch loads");
        let told = |app: &App| {
            app.world()
                .non_send_resource::<UiScript>()
                .eval::<Vec<String>>("local t = MODS MODS = {} return t")
                .expect("the watch reads")
        };
        press_key(&mut app, KeyCode::ShiftLeft);
        repeat_key(&mut app, KeyCode::ShiftLeft);
        release_key(&mut app, KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::AltRight);
        app.update();
        assert_eq!(
            told(&app),
            ["LSHIFT 1 1", "LSHIFT 0 nil", "RALT 1 1"],
            "no repeat"
        );
        release_key(&mut app, KeyCode::AltRight);
        app.update();
        assert_eq!(told(&app), ["RALT 0 nil"]);
        eater(&mut app, true);
        press_key(&mut app, KeyCode::ControlLeft);
        app.update();
        eater(&mut app, false);
        release_key(&mut app, KeyCode::ControlLeft);
        app.update();
        assert!(told(&app).is_empty(), "the frame had the press");
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("BOX = CreateFrame('EditBox') BOX:SetFocus()")
            .expect("the box loads");
        press_key(&mut app, KeyCode::ShiftRight);
        app.update();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("BOX:ClearFocus()")
            .expect("the box lets go");
        release_key(&mut app, KeyCode::ShiftRight);
        app.update();
        assert!(told(&app).is_empty(), "the box had the press");
    }

    /// Whether a frame took a key is each key message's own answer (`0x4943c0`), so only a press
    /// no frame took reaches its binding (`0x4f6aeb` -> `0x4f6b56`): a frame that eats X and hides
    /// itself in its `OnKeyDown` leaves the next X of the same pass to its binding.
    #[test]
    fn a_key_a_frame_ate_earlier_in_the_pass_still_binds_when_no_frame_takes_it() {
        let mut app = harness();
        with_window(&mut app);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "local f = CreateFrame('Frame', 'HIDER') f:EnableKeyboard(true) \
                 f:SetScript('OnKeyDown', function(self) self:Hide() end) f:Show()",
            )
            .expect("the frame loads");
        app.update();
        press_key(&mut app, KeyCode::KeyX);
        release_key(&mut app, KeyCode::KeyX);
        press_key(&mut app, KeyCode::KeyX);
        app.update();
        assert!(
            state(&app).pressed(Input::Descend),
            "the second X reached its binding"
        );
    }

    #[test]
    fn mouse_buttons_bind_only_over_the_world_and_the_wheel_respects_the_dev_overlay() {
        let mut app = harness();
        // BUTTON4 (winit Back, the rear thumb button) is TOGGLEAUTORUN's second default.
        mouse(&mut app, MouseButton::Back, ButtonState::Pressed);
        app.update();
        assert!(fired(&app, "ToggleAutoRun"));
        // Over a UI frame the press belongs to the frame.
        mouse(&mut app, MouseButton::Back, ButtonState::Released);
        app.update();
        {
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            script
                .run("CreateFrame('Button', 'PROBEBOX'):SetAllPoints(WorldFrame)")
                .expect("the frame loads");
            script.resolve();
            script.mouse_move(301.0, 300.0);
        }
        mouse(&mut app, MouseButton::Back, ButtonState::Pressed);
        app.update();
        assert!(!fired(&app, "ToggleAutoRun"));
        // MOVEANDSTEER (BUTTON3): its body holds both mouse bits, the both-button run, until the
        // release's Stops.
        let mut app = harness();
        mouse(&mut app, MouseButton::Middle, ButtonState::Pressed);
        app.update();
        assert!(state(&app).steering() && steering_began(&app));
        app.update();
        assert!(state(&app).steering() && !steering_began(&app));
        mouse(&mut app, MouseButton::Middle, ButtonState::Released);
        app.update();
        assert!(!state(&app).steering());
        // The wheel: each notch runs CAMERAZOOMIN's `CameraZoomIn(1.0)`; over the dev overlay it is
        // the overlay's.
        let mut app = harness();
        wheel(&mut app, 2.0);
        app.update();
        assert!(fired(&app, "CameraZoomIn"));
        assert_eq!(amount(&app, "CameraZoomIn"), 2.0, "two notches");
        app.insert_resource(EguiPointerOver(true));
        wheel(&mut app, 2.0);
        app.update();
        assert!(!fired(&app, "CameraZoomIn"));
    }

    /// [`harness`] with its world frame over the whole window, the pointer at its centre, and `lua`
    /// run over it.
    fn wheel_harness(lua: &str) -> App {
        let mut script = core_script();
        script.set_screen_size(1024.0, 768.0);
        let mut app = vm_harness(script);
        let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
        script
            .run(
                "WHEEL = 0 \
                 function box(name, parent) \
                   local f = CreateFrame('Frame', name, parent) f:SetWidth(200) f:SetHeight(200) \
                   f:SetPoint('CENTER', WorldFrame, 'CENTER') f:EnableMouse(true) return f \
                 end \
                 function count(self, delta) WHEEL = WHEEL + delta end",
            )
            .expect("the helpers load");
        script.run(lua).expect("the frames load");
        script.resolve();
        let mut window = Window {
            resolution: bevy::window::WindowResolution::new(1024, 768),
            ..default()
        };
        window.set_cursor_position(Some(Vec2::new(512.0, 384.0)));
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
        app
    }

    /// One notch of `y` lines: what `CameraZoomIn` and the frames' `OnMouseWheel` summed.
    fn zoom_and_wheel(app: &mut App, y: f32) -> (f64, f64) {
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("WHEEL = 0")
            .expect("the count clears");
        wheel(app, y);
        app.update();
        let scrolled = app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<f64>("return WHEEL")
            .expect("the count reads");
        (amount(app, "CameraZoomIn"), scrolled)
    }

    /// A frame with no `OnMouseWheel` does not take the notch (`0x48fdb0`), whether it is in the
    /// wheel list or not, so it goes on (`0x494940`) to the world frame, whose handler runs the
    /// binding (`0x4f5cce`).
    #[test]
    fn a_notch_over_a_frame_with_no_wheel_script_zooms() {
        for lua in ["box('A')", "box('A'):EnableMouseWheel(true)"] {
            let mut app = wheel_harness(lua);
            assert_eq!(zoom_and_wheel(&mut app, 2.0), (2.0, 0.0), "{lua}");
            assert!(
                app.world().resource::<PlayerUiHover>().0.is_some(),
                "the pointer is over the frame"
            );
        }
    }

    /// A frame whose `OnMouseWheel` ran takes the notch (`0x48fdda`), under a scriptless frame too,
    /// and no binding runs.
    #[test]
    fn a_notch_a_frames_wheel_script_takes_does_not_zoom() {
        for lua in [
            "local a = box('A') a:EnableMouseWheel(true) a:SetScript('OnMouseWheel', count)",
            "local a = box('A') a:EnableMouseWheel(true) a:SetScript('OnMouseWheel', count) \
             local b = box('B') b:SetFrameStrata('HIGH') b:EnableMouseWheel(true)",
        ] {
            let mut app = wheel_harness(lua);
            assert_eq!(zoom_and_wheel(&mut app, 1.0), (0.0, 1.0), "{lua}");
        }
    }

    /// An `OnMouseWheel` on the world frame takes the notch and no binding runs (`0x4f5c92`).
    #[test]
    fn a_wheel_script_on_the_world_frame_takes_the_notch_from_the_binding() {
        let mut app = wheel_harness("WorldFrame:SetScript('OnMouseWheel', count)");
        assert_eq!(zoom_and_wheel(&mut app, 1.0), (0.0, 1.0));
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("WorldFrame:SetScript('OnMouseWheel', nil)")
            .expect("the script clears");
        assert_eq!(zoom_and_wheel(&mut app, 1.0), (1.0, 0.0));
    }

    /// With no pointer on the window the notch is the world's only where the world frame holds the
    /// last mouse event's point (`0x494939`), so a hidden one gets none.
    #[test]
    fn a_notch_with_no_pointer_zooms_only_where_the_world_frame_is() {
        let mut app = harness();
        for (lua, want) in [
            ("", 1.0),
            ("WorldFrame:Hide()", 0.0),
            ("WorldFrame:Show()", 1.0),
        ] {
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            script.run(lua).expect("the chunk runs");
            script.resolve();
            assert_eq!(zoom_and_wheel(&mut app, 1.0), (want, 0.0), "{lua}");
        }
    }

    /// Each notch of one message is a walk of its own: the first hides its frame, and the second
    /// goes to the world.
    #[test]
    fn each_notch_of_a_message_walks_the_frames_anew() {
        let mut app = wheel_harness(
            "local a = box('A') a:EnableMouseWheel(true) \
             a:SetScript('OnMouseWheel', function(self, delta) count(self, delta) self:Hide() end)",
        );
        assert_eq!(zoom_and_wheel(&mut app, 2.0), (1.0, 1.0));
    }

    /// A trackpad's fractional lines carry to whole notches, each one `CameraZoomIn(1.0)`, and a
    /// reversal drops the carried fraction.
    #[test]
    fn fractional_wheel_lines_dispatch_per_whole_notch() {
        let mut app = harness();
        for want in [0.0, 0.0, 1.0] {
            wheel(&mut app, 0.4);
            app.update();
            assert_eq!(
                amount(&app, "CameraZoomIn"),
                want,
                "0.4 lines a frame: the third completes the notch"
            );
        }
        wheel(&mut app, -1.0);
        app.update();
        assert_eq!(amount(&app, "CameraZoomOut"), 1.0);
        assert_eq!(amount(&app, "CameraZoomIn"), 0.0);
    }

    /// The window deactivate clears the direction bits a Lua Start set and keeps the mouse pair and
    /// the ascend bit (`and [esi+4],0xfffff00f` at `0x5fc970`, bits `0x10`-`0x800` only).
    #[test]
    fn focus_loss_clears_the_direction_bits_and_keeps_the_mouse_pair() {
        let mut app = harness();
        app.add_message::<bevy::input::keyboard::KeyboardFocusLost>();
        let script_starts = |app: &mut App| {
            app.world()
                .non_send_resource::<UiScript>()
                .execute_binding("MOVEANDSTEER", true)
                .expect("runs");
            app.world()
                .non_send_resource::<UiScript>()
                .execute_binding("MOVEFORWARD", true)
                .expect("runs");
            app.world()
                .non_send_resource::<UiScript>()
                .execute_binding("JUMP", true)
                .expect("runs");
            app.update();
        };
        script_starts(&mut app);
        assert!(state(&app).steering() && state(&app).pressed(Input::MoveForward));
        assert!(state(&app).pressed(Input::Ascend));
        app.world_mut()
            .write_message(bevy::input::keyboard::KeyboardFocusLost);
        app.update();
        assert!(!state(&app).pressed(Input::MoveForward));
        assert!(state(&app).steering(), "the deactivate masks 0xfffff00f");
        assert!(
            state(&app).pressed(Input::Ascend),
            "the ascend bit is 0x2000"
        );
    }

    /// B opens the backpack and SHIFT-B opens every bag, end to end: a real key event, the
    /// install's defaults, the stock binding body and the stock Lua. The windows are the stock
    /// `ContainerFrame1..12`, recycled across containers, so the test asks `IsBagOpen(id)`; the
    /// interface loads through [`crate::ui_host::script::load_default_ui`], so it needs client
    /// data.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn b_opens_the_backpack_and_shift_b_opens_every_bag() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut script = UiScript::new().expect("VM");
        script.set_default_bindings(crate::ui_host::script::default_bindings());
        script.load_binding_set(1);
        script.set_screen_size(1024.0, 768.0);
        // A player exists by the time the in-game UI loads, and the stock macro window formats
        // `UnitName("player")` into its character tab in OnLoad.
        script.set_unit(
            "player",
            Some(benilla_ui::script::UnitState {
                exists: true,
                name: Some("Probefour".into()),
                level: 60,
                ..Default::default()
            }),
        );
        let failures = crate::ui_host::script::load_default_ui(&script);
        assert!(
            failures.is_empty(),
            "default UI failed to load: {failures:?}"
        );
        script.set_money(0);
        // The backpack plus one bag in slot 2, fed before any key: stock `OpenBag` builds a
        // window only for a container with `size > 0`.
        script.set_container(
            0,
            Some(benilla_ui::script::ContainerState {
                bag_family: 0,
                name: Some("Backpack".into()),
                num_slots: 16,
                slots: std::collections::HashMap::new(),
            }),
        );
        script.set_container(
            2,
            Some(benilla_ui::script::ContainerState {
                bag_family: 0,
                name: Some("Small Pouch".into()),
                num_slots: 6,
                slots: std::collections::HashMap::new(),
            }),
        );
        let mut app = vm_harness(script);
        // `IsBagOpen(id)` scans `ContainerFrame1..12`: which window a bag lands in varies.
        let open = |app: &App, id: i64| {
            app.world()
                .non_send_resource::<UiScript>()
                .eval::<bool>(&format!("return IsBagOpen({id}) ~= nil"))
                .expect("eval")
        };

        // B, TOGGLEBACKPACK's default: the backpack and nothing else.
        press_key(&mut app, KeyCode::KeyB);
        app.update();
        release_key(&mut app, KeyCode::KeyB);
        app.update();
        assert!(open(&app, 0), "B opens the backpack");
        assert!(
            !open(&app, 2),
            "B does NOT open the equipped bag — TOGGLEBACKPACK opens the backpack alone"
        );

        // B again: bag 0 is open, so this is the close arm.
        press_key(&mut app, KeyCode::KeyB);
        app.update();
        release_key(&mut app, KeyCode::KeyB);
        app.update();
        assert!(!open(&app, 0), "B again shuts it");

        // SHIFT-B, OPENALLBAGS' default: a different command with a different body.
        press_key(&mut app, KeyCode::ShiftLeft);
        press_key(&mut app, KeyCode::KeyB);
        app.update();
        release_key(&mut app, KeyCode::KeyB);
        app.update();
        assert!(open(&app, 0) && open(&app, 2), "SHIFT-B opens every bag");

        // SHIFT-B again closes them all.
        press_key(&mut app, KeyCode::KeyB);
        app.update();
        release_key(&mut app, KeyCode::KeyB);
        release_key(&mut app, KeyCode::ShiftLeft);
        app.update();
        assert!(
            !open(&app, 0) && !open(&app, 2),
            "SHIFT-B again shuts them all"
        );
    }

    /// No production source in the bindings code carries a stock body: every command's Lua is the
    /// file's own, read off the chain at load. Each string literal outside the test modules, its
    /// whitespace collapsed, is held against every stock body's.
    #[test]
    fn no_stock_binding_body_is_retyped_in_the_tree() {
        benilla_formats::wow_data_or_skip!();
        let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let stock =
            crate::ui_host::script::stock_bindings_file().expect("the install's Bindings.xml");
        let bodies: Vec<String> = benilla_ui::bindings_xml::parse(&stock)
            .expect("parses")
            .iter()
            .map(|b| collapse(&b.body))
            .collect();
        assert!(bodies.len() > 200);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = vec![
            root.join("benilla-app/src/runtime/bindings.rs"),
            root.join("benilla-ui/src/script/keybind.rs"),
            root.join("benilla-ui/src/bindings_xml.rs"),
        ];
        for e in std::fs::read_dir(root.join("benilla-app/src/runtime/bindings")).unwrap() {
            files.push(e.unwrap().path());
        }
        assert!(
            !root
                .join("benilla-app/src/runtime/bindings/commands.rs")
                .exists(),
            "the retyped registry is gone"
        );
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let production = text.split("#[cfg(test)]").next().unwrap_or_default();
            for literal in string_literals(production) {
                let literal = collapse(&literal);
                if literal.is_empty() {
                    continue;
                }
                for body in &bodies {
                    assert!(
                        !literal.contains(body.as_str()),
                        "{} carries the stock body {body:?}",
                        path.display()
                    );
                }
            }
        }
    }

    /// The contents of every `"…"` and `r#"…"#` literal in Rust source, escapes left as written.
    fn string_literals(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let b = src.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
                i = src[i..].find('\n').map_or(b.len(), |n| i + n);
                continue;
            }
            if b[i] == b'\'' {
                // A char literal or a lifetime: skip `'x'` and `'\x'` so a quote char is no string.
                if b.get(i + 2) == Some(&b'\'') {
                    i += 3;
                    continue;
                }
                if b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'') {
                    i += 4;
                    continue;
                }
                i += 1;
                continue;
            }
            if b[i] == b'r' && (b.get(i + 1) == Some(&b'#') || b.get(i + 1) == Some(&b'"')) {
                let hashes = src[i + 1..].bytes().take_while(|&c| c == b'#').count();
                if b.get(i + 1 + hashes) == Some(&b'"') {
                    let start = i + 2 + hashes;
                    let close = format!("\"{}", "#".repeat(hashes));
                    let end = src[start..].find(&close).map_or(b.len(), |n| start + n);
                    out.push(src[start..end].to_string());
                    i = end + close.len();
                    continue;
                }
            }
            if b[i] == b'"' {
                let start = i + 1;
                let mut j = start;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                out.push(src[start..j.min(b.len())].to_string());
                i = j + 1;
                continue;
            }
            i += 1;
        }
        out
    }

    /// The literal scanner finds what it must, so the check above cannot pass by seeing nothing.
    #[test]
    fn the_literal_scanner_reads_both_kinds_of_string() {
        let found = string_literals(
            "let a = \"x\\\"y\"; // \"comment\"\nlet c = '\"'; let b = r#\"ToggleBackpack();\"#;",
        );
        assert_eq!(found, ["x\\\"y", "ToggleBackpack();"]);
    }

    /// The shutdown's binding save writes nothing while a slot is still owed (`0x55f3d0`,
    /// `jne 0x55f425`), even with a set marked dirty; once both slots are in, the marked save writes.
    #[test]
    fn the_binding_save_writes_nothing_while_a_slot_is_owed() {
        use crate::runtime::account_data::store::{BINDINGS_ACCOUNT, BINDINGS_CHARACTER};
        use crate::runtime::account_data::AccountData;
        let tmp = std::env::temp_dir().join(format!("benilla-bindsave-{}", std::process::id()));
        std::fs::remove_dir_all(&tmp).ok();
        let (account_dir, character_dir) = (tmp.join("ACC"), tmp.join("ACC/Realm/Probeone"));
        let mut data = AccountData::default();
        data.initialize(true, Some(account_dir.clone()));
        data.initialize(false, Some(character_dir.clone()));
        data.on_times(
            &benilla_protocol::messages::AccountDataTimes {
                server_time: 1,
                flag: 1,
                mask: 0xff,
                times: [Some(0); 8],
            },
            &|_: &crate::runtime::account_data::SlotDef| false,
        );
        let mut world = World::new();
        world.insert_resource(crate::runtime::cvars::Cvars::default());
        world.insert_resource(data);
        world.insert_resource(BindingSlotsOwed(0b10));
        let mut script = UiScript::new().unwrap();
        script.set_default_bindings(Vec::new());
        slot_loaded(&mut world, &mut script, BINDINGS_ACCOUNT, b"");
        script
            .run(r#"SetBinding("F", "JUMP") SaveBindings(1)"#)
            .unwrap();
        assert_ne!(
            script.binding_sets_dirty() & 0b110,
            0,
            "the save marked a set"
        );
        world.insert_non_send_resource(script);
        let written = |dir: &std::path::Path| dir.join("bindings-cache.wtf").exists();

        save_to_account_data(&mut world);
        assert!(
            !written(&account_dir) && !written(&character_dir),
            "a slot is owed"
        );

        let mut script = world.remove_non_send_resource::<UiScript>().unwrap();
        slot_loaded(&mut world, &mut script, BINDINGS_CHARACTER, b"");
        script
            .run(r#"SetBinding("G", "JUMP") SaveBindings(1)"#)
            .unwrap();
        world.insert_non_send_resource(script);
        save_to_account_data(&mut world);
        assert!(written(&account_dir), "both slots in: the save writes");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// `0x564310` -> `0x562d60`: activating the live binding set once both slots are in fires
    /// `UPDATE_BINDINGS`, so action-bar hotkeys repaint when slot 3 lands after FrameXML loaded.
    #[test]
    fn deferred_binding_slots_fire_update_bindings_once_both_land() {
        use crate::runtime::account_data::store::{BINDINGS_ACCOUNT, BINDINGS_CHARACTER};
        let mut world = World::new();
        world.insert_resource(BindingSlotsOwed(0b11));
        let mut script = UiScript::new().unwrap();
        script.set_default_bindings(Vec::new());
        script
            .run(
                r#"
                fired = 0
                local f = CreateFrame("Frame")
                f:RegisterEvent("UPDATE_BINDINGS")
                f:SetScript("OnEvent", function()
                    fired = fired + 1
                    seen_key = GetBindingKey("ACTIONBUTTON1")
                end)
                "#,
            )
            .unwrap();

        slot_loaded(
            &mut world,
            &mut script,
            BINDINGS_ACCOUNT,
            b"bind Q ACTIONBUTTON1\n",
        );
        assert_eq!(
            script.eval::<i64>("return fired").unwrap(),
            0,
            "still waiting on the character slot"
        );

        slot_loaded(&mut world, &mut script, BINDINGS_CHARACTER, b"");
        assert_eq!(
            script.eval::<i64>("return fired").unwrap(),
            1,
            "both slots in: UPDATE_BINDINGS fires"
        );
        assert_eq!(
            script.eval::<String>("return seen_key").unwrap(),
            "Q",
            "the live set is active when UPDATE_BINDINGS runs"
        );
    }

    /// Three bindings that log their runs in the order they ran.
    const ORDER_BINDINGS: &str = r#"<Bindings>
        <Binding name="LOGKEY" header="PROBE">ORDER = (ORDER or "") .. "k"</Binding>
        <Binding name="LOGBUTTON">ORDER = (ORDER or "") .. "b"</Binding>
        <Binding name="LOGWHEEL">ORDER = (ORDER or "") .. "w"</Binding>
    </Bindings>"#;

    /// The input pass takes one message per call, the next only once the last one's dispatch has
    /// returned (`0x869e00`, pumping at `0x869f3f`-`0x869fb6`), so a button edge and a wheel message
    /// run their bindings in the window's order with the keys: a wheel, a button, then a key, posted
    /// in that order, run in that order.
    #[test]
    fn button_and_wheel_bindings_run_in_the_windows_order_with_the_keys() {
        use bevy::window::WindowEvent;
        let mut script = with_addon(ORDER_BINDINGS);
        script.seed_binding_set(
            1,
            Some(vec![
                ("J".to_string(), "LOGKEY".to_string()),
                ("BUTTON2".to_string(), "LOGBUTTON".to_string()),
                ("MOUSEWHEELUP".to_string(), "LOGWHEEL".to_string()),
            ]),
        );
        script.load_binding_set(1);
        let mut app = vm_harness(script);
        app.add_message::<WindowEvent>();
        let notch = MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window: Entity::PLACEHOLDER,
        };
        let right = MouseButtonInput {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        };
        let j = KeyboardInput {
            key_code: KeyCode::KeyJ,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        let world = app.world_mut();
        world.write_message(notch);
        world.write_message(WindowEvent::MouseWheel(notch));
        world.write_message(right);
        world.write_message(WindowEvent::MouseButtonInput(right));
        world.write_message(j.clone());
        world.write_message(WindowEvent::KeyboardInput(j));
        app.update();
        assert_eq!(lua_str(&app, "ORDER"), "wbk");
    }

    /// The pass resolves each key through the live table's active binding modes as its message is
    /// dispatched (`0x5622e0`), the higher mode first (`0x55e470`): with combat mode 1 on
    /// (`0x5206e0` -> `0x55e550`), a key bound in modes 0 and 1 runs its mode-1 command, and with
    /// it off its mode-0 one.
    #[test]
    fn a_key_takes_its_mode_one_binding_in_the_pass_while_mode_one_is_on() {
        const BINDINGS: &str = r#"<Bindings>
            <Binding name="LOGKEY" header="PROBE">ORDER = (ORDER or "") .. "k"</Binding>
            <Binding name="LOGCOMBAT">ORDER = (ORDER or "") .. "c"</Binding>
        </Bindings>"#;
        let run = |combat: bool| {
            let mut script = with_addon(BINDINGS);
            script.seed_binding_set_modes(
                1,
                Some([
                    vec![("K".to_string(), "LOGKEY".to_string())],
                    vec![("K".to_string(), "LOGCOMBAT".to_string())],
                    Vec::new(),
                    Vec::new(),
                ]),
            );
            script.load_binding_set(1);
            script.set_binding_mode(1, combat);
            let mut app = vm_harness(script);
            press_key(&mut app, KeyCode::KeyK);
            app.update();
            lua_str(&app, "ORDER")
        };
        assert_eq!(run(true), "c", "mode 1 on: its binding");
        assert_eq!(run(false), "k", "mode 1 off: the mode-0 binding");
    }

    /// A pointer move is a message of the pass like any other (`0x47fea0`), its UI handler moving
    /// the hover (`0x4945a0`) before the next message: a press after a move onto a frame goes to
    /// the frame, not to the button's binding, though the frame began with the pointer elsewhere.
    #[test]
    fn a_press_after_a_pointer_move_in_one_pass_goes_where_the_move_left_the_pointer() {
        use bevy::window::{CursorMoved, WindowEvent, WindowResolution};
        let mut script = with_addon(ORDER_BINDINGS);
        script.seed_binding_set(1, Some(vec![("BUTTON2".into(), "LOGBUTTON".into())]));
        script.load_binding_set(1);
        let mut app = vm_harness(script);
        app.add_message::<WindowEvent>();
        let mut window = Window {
            resolution: WindowResolution::new(1024, 768),
            ..default()
        };
        window.set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        let id = app
            .world_mut()
            .spawn((window, bevy::window::PrimaryWindow))
            .id();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "local b = CreateFrame('Button', 'PROBEBOX') b:SetWidth(40) b:SetHeight(40) \
                 b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 500, 300) \
                 b:SetScript('OnMouseDown', function() DOWN = 'down' end) b:Show()",
            )
            .expect("the frame loads");
        app.update();
        let at = Vec2::new(520.0, 768.0 - 320.0);
        let right = MouseButtonInput {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
            window: id,
        };
        let world = app.world_mut();
        world.write_message(WindowEvent::CursorMoved(CursorMoved {
            window: id,
            position: at,
            delta: None,
        }));
        world.write_message(right);
        world.write_message(WindowEvent::MouseButtonInput(right));
        app.update();
        assert_eq!(lua_str(&app, "DOWN"), "down", "the frame took the press");
        assert_eq!(lua_str(&app, "ORDER"), "", "and the binding never ran");
    }

    /// Losing the capture with a drag going (`WM_CAPTURECHANGED`, posted at `0x869e00`) releases
    /// each held button as a mouse-up of its own (`0x4800f0` at `0x480170`, `0x47ff10` at
    /// `0x480117`): the dragged frame runs `OnDragStop` (`0x48fd14`) and no `OnMouseUp`
    /// (`0x48fd3a`), and `IsMouseButtonDown` reads the button up.
    #[test]
    fn a_focus_loss_mid_drag_stops_the_drag() {
        use bevy::window::{CursorMoved, WindowEvent, WindowFocused, WindowResolution};
        let mut app = vm_harness(with_addon(ORDER_BINDINGS));
        app.add_message::<WindowEvent>();
        let mut window = Window {
            resolution: WindowResolution::new(1024, 768),
            ..default()
        };
        window.set_cursor_position(Some(Vec2::new(10.0, 10.0)));
        let id = app
            .world_mut()
            .spawn((window, bevy::window::PrimaryWindow))
            .id();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "LOG = '' local b = CreateFrame('Button', 'PROBEBOX') b:SetWidth(40) \
                 b:SetHeight(40) b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 500, 300) \
                 b:RegisterForDrag('LeftButton') \
                 b:SetScript('OnDragStart', function() LOG = LOG .. 'start ' end) \
                 b:SetScript('OnDragStop', function() LOG = LOG .. 'stop ' end) \
                 b:SetScript('OnMouseUp', function() LOG = LOG .. 'up ' end) b:Show()",
            )
            .expect("the frame loads");
        app.update();
        let moved = |app: &mut App, x: f32| {
            app.world_mut()
                .write_message(WindowEvent::CursorMoved(CursorMoved {
                    window: id,
                    position: Vec2::new(x, 768.0 - 320.0),
                    delta: None,
                }));
        };
        moved(&mut app, 510.0);
        let left = MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            window: id,
        };
        app.world_mut().write_message(left);
        app.world_mut()
            .write_message(WindowEvent::MouseButtonInput(left));
        app.update();
        moved(&mut app, 530.0);
        app.update();
        assert_eq!(lua_str(&app, "LOG"), "start ", "the move started the drag");
        app.world_mut()
            .write_message(WindowEvent::WindowFocused(WindowFocused {
                window: id,
                focused: false,
            }));
        app.update();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("LEFT = IsMouseButtonDown('LeftButton') and 'held' or 'up'")
            .expect("the read runs");
        assert_eq!(
            lua_str(&app, "LOG"),
            "start stop ",
            "the loss ended the drag"
        );
        assert_eq!(lua_str(&app, "LEFT"), "up", "and the button reads up");
    }

    /// The game UI's mouse-down filter (`0x51fa50` at `0x49551e`) runs ahead of every frame while
    /// no frame holds the capture (`0x495514`): a right press with a payload in a global it tests
    /// (`0x51fa66`-`0x51faa1`) or a gift wrap armed clears the cursor (`0x519280` at `0x51fab0`)
    /// and is taken whole (`0x51fab8`), so neither the frame under the pointer nor the button's
    /// binding sees it. A set on the cursor is in none of them (`0x520e00`): its press goes on. A
    /// frame holding the capture takes the press past the filter. A press the filter takes still
    /// sets the event layer's button bit (`0x47fe54`), which `IsMouseButtonDown` reads
    /// (`0x47d1d0` at `0x5148d9`).
    #[test]
    fn a_right_press_with_the_cursor_held_only_clears_it() {
        use bevy::window::{WindowEvent, WindowResolution};
        // `held` arms the cursor; `on_frame` puts the pointer on the frame; `capture` holds the
        // left button on the frame first. Returns (OnMouseDown ran, binding ran, cursor left held,
        // `IsMouseButtonDown("RightButton")` after the press).
        let press = |held: &str, on_frame: bool, capture: bool| {
            let mut script = with_addon(ORDER_BINDINGS);
            script.seed_binding_set(
                1,
                Some(vec![
                    ("BUTTON2".into(), "LOGBUTTON".into()),
                    ("BUTTON1".into(), "LOGKEY".into()),
                ]),
            );
            script.load_binding_set(1);
            match held {
                "money" => script.set_cursor_for_test(benilla_ui::script::CursorPayload::Money(
                    benilla_ui::script::CursorMoney { copper: 5 },
                )),
                "wrap" => script.arm_gift_wrap(0, 1),
                "set" => {
                    script.set_cursor_for_test(benilla_ui::script::CursorPayload::EquipmentSet(
                        benilla_ui::script::CursorEquipmentSet {
                            id: 1,
                            texture: None,
                        },
                    ))
                }
                _ => {}
            }
            let mut app = vm_harness(script);
            app.add_message::<WindowEvent>();
            let mut window = Window {
                resolution: WindowResolution::new(1024, 768),
                ..default()
            };
            let at = if on_frame {
                Vec2::new(520.0, 768.0 - 320.0)
            } else {
                Vec2::new(10.0, 10.0)
            };
            window.set_cursor_position(Some(Vec2::new(10.0, 10.0)));
            let id = app
                .world_mut()
                .spawn((window, bevy::window::PrimaryWindow))
                .id();
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .run(
                    "local b = CreateFrame('Button', 'PROBEBOX') b:SetWidth(40) b:SetHeight(40) \
                     b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 500, 300) \
                     b:SetScript('OnMouseDown', function(_, which) DOWN = (DOWN or '') .. which end) \
                     b:Show()",
                )
                .expect("the frame loads");
            app.update();
            app.world_mut()
                .write_message(WindowEvent::CursorMoved(bevy::window::CursorMoved {
                    window: id,
                    position: at,
                    delta: None,
                }));
            let post = |app: &mut App, button| {
                let edge = MouseButtonInput {
                    button,
                    state: ButtonState::Pressed,
                    window: id,
                };
                let world = app.world_mut();
                world.write_message(edge);
                world.write_message(WindowEvent::MouseButtonInput(edge));
            };
            if capture {
                post(&mut app, MouseButton::Left);
            }
            post(&mut app, MouseButton::Right);
            app.update();
            let held = app
                .world()
                .non_send_resource::<UiScript>()
                .cursor_payload()
                .is_some()
                || app
                    .world()
                    .non_send_resource::<UiScript>()
                    .gift_wrap_armed()
                    .is_some();
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .run("RIGHT = IsMouseButtonDown('RightButton') and 'held' or 'up'")
                .expect("the read runs");
            (
                lua_str(&app, "DOWN").contains("RightButton"),
                lua_str(&app, "ORDER").contains('b'),
                held,
                lua_str(&app, "RIGHT") == "held",
            )
        };
        assert_eq!(
            press("", true, false),
            (true, false, false, true),
            "an empty cursor: the frame takes the press"
        );
        assert_eq!(
            press("", false, false),
            (false, true, false, true),
            "an empty cursor off the frames: the binding runs"
        );
        for held in ["money", "wrap"] {
            assert_eq!(
                press(held, true, false),
                (false, false, false, true),
                "{held} on the frame: the filter only clears the cursor, the button still down"
            );
            assert_eq!(
                press(held, false, false),
                (false, false, false, true),
                "{held} off the frames: no binding either"
            );
        }
        assert_eq!(
            press("set", true, false),
            (true, false, true, true),
            "a set on the frame: the frame takes the press, the set stays"
        );
        assert_eq!(
            press("set", false, false),
            (false, true, true, true),
            "a set off the frames: the binding runs, the set stays"
        );
        assert_eq!(
            press("money", true, true),
            (true, false, true, true),
            "a frame holding the capture takes the press past the filter"
        );
    }

    /// While the mouse is in relative mode (`[event+0x10]`, `0x51fac0`), the game UI's filter
    /// sends every press and release straight to the world frame (`0x51fada`, `0x51faea`) and
    /// takes it: the frame under the pinned pointer sees neither edge and takes no capture, the
    /// world frame runs its `OnMouseDown` and `OnMouseUp` (`0x48fc30`, `0x48fd84`), and the
    /// button's binding runs (`0x563150` at `0x4f6c76`). The mode turns relative inside the call
    /// that sets the word's first mouse bit (`0x512d60` at `0x5fa275`), which moves the mouse focus
    /// to the world frame (`0x493fb0` at `0x512d7d`): the hovered frame's `OnLeave` and the world
    /// frame's `OnEnter` run with no motion, and a frame holding the capture gets the kept press
    /// back as its mouse-up and loses the capture (`0x49402c`, `0x494043`), so the next press is
    /// the world frame's too. That mouse-up is at the screen origin (`0x494021`), where a Button
    /// tests its rect for the click (`0x96fb9f`), and the pointer does not move.
    #[test]
    fn a_press_in_relative_mode_goes_straight_to_the_world_frame() {
        use bevy::window::{WindowEvent, WindowResolution};
        // `relative` arms the look before the right press; `capture` holds the left button on the
        // frame in an earlier pass; `origin` stretches the frame over the screen origin. Returns
        // (frame's scripts, world frame's scripts, binding ran, a frame holds the capture after
        // the right press, the stored pointer kept across the mode's entry: the forged mouse-up
        // carries the origin, and the frame half that runs it writes no pointer).
        let press = |relative: bool, capture: bool, origin: bool| {
            let mut script = with_addon(ORDER_BINDINGS);
            script.seed_binding_set(1, Some(vec![("BUTTON2".into(), "LOGBUTTON".into())]));
            script.load_binding_set(1);
            let mut app = vm_harness(script);
            app.add_message::<WindowEvent>();
            let mut window = Window {
                resolution: WindowResolution::new(1024, 768),
                ..default()
            };
            window.set_cursor_position(Some(Vec2::new(10.0, 10.0)));
            let id = app
                .world_mut()
                .spawn((window, bevy::window::PrimaryWindow))
                .id();
            let place = if origin {
                "b:SetWidth(560) b:SetHeight(360) b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 0, 0)"
            } else {
                "b:SetWidth(40) b:SetHeight(40) b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 500, 300)"
            };
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .run(&format!(
                    "FRAME, WORLD = '', '' \
                     local w = WorldFrame \
                     w:SetScript('OnMouseDown', function(_, b) WORLD = WORLD .. 'd' .. b end) \
                     w:SetScript('OnMouseUp', function(_, b) WORLD = WORLD .. 'u' .. b end) \
                     w:SetScript('OnEnter', function(_, m) if not m then WORLD = WORLD .. 'e' end end) \
                     w:Show() \
                     local b = CreateFrame('Button', 'PROBEBOX') {place} \
                     b:SetScript('OnMouseDown', function(_, x) FRAME = FRAME .. 'd' .. x end) \
                     b:SetScript('OnMouseUp', function(_, x) FRAME = FRAME .. 'u' .. x end) \
                     b:SetScript('OnLeave', function(_, m) if not m then FRAME = FRAME .. 'l' end end) \
                     b:SetScript('OnClick', function(_, x) FRAME = FRAME .. 'c' .. x end) \
                     b:Show()",
                ))
                .expect("the frames load");
            app.update();
            // The window's pointer moves onto the frame, as the window reports it.
            app.world_mut()
                .get_mut::<Window>(id)
                .expect("the window")
                .set_cursor_position(Some(Vec2::new(520.0, 768.0 - 320.0)));
            app.world_mut()
                .write_message(WindowEvent::CursorMoved(bevy::window::CursorMoved {
                    window: id,
                    position: Vec2::new(520.0, 768.0 - 320.0),
                    delta: None,
                }));
            // The pointer settles over the frame, its hover, ahead of the mode's entry.
            app.update();
            let post = |app: &mut App, button, state| {
                let edge = MouseButtonInput {
                    button,
                    state,
                    window: id,
                };
                let world = app.world_mut();
                world.write_message(edge);
                world.write_message(WindowEvent::MouseButtonInput(edge));
            };
            if capture {
                post(&mut app, MouseButton::Left, ButtonState::Pressed);
                app.update();
            }
            let pointer = |app: &App| {
                app.world()
                    .non_send_resource::<UiScript>()
                    .cursor_position()
            };
            let before = pointer(&app);
            if relative {
                // A key's `TurnOrActionStart`, inside its call.
                crate::player::mover_sync::start(
                    app.world_mut(),
                    benilla_ui::script::HeldInput::TurnOrAction,
                );
            }
            // Over the frame, never the origin, so a frame half that wrote the forged up's
            // coordinates into the pointer would fail it.
            let stayed = pointer(&app) == before && before != (0.0, 0.0);
            post(&mut app, MouseButton::Right, ButtonState::Pressed);
            app.update();
            let held = app
                .world()
                .non_send_resource::<UiScript>()
                .mouse_capture_held();
            post(&mut app, MouseButton::Right, ButtonState::Released);
            app.update();
            (
                lua_str(&app, "FRAME"),
                lua_str(&app, "WORLD"),
                lua_str(&app, "ORDER").contains('b'),
                held,
                stayed,
            )
        };
        assert_eq!(
            press(false, false, false),
            (
                "dRightButtonuRightButton".to_string(),
                String::new(),
                false,
                true,
                true
            ),
            "the normal mode: the frame takes both edges and the capture"
        );
        assert_eq!(
            press(true, false, false),
            (
                "l".to_string(),
                "edRightButtonuRightButton".to_string(),
                true,
                false,
                true
            ),
            "relative mode: the focus is the world frame's, which takes both, the binding runs, \
             no capture"
        );
        assert_eq!(
            press(true, true, false),
            (
                "dLeftButtonluLeftButton".to_string(),
                "edRightButtonuRightButton".to_string(),
                true,
                false,
                true
            ),
            "the capture gets its press back as a mouse-up at the mode's entry, at the screen \
             origin outside its rect so no click, the pointer kept, and the next press goes \
             straight to the world frame"
        );
        assert_eq!(
            press(true, true, true),
            (
                "dLeftButtonluLeftButtoncLeftButton".to_string(),
                "edRightButtonuRightButton".to_string(),
                true,
                false,
                true
            ),
            "a Button whose rect covers the screen origin clicks on the forged mouse-up"
        );
    }

    /// The world enter behind the loading cover clears the whole word (`0x5fa450` at `0x5fac72`),
    /// and the clear of its last mouse bit returns the mouse to normal mode (`0x512dc0` at
    /// `0x5fa569`), which arms the hover repick (`0x512dd8`): the frame under the still pointer
    /// gets its `OnEnter` at the next layer update, with no move.
    #[test]
    fn the_world_enter_clear_returns_the_mouse_to_normal_mode() {
        use bevy::window::{WindowEvent, WindowResolution};
        let mut app = vm_harness(with_addon(ORDER_BINDINGS));
        app.add_message::<WindowEvent>();
        let mut window = Window {
            resolution: WindowResolution::new(1024, 768),
            ..default()
        };
        let at = Vec2::new(520.0, 768.0 - 320.0);
        window.set_cursor_position(Some(at));
        let id = app
            .world_mut()
            .spawn((window, bevy::window::PrimaryWindow))
            .id();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "FRAME = '' \
                 local b = CreateFrame('Button', 'PROBEBOX') b:SetWidth(40) b:SetHeight(40) \
                 b:SetPoint('BOTTOMLEFT', nil, 'BOTTOMLEFT', 500, 300) \
                 b:SetScript('OnEnter', function(_, m) FRAME = FRAME .. 'e' end) \
                 b:SetScript('OnLeave', function(_, m) FRAME = FRAME .. 'l' end) \
                 b:Show()",
            )
            .expect("the frames load");
        app.update();
        app.world_mut()
            .write_message(WindowEvent::CursorMoved(bevy::window::CursorMoved {
                window: id,
                position: at,
                delta: None,
            }));
        app.update();
        let tick = |app: &mut App| {
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .tick(0.0);
        };
        tick(&mut app);
        assert_eq!(
            lua_str(&app, "FRAME"),
            "e",
            "the pointer settles on the frame"
        );
        crate::player::mover_sync::start(
            app.world_mut(),
            benilla_ui::script::HeldInput::TurnOrAction,
        );
        app.update();
        tick(&mut app);
        assert_eq!(
            lua_str(&app, "FRAME"),
            "el",
            "relative mode moves the focus to the world frame"
        );
        app.insert_resource(crate::ui_host::loading_screen::LoadingScreen::test_covering());
        app.update();
        assert!(!crate::player::mover_sync::mouse_bits(app.world()));
        tick(&mut app);
        assert_eq!(
            lua_str(&app, "FRAME"),
            "ele",
            "the clear's normal mode repicks the frame under the still pointer"
        );
    }

    /// Each message is matched to the window's post of it: a key no window posted (a probe's) does
    /// not take the slot of the key the window did post, and runs after the window's messages.
    #[test]
    fn a_message_the_window_did_not_post_takes_no_posted_slot() {
        use bevy::window::WindowEvent;
        let mut script = with_addon(ORDER_BINDINGS);
        script.seed_binding_set(
            1,
            Some(vec![
                ("J".to_string(), "LOGKEY".to_string()),
                ("K".to_string(), "LOGBUTTON".to_string()),
                ("MOUSEWHEELUP".to_string(), "LOGWHEEL".to_string()),
            ]),
        );
        script.load_binding_set(1);
        let mut app = vm_harness(script);
        app.add_message::<WindowEvent>();
        let key = |k| KeyboardInput {
            key_code: k,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        let notch = MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window: Entity::PLACEHOLDER,
        };
        let world = app.world_mut();
        world.write_message(key(KeyCode::KeyJ));
        world.write_message(notch);
        world.write_message(WindowEvent::MouseWheel(notch));
        world.write_message(key(KeyCode::KeyK));
        world.write_message(WindowEvent::KeyboardInput(key(KeyCode::KeyK)));
        app.update();
        assert_eq!(lua_str(&app, "ORDER"), "wbk");
    }

    /// A relative move is the cursor's offset read as its message is handled
    /// (`0x86a627`-`0x86a661`), so the device motions between two other events are one move: two
    /// motions, a key, then a motion, make two moves, the first their sum.
    #[test]
    fn device_motions_between_two_events_are_one_relative_move() {
        use bevy::ecs::system::SystemState;
        use bevy::input::mouse::MouseMotion;
        use bevy::window::WindowEvent;
        let mut script = with_addon(ORDER_BINDINGS);
        script.seed_binding_set(1, Some(vec![("J".to_string(), "LOGKEY".to_string())]));
        script.load_binding_set(1);
        let mut app = vm_harness(script);
        app.add_message::<WindowEvent>();
        let mut inputs = SystemState::<DispatchInputs>::new(app.world_mut());
        let j = KeyboardInput {
            key_code: KeyCode::KeyJ,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        let world = app.world_mut();
        for delta in [Vec2::new(3.0, 1.0), Vec2::new(4.0, -2.0)] {
            world.write_message(MouseMotion { delta });
            world.write_message(WindowEvent::MouseMotion(MouseMotion { delta }));
        }
        world.write_message(j.clone());
        world.write_message(WindowEvent::KeyboardInput(j));
        let last = MouseMotion {
            delta: Vec2::new(-5.0, 0.0),
        };
        world.write_message(last);
        world.write_message(WindowEvent::MouseMotion(last));
        let mut p = inputs.get_mut(world);
        let keys = p.keyboard.read().cloned().collect();
        let taken: Vec<Option<Vec2>> = taken_in_order(keys, &mut p)
            .iter()
            .map(|t| match t {
                Taken::Look(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(
            taken,
            [Some(Vec2::new(7.0, -1.0)), None, Some(Vec2::new(-5.0, 0.0))]
        );
    }

    /// Under the macOS deviation the frame's polled delta is the pass's one relative move, taken
    /// after the rest; the window's motion messages are not read.
    #[test]
    fn a_polled_delta_is_one_relative_move_after_the_rest() {
        use bevy::ecs::system::SystemState;
        use bevy::input::mouse::{AccumulatedMouseMotion, MouseMotion};
        use bevy::window::WindowEvent;
        let mut app = vm_harness(with_addon(ORDER_BINDINGS));
        app.add_message::<WindowEvent>()
            .insert_resource(RelativeMoves::Polled);
        let mut inputs = SystemState::<DispatchInputs>::new(app.world_mut());
        let j = KeyboardInput {
            key_code: KeyCode::KeyJ,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        let world = app.world_mut();
        let motion = MouseMotion {
            delta: Vec2::new(3.0, 1.0),
        };
        world.write_message(motion);
        world.write_message(WindowEvent::MouseMotion(motion));
        world.write_message(j.clone());
        world.write_message(WindowEvent::KeyboardInput(j));
        world.resource_mut::<AccumulatedMouseMotion>().delta = Vec2::new(9.0, -4.0);
        let mut p = inputs.get_mut(world);
        let keys = p.keyboard.read().cloned().collect();
        let taken: Vec<Option<Vec2>> = taken_in_order(keys, &mut p)
            .iter()
            .map(|t| match t {
                Taken::Look(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(taken, [None, Some(Vec2::new(9.0, -4.0))]);
    }

    /// `#1695` (`0x5206e0` -> `0x55e550`): combat binding mode 1 activates when our player has
    /// `UNIT_FLAG_IN_COMBAT`, `MODE_AUTO`, or melee `Engaged`/`AttackSent`, firing
    /// `UPDATE_BINDINGS` on transitions only.
    #[test]
    fn refresh_combat_binding_layer_tracks_combat_auto_ranged_and_melee() {
        use crate::spell::auto_combat::{CombatModeFlags, MODE_AUTO};
        use crate::units::creature_anim::{AttackSent, Engaged};
        use benilla_protocol::{field, ObjectFields};
        use benilla_session::net::{ObjectStore, SelfPlayer};

        let mut world = World::new();
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"
                UPDATES = 0
                local f = CreateFrame("Frame")
                f:RegisterEvent("UPDATE_BINDINGS")
                f:SetScript("OnEvent", function() UPDATES = UPDATES + 1 end)
                "#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        world.init_resource::<CombatModeFlags>();

        let me = world
            .spawn((SelfPlayer, ObjectStore(ObjectFields::from_pairs(&[]))))
            .id();

        let mode1 = |w: &World| {
            w.get_non_send_resource::<UiScript>()
                .unwrap()
                .binding_mode_enabled(1)
        };
        let updates = |w: &World| {
            w.get_non_send_resource::<UiScript>()
                .unwrap()
                .eval::<i64>("return UPDATES")
                .unwrap()
        };

        // Idle: mode 1 stays off, no event.
        refresh_combat_binding_layer(&mut world);
        assert!(!mode1(&world));
        assert_eq!(updates(&world), 0);

        // 1. UNIT_FLAG_IN_COMBAT (0x80000) turns mode 1 on.
        world
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[(
                field::FIELD_UNIT_FLAGS,
                0x0008_0000,
            )])));
        refresh_combat_binding_layer(&mut world);
        assert!(mode1(&world));
        assert_eq!(updates(&world), 1);

        // 2. Adding MODE_AUTO while already active does not re-fire.
        world.resource_mut::<CombatModeFlags>().0 = MODE_AUTO;
        refresh_combat_binding_layer(&mut world);
        assert!(mode1(&world));
        assert_eq!(updates(&world), 1);

        // Dropping combat flag while MODE_AUTO is still set keeps mode 1 active.
        world
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[])));
        refresh_combat_binding_layer(&mut world);
        assert!(mode1(&world));
        assert_eq!(updates(&world), 1);

        // 3. Dropping MODE_AUTO while Engaged/AttackSent is set keeps mode 1 active.
        world.entity_mut(me).insert(Engaged(0x42));
        world.resource_mut::<CombatModeFlags>().0 = 0;
        refresh_combat_binding_layer(&mut world);
        assert!(mode1(&world));
        assert_eq!(updates(&world), 1);

        world.entity_mut(me).remove::<Engaged>();
        world.entity_mut(me).insert(AttackSent);
        refresh_combat_binding_layer(&mut world);
        assert!(mode1(&world));
        assert_eq!(updates(&world), 1);

        // 4. All three off: mode 1 disables and fires UPDATE_BINDINGS once.
        world.entity_mut(me).remove::<AttackSent>();
        refresh_combat_binding_layer(&mut world);
        assert!(!mode1(&world));
        assert_eq!(updates(&world), 2);
    }
}
