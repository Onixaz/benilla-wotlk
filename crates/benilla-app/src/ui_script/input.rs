//! The UI's half of the input pass: [`UiWalk`] hands each input message to the UI engine's
//! handlers against the rects the last [`super::extract::tick_script`] resolved, the ones on
//! screen, ahead of the message's binding ([`crate::bindings::run_input_pass`]).

use bevy::input::keyboard::KeyboardInput;
use bevy::input::ButtonState;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use benilla_ui::script::UiScript;

use super::{PlayerUiClickConsumed, PlayerUiHover, UiKeyboardCapture};
use crate::bindings::WheelNotches;
use crate::textinput::{self, keymap, HostClipboard};

/// The pointer-side state [`UiWalk`] reads and writes. The world pick reads last frame's
/// hover and occlusion ray, since the target chain runs after this pass; one frame of staleness is
/// within the pick's tolerance.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PointerFeed<'w> {
    hover: ResMut<'w, PlayerUiHover>,
    click_consumed: ResMut<'w, PlayerUiClickConsumed>,
    hovered: Res<'w, crate::target::Hovered>,
    hovered_object: Res<'w, crate::target::HoveredObject>,
    occlusion: Res<'w, crate::target::PickOcclusion>,
    /// A headless probe drives the pointer ([`super::SyntheticPointer`]), not the real cursor.
    synthetic: Res<'w, super::SyntheticPointer>,
    /// A capture owns the pointer ([`super::CapturePointerPinned`]): no OS cursor in the shot.
    capture_pinned: Res<'w, super::CapturePointerPinned>,
}

impl PointerFeed<'_> {
    /// The pick as this frame's press sees it, the one [`crate::target::PressPick`] latches.
    fn world_pick(&self) -> benilla_ui::script::WorldPick {
        crate::target::world_pick(&self.hovered, &self.hovered_object, &self.occlusion)
    }
}

/// The buttons the pointer feed hands the UI, by the names its handlers read (`arg1` of `OnClick`,
/// `OnMouseDown` and `OnMouseUp`, and the ones `RegisterForClicks` takes,
/// `Blizzard_BindingUI.xml:10`); buttons 4 and 5 on the physical buttons the binding chords call
/// BUTTON4 and BUTTON5 (`bindings::chord`).
const UI_MOUSE_BUTTONS: [(MouseButton, &str); 5] = [
    (MouseButton::Left, "LeftButton"),
    (MouseButton::Right, "RightButton"),
    (MouseButton::Middle, "MiddleButton"),
    (MouseButton::Forward, "Button4"),
    (MouseButton::Back, "Button5"),
];

/// One `OnMouseWheel` call per whole notch, `arg1 = ±1`, the fraction carried in `notches`: a
/// trackpad gesture arrives as a `Pixel` trickle, and the stock handlers act on the sign alone
/// (`ScrollFrameTemplate_OnMouseWheel` scrolls half a pane per call, `UIPanelTemplates.lua:150`).
#[cfg(test)]
fn feed_wheel(
    script: &mut UiScript,
    notches: &mut WheelNotches,
    x: f32,
    y: f32,
    scroll: &bevy::input::mouse::AccumulatedMouseScroll,
) {
    let whole = notches.feed(crate::bindings::wheel_lines(scroll.unit, scroll.delta.y));
    wheel_notches(script, whole, x, y);
}

/// `whole` signed notches as `OnMouseWheel` calls.
fn wheel_notches(script: &mut UiScript, whole: i32, x: f32, y: f32) {
    let step = whole.signum() as f32;
    for _ in 0..whole.unsigned_abs() {
        script.mouse_wheel(x, y, step);
    }
}

/// What the UI half of the input pass reads and writes between its calls into the engine.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UiInputParams<'w, 's> {
    // Carries the `wl_display` the Wayland clipboard backend needs, once winit has a surface.
    window: Query<
        'w,
        's,
        (
            &'static Window,
            Option<&'static bevy::window::RawHandleWrapper>,
        ),
        With<PrimaryWindow>,
    >,
    // The wheel's carried notch fraction.
    notches: ResMut<'w, WheelNotches>,
    pointer: PointerFeed<'w>,
    capture: ResMut<'w, UiKeyboardCapture>,
    // The pasteboard the clipboard chords use.
    clipboard: NonSendMut<'w, HostClipboard>,
    // The characters the active layout makes, which name a key for a keyboard frame.
    layout: Res<'w, crate::bindings::LayoutNames>,
    // The pointer arbiter's halves: the dev overlay's, then the UI's hover.
    egui: Option<Res<'w, super::EguiPointerOver>>,
    over: ResMut<'w, super::PointerOverUi>,
    panel: ResMut<'w, super::PointerOverUiPanel>,
}

/// What the game UI's mouse filter did with a button message ([`UiWalk::filter_mouse`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Filtered {
    /// The UI's handlers take it.
    Passed,
    /// Taken whole: no frame, no world frame, no binding.
    Taken,
    /// Sent straight to the world frame, whose handler's world half runs it.
    World,
}

/// The UI half's memory across passes.
#[derive(Default)]
pub(crate) struct UiLocals {
    error_tally: super::VmMemo<super::ScriptErrorTally>,
    /// The pointer in window pixels where the last pass's moves left it.
    pointer: Option<Vec2>,
}

/// The UI's handlers of one input pass (`0x4959f0` registers them at priority 1.0): its head feeds
/// the window's focus and the pointer where the pass begins, then [`UiWalk::take`] hands each
/// message of the pass, in its order, to the handler of its kind (key down `0x4943c0`, key up
/// `0x494490`, mouse move `0x4945a0`, mouse down `0x495470`, mouse up `0x4947a0`, wheel
/// `0x494890`) with the modifier word the message carries, each call with the `World` lent, so the
/// script calls a click or a key makes apply inside it. It publishes [`PlayerUiHover`] and the
/// arbiter as each move leaves them, and [`UiKeyboardCapture`]'s box gate.
pub(crate) struct UiWalk {
    script: UiScript,
    /// The pointer in window pixels as the pass's last move left it, `None` off the window.
    pointer: Option<Vec2>,
    /// The cursor in the root's units while the pass feeds the mouse.
    cursor: Option<(f32, f32)>,
    /// The window's height, which flips a pointer move into the root's units.
    height: f32,
    /// A probe or a capture drives the pointer: the OS pointer's moves are not the UI's.
    synthetic: bool,
    world_pick: benilla_ui::script::WorldPick,
    mods: keymap::Mods,
    wl_display: Option<*mut std::ffi::c_void>,
}

/// The modifiers a key handler reads, off the word its message carries.
fn keymap_mods(word: crate::bindings::ModWord) -> keymap::Mods {
    keymap::Mods {
        shift: word.shift(),
        ctrl: word.ctrl(),
        alt: word.alt(),
        sup: word.sup(),
    }
}

impl UiWalk {
    /// The pass's head, ahead of its messages: the modifier word as the pass begins, the window's
    /// focus, the pointer where the pass begins with its arbiter, and the keyboard gate. A pass
    /// whose messages move the pointer begins where the last pass's moves left it; one without
    /// begins where the window has it. `None` with no VM, the capture reset, or with no window to
    /// take input from.
    pub(crate) fn begin(
        world: &mut World,
        inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
        locals: &mut UiLocals,
        mods: crate::bindings::ModWord,
        messages: &[crate::bindings::Taken],
    ) -> Option<Self> {
        use crate::bindings::Taken;
        let script = world
            .get_non_send_resource::<UiScript>()
            .map(UiScript::share);
        let mut p = inputs.get_mut(world);
        let world_pick = p.pointer.world_pick();
        // The OS pointer is not ours while a probe drives a gesture through the real pointer path
        // or a capture pins it: skip the mouse half whole, else-arm included, whose
        // `pointer_left_window` would disarm the probe's gesture between its press and release.
        let synthetic = p.pointer.synthetic.0 || p.pointer.capture_pinned.0;
        p.pointer.click_consumed.0 = false;
        let window = p.window.single().ok().map(|(window, raw_handle)| {
            (
                window.focused,
                window.cursor_position(),
                window.height(),
                textinput::wayland_display(raw_handle),
            )
        });
        let Some(script) = script else {
            p.capture.typing = false;
            p.capture.arrows_fall_through = false;
            arbitrate(&mut p);
            return None;
        };
        let (focused, cursor, height, wl_display) = window?;
        let moved = messages.iter().any(|m| matches!(m, Taken::Pointer(_)));
        // The pointer where the pass begins. The headless hover probe's aim stands in for a missing
        // cursor, so `PointerOverUi` rises and falls over a panel in an automated run as it does
        // for a person; a real pointer always wins.
        let pointer = if moved {
            locals.pointer
        } else {
            cursor.or_else(crate::target::hover_probe_point)
        };
        // One call into the engine with the `World` lent.
        macro_rules! lua {
            (|$s:ident| $body:expr) => {
                crate::ui_script::safe_world::lua!(world, inputs, p, |$s| $body)
                    .expect("the VM is held")
            };
        }
        lua!(|s| {
            s.set_modifier_keys(mods.sides());
            s.set_window_focused(focused);
        });
        crate::ui_script::safe_world::release(p);
        let mut walk = Self {
            script,
            pointer: None,
            cursor: None,
            height,
            synthetic,
            world_pick,
            mods: keymap_mods(mods),
            wl_display,
        };
        // A pass that opens on a move begins at that move: its hit test is the head's.
        if !matches!(messages.first(), Some(Taken::Pointer(_))) {
            walk.move_pointer(world, inputs, pointer);
        } else {
            walk.pointer = pointer;
        }
        let mut p = inputs.get_mut(world);
        walk.gate_keyboard(&mut p);
        Some(walk)
    }

    /// One pointer move's UI handler (`0x4945a0`): the hit test under the pointer's new place sets
    /// the mouse focus, which [`PlayerUiHover`] and the arbiter publish. Off the window it leaves
    /// the hovered frame once and disarms any press or drag on every move, since no release ends
    /// it and a stale gesture would fire on re-entry.
    fn move_pointer(
        &mut self,
        world: &mut World,
        inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
        pointer: Option<Vec2>,
    ) {
        self.pointer = pointer;
        if self.synthetic {
            return;
        }
        let mut p = inputs.get_mut(world);
        macro_rules! lua {
            (|$s:ident| $body:expr) => {
                crate::ui_script::safe_world::lua!(world, inputs, p, |$s| $body)
                    .expect("the VM is held")
            };
        }
        if let Some(cursor) = pointer {
            // The window cursor is logical px, y-down from the top left; the root is y-up and 768
            // units high: flip through the window height, then undo the extract seam's scale.
            let seam = super::seam_scale(self.height);
            let (x, y) = (cursor.x / seam, (self.height - cursor.y) / seam);
            self.cursor = Some((x, y));
            // `WOW_HIT_COST=1` meters this call's hit-test rebuild, one line a second.
            static HIT_COST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let metering =
                *HIT_COST.get_or_init(|| std::env::var("WOW_HIT_COST").as_deref() == Ok("1"));
            let t0 = metering.then(std::time::Instant::now);
            // The world frame is mouse-enabled, so an addon's handlers can hover it, but its hit
            // is the world's: camera look, world clicks and hover targeting stay live over it.
            let script = self.script.share();
            p.pointer.hover.0 =
                lua!(|s| s.mouse_move(x, y)).filter(|id| !script.is_world_frame(*id));
            if let Some(t0) = t0 {
                use std::sync::atomic::{AtomicU64, Ordering};
                static ACC_US: AtomicU64 = AtomicU64::new(0);
                static CALLS: AtomicU64 = AtomicU64::new(0);
                static LAST: AtomicU64 = AtomicU64::new(0);
                ACC_US.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
                let now_s = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if LAST.swap(now_s, Ordering::Relaxed) != now_s && calls > 1 {
                    let us = ACC_US.swap(0, Ordering::Relaxed);
                    let n = CALLS.swap(0, Ordering::Relaxed);
                    eprintln!(
                        "[hit-cost] mouse_move_us/call={:.1} calls={n}",
                        us as f64 / n.max(1) as f64
                    );
                }
            }
        } else {
            self.cursor = None;
            if p.pointer.hover.0.take().is_some() {
                lua!(|s| s.mouse_move(f32::MIN, f32::MIN));
            }
            lua!(|s| s.pointer_left_window());
        }
        // The layers hand the world frame only a press no frame above took, so its binding
        // (`0x563150` at `0x4f6c76`) reads the arbiter's answer as this move left it.
        arbitrate(&mut p);
    }

    /// The pointer in window pixels as the pass's last move left it, the world frame's press test
    /// reads.
    pub(crate) fn pointer(&self) -> Option<Vec2> {
        self.pointer
    }

    /// Who owns the next key: a focused box takes it whole, except the arrows a box in alt-arrow
    /// mode (`ignoreArrows`, set on the chat box at `ChatFrame.xml:21`) passes on unless ALT is
    /// held, its handler returning 0 so the binding runs at the world frame.
    fn gate_keyboard(&self, p: &mut UiInputParams) {
        p.capture.typing = self.script.has_keyboard_focus();
        p.capture.arrows_fall_through = !self.mods.alt && self.script.editbox_alt_arrow_mode();
    }

    /// The lowest button the event layer's word holds (`0x480100`-`0x480105`), which a capture
    /// loss releases first.
    pub(crate) fn lowest_held_button(&self) -> Option<MouseButton> {
        let word = self.script.mouse_buttons_held();
        let bit = word & word.wrapping_neg();
        [
            (0x1, MouseButton::Left),
            (0x2, MouseButton::Middle),
            (0x4, MouseButton::Right),
            (0x8, MouseButton::Forward),
            (0x10, MouseButton::Back),
        ]
        .into_iter()
        .find(|&(b, _)| b == bit)
        .map(|(_, button)| button)
    }

    /// A button message's bit in the event layer's button word, set or cleared as the message is
    /// dispatched (`0x47fe54`, `0x47ff38`), ahead of the game UI's filter and every handler; a
    /// press's event kept on the top too.
    pub(crate) fn hold_button(&mut self, message: &crate::bindings::Taken) {
        let crate::bindings::Taken::Button(button, state) = *message else {
            return;
        };
        if let Some(&(_, name)) = UI_MOUSE_BUTTONS.iter().find(|(b, _)| *b == button) {
            let down = state == ButtonState::Pressed;
            self.script.set_mouse_button_held(name, down);
            // The mouse-down handler keeps the press's event (`0x4954cc`) ahead of the filter.
            if down {
                self.script.store_mouse_press(name);
            }
        }
    }

    /// The game UI's mouse filter (`0x51fa50`), called by the mouse-down handler (`0x49551e`) and
    /// the mouse-up handler (`0x49480e`) ahead of every frame while no frame holds the capture
    /// (`0x495514`, `0x494804`), and on a release only past a running modifier or title move
    /// (`0x4947ec`-`0x4947fb`). Its first leg: a right press (`0x51fa60`) with a payload in a global
    /// it tests (`0x51fa66`-`0x51faa1`; a set's is not one) or a gift wrap armed (`0x6cefb0` at
    /// `0x51faa3`) clears the cursor (`0x519280` at `0x51fab0`) and is taken whole (`0x51fab8`).
    /// Its second: while the mouse is in relative mode (`[event+0x10]`, `0x51fac0`), any press or
    /// release goes straight to the world frame (`0x51fada`, `0x51faea`) and is taken.
    pub(crate) fn filter_mouse(
        &mut self,
        world: &mut World,
        message: &crate::bindings::Taken,
        relative: bool,
    ) -> Filtered {
        let crate::bindings::Taken::Button(button, state) = *message else {
            return Filtered::Passed;
        };
        let down = state == ButtonState::Pressed;
        if self.script.mouse_capture_held() || (!down && self.script.auto_move_held()) {
            return Filtered::Passed;
        }
        if down && button == MouseButton::Right {
            let take = crate::ui_script::safe_world::lend_to(world, &mut self.script, |s| {
                let take = s.cursor_payload_filtered() || s.gift_wrap_armed().is_some();
                if take {
                    s.clear_cursor_payload();
                }
                take
            });
            if take {
                return Filtered::Taken;
            }
        }
        if !relative {
            return Filtered::Passed;
        }
        if let Some(&(_, name)) = UI_MOUSE_BUTTONS.iter().find(|(b, _)| *b == button) {
            crate::ui_script::safe_world::lend_to(world, &mut self.script, |s| {
                s.world_frame_mouse_button(name, down)
            });
        }
        Filtered::World
    }

    /// One message's UI handlers, at the time the pass took it and with the modifier word it
    /// carries, before its binding: whether a frame took the message. A key's answer is the
    /// key-down walk's (`0x4943c0`); a button's, whether its frame, the capture else the hovered one
    /// (`0x495527`-`0x49552e`), is one other than the world frame, whose handler alone runs the
    /// binding (`0x4f6c76`).
    pub(crate) fn take(
        &mut self,
        world: &mut World,
        inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
        message: &crate::bindings::Taken,
        mods: crate::bindings::ModWord,
    ) -> bool {
        use crate::bindings::Taken;
        // The modifier keys `IsShiftKeyDown` and its siblings read as this message's handlers run.
        self.mods = keymap_mods(mods);
        crate::ui_script::safe_world::lend(world, |s| s.set_modifier_keys(mods.sides()));
        let mut p = inputs.get_mut(world);
        // The handler's last call, after which it reads nothing.
        macro_rules! last_lua {
            (|$s:ident| $body:expr) => {{
                crate::ui_script::safe_world::release(p);
                crate::ui_script::safe_world::lend(world, |$s| $body).expect("the VM is held")
            }};
        }
        match *message {
            // A relative move's handler (`0x494730`) only hands it to the game UI's filter
            // (`0x494781`), the world's look, which the world half takes.
            Taken::Look(_) | Taken::CaptureLost => {}
            Taken::Pointer(at) => {
                crate::ui_script::safe_world::release(p);
                self.move_pointer(world, inputs, at);
            }
            Taken::Button(button, state) => {
                let Some((x, y)) = self.cursor else {
                    return false;
                };
                let Some(&(_, name)) = UI_MOUSE_BUTTONS.iter().find(|(b, _)| *b == button) else {
                    return false;
                };
                let down = state == ButtonState::Pressed;
                // A payload over terrain or the sky claims the click: those legs prompt, not
                // select.
                if down && button == MouseButton::Left && p.pointer.hover.0.is_none() {
                    use benilla_ui::script::WorldPick;
                    p.pointer.click_consumed.0 =
                        matches!(self.world_pick, WorldPick::Terrain | WorldPick::Nothing)
                            && self.script.cursor_payload().is_some();
                }
                return last_lua!(|s| s.mouse_button(x, y, name, down));
            }
            Taken::Wheel(lines) => {
                let Some((x, y)) = self.cursor else {
                    return false;
                };
                let whole = p.notches.feed(lines);
                last_lua!(|s| wheel_notches(s, whole, x, y));
            }
            Taken::Key(ref ev) => return self.key(world, inputs, ev),
        }
        false
    }

    /// A key message's UI handlers: box-event keys go to `key_input` by name, editing keys through
    /// the per-OS chord table as an `EditAction` or a clipboard operation (the macOS NSPasteboard
    /// needs this main-thread system), the rest to `char_input`. Repeats arrive as `Pressed`.
    /// Whether a frame or a box took the key, the key-down walk's answer (`0x4943c0`).
    fn key(
        &mut self,
        world: &mut World,
        inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
        ev: &KeyboardInput,
    ) -> bool {
        let mut p = inputs.get_mut(world);
        macro_rules! lua {
            (|$s:ident| $body:expr) => {
                crate::ui_script::safe_world::lua!(world, inputs, p, |$s| $body)
                    .expect("the VM is held")
            };
        }
        // The handler's last call, after which it reads nothing.
        macro_rules! last_lua {
            (|$s:ident| $body:expr) => {{
                crate::ui_script::safe_world::release(p);
                crate::ui_script::safe_world::lend(world, |$s| $body).expect("the VM is held")
            }};
        }
        // The gate as the key arrives: a click or an earlier key may have just moved the focus,
        // and an Escape that clears it still counts as captured.
        self.gate_keyboard(&mut p);
        let keymap::Mods {
            shift: _,
            ctrl,
            alt,
            sup,
        } = self.mods;
        let mac = cfg!(target_os = "macos");
        let named = match ev.key_code {
            KeyCode::Enter | KeyCode::NumpadEnter => Some("ENTER"),
            KeyCode::Escape => Some("ESCAPE"),
            KeyCode::Tab => Some("TAB"),
            _ => None,
        };
        // What the layout names the key: the clipboard chords' letters, and a keyboard frame's
        // `arg1` below.
        let token = crate::bindings::chord::key_token(ev.key_code, &p.layout);
        if ev.state != ButtonState::Pressed {
            // The release goes to the keyboard frame its press went to, by the name the press
            // dispatched under (`0x494490`): that frame's `OnKeyUp`.
            let name = named
                .or_else(|| frame_key_name(ev.key_code))
                .map(str::to_owned)
                .or_else(|| token.map(|t| t.to_string()));
            if let Some(name) = name {
                last_lua!(|s| s.key_up(&name));
            }
            return false;
        }
        let mut eaten = false;
        // Dispatched unconditionally: unfocused, they fall through to the camera and turn keys.
        let chord = keymap::chord(ev.key_code, token, self.mods, mac);
        // A keyboard frame gets these by name before their chord runs (a dialog needs BACKSPACE);
        // `frame_key_input` declines at a focused box, so no frame steals its editing keys. `true`
        // suppresses the chord and the key's binding (the reference's existence gate).
        let frame_named = frame_key_name(ev.key_code);
        if let Some(name) = frame_named {
            if lua!(|s| s.frame_key_input(name)) {
                // Not `typing`: a frame eating one key is not a box taking focus, and treating it
                // as one would stop a held movement key.
                return true;
            }
        }
        // Every other key reaches a keyboard frame by name too: the reference's key-down walk takes
        // its `arg1` from the table the binding chord uses, `chord::key_token` under the active
        // layout here, so the Key Bindings window stores the name the key's press dispatches by.
        // The gate is existence, not handling: a shown keyboard frame with an `OnKeyDown` swallows
        // the key whatever its script does. Consumption suppresses only the key's binding: `OnChar`
        // is a separate dispatcher, so the stack-split spinner still gets a digit its `OnKeyDown`
        // ate, and it is not a focus change, so it releases nothing held.
        else if named.is_none() {
            if let Some(token) = token {
                if lua!(|s| s.frame_key_input(&token.to_string())) {
                    eaten = true;
                }
            }
        }
        if let Some(name) = named {
            // An unconsumed press is not acted on here: ESCAPE's close ladder, TAB's targeting and
            // ENTER's chat open live in the key's binding (`crate::bindings`), which runs after
            // this handler and reads the capture gate.
            if last_lua!(|s| s.key_input(name)) {
                eaten = true;
            }
        } else if let Some(chord) = chord {
            // The gate is on the key, not the action: a gated arrow never reaches the box (the
            // reference's `return 0`), while HOME/END, which also make a `Move`, do.
            let gated_arrow = p.capture.arrows_fall_through
                && matches!(
                    ev.key_code,
                    KeyCode::ArrowLeft
                        | KeyCode::ArrowRight
                        | KeyCode::ArrowUp
                        | KeyCode::ArrowDown
                );
            match chord {
                keymap::Chord::Edit(action) if !gated_arrow => {
                    last_lua!(|s| s.editbox_action(action));
                }
                // Declined: the key falls through to its binding, which `bindings.rs` allows
                // because `arrows_fall_through` exempts exactly these four from the typing gate.
                keymap::Chord::Edit(_) => {}
                // Copy and cut need a selection, and a password box yields its mask run, never the
                // real text; paste sanitizes and inserts.
                keymap::Chord::Copy => {
                    if let Some(text) = lua!(|s| s.editbox_copy()) {
                        p.clipboard.write(self.wl_display, &text);
                    }
                }
                keymap::Chord::Cut => {
                    if let Some(text) = lua!(|s| s.editbox_cut()) {
                        p.clipboard.write(self.wl_display, &text);
                    }
                }
                keymap::Chord::Paste => {
                    if let Some(text) = p.clipboard.read(self.wl_display) {
                        last_lua!(|s| s.paste(&text));
                    }
                }
            }
        } else if !(sup || (ctrl && !alt)) {
            // Command-modified chars never insert (Cmd+L must not type "l"), but Ctrl+Alt passes:
            // that is AltGr, and macOS Option+letter arrives with only `alt`.
            if let Some(text) = &ev.text {
                // Same suppression as the named keys: the number row is a binding, so a digit typed
                // into a keyboard frame (the stack-split spinner) must not also fire an action.
                if last_lua!(|s| s.char_input(text)) {
                    eaten = true;
                }
            }
        }
        eaten
    }

    /// The pass's tail: the keyboard gate as the pass leaves it, and the errors its calls raised.
    pub(crate) fn finish(
        self,
        world: &mut World,
        inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
        locals: &mut UiLocals,
    ) {
        let mut p = inputs.get_mut(world);
        self.gate_keyboard(&mut p);
        locals.pointer = self.pointer;
        let mut script = self.script;
        let errors = script.take_errors();
        let tally = locals.error_tally.get(&script);
        for err in errors {
            tally.log("ui_script(input)", err);
        }
    }
}

/// The resources the input pass's UI half reads, for a harness built without the UI plugin.
#[cfg(test)]
pub(crate) fn init_ui_half(app: &mut App) {
    app.init_resource::<WheelNotches>()
        .init_resource::<PlayerUiHover>()
        .init_resource::<PlayerUiClickConsumed>()
        .init_resource::<crate::target::Hovered>()
        .init_resource::<crate::target::HoveredObject>()
        .insert_resource(crate::target::PickOcclusion::default())
        .init_resource::<super::SyntheticPointer>()
        .init_resource::<super::CapturePointerPinned>()
        .init_resource::<UiKeyboardCapture>()
        .init_non_send_resource::<HostClipboard>()
        .init_resource::<crate::bindings::LayoutNames>()
        .init_resource::<super::PointerOverUi>()
        .init_resource::<super::PointerOverUiPanel>();
}

/// `PointerOverUi = egui dev overlay ∨ player-UI hover`. No cinematic term: the hit test finds the
/// full-screen, mouse-enabled `CinematicFrame`.
pub(super) fn over_ui(egui: bool, hover: Option<u32>) -> bool {
    egui || hover.is_some()
}

/// The mouse entering relative mode as the word first holds a mouse bit (`0x512d60` at
/// `0x5fa275`), inside the call that set it: the world frame's relative bit is set (`0x4f5d30` at
/// `0x512d6d`), and the mouse focus moves to the world frame (`0x493fb0` at `0x512d7d`), which the
/// arbiter publishes as no frame hovered.
pub(crate) fn mouse_mode_relative(world: &mut World) {
    if let Some(mut relative) = world.get_resource_mut::<crate::target::WorldFrameRelative>() {
        relative.0 = true;
    }
    if crate::ui_script::safe_world::lend(world, UiScript::mouse_focus_to_world).is_none() {
        return;
    }
    if let Some(mut hover) = world.get_resource_mut::<PlayerUiHover>() {
        hover.0 = None;
    }
    let egui = world
        .get_resource::<super::EguiPointerOver>()
        .is_some_and(|e| e.0);
    if let Some(mut over) = world.get_resource_mut::<super::PointerOverUi>() {
        over.0 = over_ui(egui, None);
    }
    if let Some(mut panel) = world.get_resource_mut::<super::PointerOverUiPanel>() {
        panel.0 = over_ui(egui, None);
    }
}

/// The mouse back in normal mode as a clear lets go of the word's last mouse bit (`0x512dc0` at
/// `0x5fa569`), inside its call, in its order: the world frame's relative bit clears (`0x4f5d20` at
/// `0x512dca`), the layer update's hover repick is armed (`0x512dd8`), then the cursor shows and
/// the OS mouse mode returns to normal ([`crate::player::camera::cursor_to_normal_in_call`]).
pub(crate) fn mouse_mode_normal(world: &mut World) {
    if let Some(mut relative) = world.get_resource_mut::<crate::target::WorldFrameRelative>() {
        relative.0 = false;
    }
    crate::ui_script::safe_world::lend(world, UiScript::request_hover_repick);
    crate::player::camera::cursor_to_normal_in_call(world);
}

/// The pointer arbiter's two outputs, the panel bit the same answer; the dev half is optional.
fn arbitrate(p: &mut UiInputParams) {
    p.over.0 = over_ui(p.egui.as_ref().is_some_and(|e| e.0), p.pointer.hover.0);
    p.panel.0 = p.over.0;
}

/// The editing keys a keyboard frame gets by name before their chord runs.
fn frame_key_name(code: KeyCode) -> Option<&'static str> {
    Some(match code {
        KeyCode::Backspace => "BACKSPACE",
        KeyCode::Delete => "DELETE",
        KeyCode::ArrowLeft => "LEFT",
        KeyCode::ArrowRight => "RIGHT",
        KeyCode::ArrowUp => "UP",
        KeyCode::ArrowDown => "DOWN",
        KeyCode::Home => "HOME",
        KeyCode::End => "END",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollUnit};

    fn wheel_pane() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(1024.0, 768.0);
        s.run(
            r#"
            local f = CreateFrame("Frame", "WheelProbe")
            f:SetWidth(200) f:SetHeight(200) f:SetPoint("CENTER", nil, "CENTER", 0, 0)
            f:EnableMouseWheel(true)
            f:SetScript("OnMouseWheel", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9)
                WheelCalls = (WheelCalls or 0) + 1
                WheelSum = (WheelSum or 0) + arg1
            end)
            f:Show()
            "#,
        )
        .unwrap();
        s.resolve();
        s
    }

    fn calls(s: &UiScript) -> (i64, f64) {
        s.eval::<(Option<i64>, Option<f64>)>("return WheelCalls, WheelSum")
            .map(|(c, v)| (c.unwrap_or(0), v.unwrap_or(0.0)))
            .unwrap()
    }

    fn frame_of(unit: MouseScrollUnit, dy: f32) -> AccumulatedMouseScroll {
        AccumulatedMouseScroll {
            unit,
            delta: Vec2::new(0.0, dy),
        }
    }

    #[test]
    fn a_trackpad_trickle_fires_only_the_notches_it_adds_up_to() {
        let mut s = wheel_pane();
        let mut notches = WheelNotches::default();
        let step = MouseScrollUnit::SCROLL_UNIT_CONVERSION_FACTOR / 10.0;
        for _ in 0..10 {
            feed_wheel(
                &mut s,
                &mut notches,
                512.0,
                384.0,
                &frame_of(MouseScrollUnit::Pixel, step),
            );
        }
        let (n, sum) = calls(&s);
        assert!(
            n <= 1,
            "ten frames adding up to one line fired {n} wheel calls (sum {sum})"
        );
        assert!(sum <= 1.0, "…and they may move at most one notch: {sum}");
    }

    /// Every button 1.12's frames take reaches the UI, under the name its binding chord agrees
    /// with, so the Key Bindings page binds mouse 4 and 5 from a click.
    #[test]
    fn the_ui_takes_all_five_buttons_under_the_chords_names() {
        let names: Vec<&str> = UI_MOUSE_BUTTONS.iter().map(|(_, n)| *n).collect();
        assert_eq!(
            names,
            [
                "LeftButton",
                "RightButton",
                "MiddleButton",
                "Button4",
                "Button5"
            ]
        );
        for (i, (button, _)) in UI_MOUSE_BUTTONS.iter().enumerate() {
            let chord = crate::bindings::chord::Chord::parse(&format!("BUTTON{}", i + 1));
            assert_eq!(
                chord.map(|c| c.key),
                Some(crate::bindings::chord::BindKey::Mouse(*button)),
                "BUTTON{} is {button:?}",
                i + 1
            );
        }
    }

    #[test]
    fn a_line_notch_fires_once() {
        let mut s = wheel_pane();
        let mut notches = WheelNotches::default();
        feed_wheel(
            &mut s,
            &mut notches,
            512.0,
            384.0,
            &frame_of(MouseScrollUnit::Line, 1.0),
        );
        assert_eq!(calls(&s), (1, 1.0));
        feed_wheel(
            &mut s,
            &mut notches,
            512.0,
            384.0,
            &frame_of(MouseScrollUnit::Line, -1.0),
        );
        assert_eq!(calls(&s), (2, 0.0), "and the other way is a notch down");
    }
}
