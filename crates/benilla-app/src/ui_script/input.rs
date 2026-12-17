//! The player-UI input pass: [`feed_ui_input`] feeds mouse and keyboard events into the UI engine
//! against the rects the last [`super::extract::tick_script`] resolved, the ones on screen.

use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::AccumulatedMouseScroll;
use bevy::input::ButtonState;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use benilla_ui::script::UiScript;

use super::{CursorPayloadHeld, PlayerUiClickConsumed, PlayerUiHover, UiKeyboardCapture};
use crate::bindings::WheelNotches;
use crate::textinput::{self, keymap, HostClipboard};

/// The pointer-side state [`feed_ui_input`] reads and writes. The world pick reads last frame's
/// hover and occlusion ray, since the target chain runs after this pass; one frame of staleness is
/// within the pick's tolerance.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PointerFeed<'w> {
    hover: ResMut<'w, PlayerUiHover>,
    click_consumed: ResMut<'w, PlayerUiClickConsumed>,
    hovered: Res<'w, crate::target::Hovered>,
    hovered_object: Res<'w, crate::target::HoveredObject>,
    occlusion: Res<'w, crate::target::PickOcclusion>,
    payload_held: ResMut<'w, CursorPayloadHeld>,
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
    scroll: &AccumulatedMouseScroll,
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

/// What [`feed_ui_input`] reads and writes between its calls into the engine.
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
    buttons: Res<'w, ButtonInput<MouseButton>>,
    // The wheel travel and its carried notch fraction.
    scroll: Res<'w, AccumulatedMouseScroll>,
    notches: ResMut<'w, WheelNotches>,
    pointer: PointerFeed<'w>,
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    capture: ResMut<'w, UiKeyboardCapture>,
    // The pasteboard the clipboard chords use.
    clipboard: NonSendMut<'w, HostClipboard>,
    // The characters the active layout makes, which name a key for a keyboard frame.
    layout: Res<'w, crate::bindings::LayoutNames>,
    // The clock read as the pass takes each event, stored as its time (`0x868d77`, `0xb499a4`).
    clock: crate::async_clock::AsyncClock<'w>,
    event_time: ResMut<'w, crate::async_clock::InputEventTime>,
    // Each event's stamp, kept for the binding dispatch's take of the same event (`0x868da9`).
    stamps: ResMut<'w, crate::async_clock::InputStamps>,
    // A pointer move this frame is an input event too (`0x49461e`, `0x494775`).
    motion: Res<'w, bevy::input::mouse::AccumulatedMouseMotion>,
}

/// Feeds cursor, buttons, wheel and keys into the UI engine, publishing [`PlayerUiHover`] (the
/// pointer arbiter yields to the UI) and [`UiKeyboardCapture`] (a key a box or frame ate never
/// fires its binding). Runs first in [`super::UiPress`], before the binding dispatch,
/// `WorldStage::Input` and every key reader.
///
/// Exclusive: each call into the engine runs with the `World` lent, so the script calls a click or
/// a key makes apply inside it, and no parameter is held across it.
pub(crate) fn feed_ui_input(
    world: &mut World,
    inputs: &mut bevy::ecs::system::SystemState<UiInputParams>,
    mut error_tally: Local<super::VmMemo<super::ScriptErrorTally>>,
    mut was_looking: Local<bool>,
) {
    let looking = world
        .get_resource::<crate::player::CameraControl>()
        .is_some_and(crate::player::CameraControl::is_looking);
    let returned_to_normal_mouse = *was_looking && !looking;
    *was_looking = looking;
    let script = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share);
    let mut p = inputs.get_mut(world);
    p.stamps.clear();
    let world_pick = p.pointer.world_pick();
    // The OS pointer is not ours while a probe drives a gesture through the real pointer path or a
    // capture pins it: skip the mouse half whole, else-arm included, whose `pointer_left_window`
    // would disarm the probe's gesture between its press and release.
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
    let (Some(script), Some((focused, cursor, height, wl_display))) = (script, window) else {
        p.capture.typing = false;
        p.capture.arrows_fall_through = false;
        p.capture.consumed.clear();
        p.pointer.payload_held.0 = false;
        return;
    };
    let keys = p.keys.clone();
    let buttons = p.buttons.clone();
    // One call into the engine with the `World` lent.
    macro_rules! lua {
        (|$s:ident| $body:expr) => {
            crate::ui_script::safe_world::lua!(world, inputs, p, |$s| $body)
                .expect("the VM is held")
        };
    }
    // ── Modifiers ── before the mouse feed, so a click's `IsShiftKeyDown` sees the click's state.
    // Each side apart, the reference's key word (`[0xbeadd8]+0x130`).
    let modifier_keys = [
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::AltLeft,
        KeyCode::AltRight,
    ]
    .iter()
    .enumerate()
    .fold(0u8, |bits, (i, k)| bits | u8::from(keys.pressed(*k)) << i);
    lua!(|s| {
        s.set_modifier_keys(modifier_keys);
        s.set_window_focused(focused);
        // Mouse mode returning to normal arms a hover repick (`0x512dd8`).
        if returned_to_normal_mouse {
            s.request_hover_repick();
        }
    });
    let (shift, ctrl, alt) = (
        modifier_keys & 0x3 != 0,
        modifier_keys & 0xc != 0,
        modifier_keys & 0x30 != 0,
    );
    // A pointer move, the cursor's or a relative one under mouse look, is an event of the pass.
    if p.motion.delta != Vec2::ZERO {
        p.event_time.0 = p.clock.now();
    }
    // ── Mouse ── A cursor off the window skips only the mouse feed.
    // The headless hover probe's aim stands in for a missing cursor, so `PointerOverUi` rises and
    // falls over a panel in an automated run as it does for a person; a real pointer always wins.
    if let Some(cursor) = cursor
        .or_else(crate::target::hover_probe_point)
        .filter(|_| !synthetic)
    {
        // The window cursor is logical px, y-down from the top left; the root is y-up and 768
        // units high: flip through the window height, then undo the extract seam's scale.
        let seam = super::seam_scale(height);
        let (x, y) = (cursor.x / seam, (height - cursor.y) / seam);
        // `WOW_HIT_COST=1` meters this call's per-frame hit-test rebuild, one line a second.
        static HIT_COST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let metering =
            *HIT_COST.get_or_init(|| std::env::var("WOW_HIT_COST").as_deref() == Ok("1"));
        let t0 = metering.then(std::time::Instant::now);
        // The world frame is mouse-enabled, so an addon's handlers can hover it, but its hit is
        // the world's: camera look, world clicks and hover targeting stay live over it.
        p.pointer.hover.0 = lua!(|s| s.mouse_move(x, y)).filter(|id| !script.is_world_frame(*id));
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
                    "[hit-cost] mouse_move_us/frame={:.1} frames={n}",
                    us as f64 / n.max(1) as f64
                );
            }
        }
        for (btn, name) in UI_MOUSE_BUTTONS {
            if buttons.just_pressed(btn) {
                let at = p.clock.now();
                p.event_time.0 = p
                    .stamps
                    .stamp(crate::async_clock::TakenEvent::Button(btn, true), || at);
                // A payload over terrain or the sky claims the click: those legs prompt, not select.
                if btn == MouseButton::Left && p.pointer.hover.0.is_none() {
                    use benilla_ui::script::WorldPick;
                    p.pointer.click_consumed.0 =
                        matches!(world_pick, WorldPick::Terrain | WorldPick::Nothing)
                            && script.cursor_payload().is_some();
                }
                lua!(|s| s.mouse_button(x, y, name, true));
            }
            if buttons.just_released(btn) {
                let at = p.clock.now();
                p.event_time.0 = p
                    .stamps
                    .stamp(crate::async_clock::TakenEvent::Button(btn, false), || at);
                lua!(|s| s.mouse_button(x, y, name, false));
            }
        }
        let scroll = (p.scroll.unit, p.scroll.delta.y);
        let whole = p
            .notches
            .feed(crate::bindings::wheel_lines(scroll.0, scroll.1));
        if whole != 0 {
            let at = p.clock.now();
            p.event_time.0 = p.stamps.stamp(crate::async_clock::TakenEvent::Wheel, || at);
        }
        lua!(|s| wheel_notches(s, whole, x, y));
    } else if !synthetic {
        // The OS pointer left: leave the hovered frame once, and disarm any press or drag every
        // frame, since no release ends it and a stale gesture would fire on re-entry.
        if p.pointer.hover.0.take().is_some() {
            lua!(|s| s.mouse_move(f32::MIN, f32::MIN));
        }
        lua!(|s| s.pointer_left_window());
    }

    // ── Keyboard capture gate ── read after the mouse feed (a click may have just focused a box)
    // and before the keys (an Escape that clears focus still counts as captured this frame).
    p.capture.typing = script.has_keyboard_focus();
    p.capture.consumed.clear();
    // ── The alt-arrow exemption ────────────────────────────────────────────────────────────────
    // An EditBox in alt-arrow mode (`ignoreArrows`, set on the chat box at `ChatFrame.xml:21`)
    // passes the arrows on unless ALT is held: its handler returns 0 and the binding runs at
    // the world frame; a focused box swallows any other key.
    p.capture.arrows_fall_through = !alt && script.editbox_alt_arrow_mode();

    // ── Keyboard → VM ── box-event keys go to `key_input` by name, editing keys through the
    // per-OS chord table as an `EditAction` or a clipboard operation (the macOS NSPasteboard
    // needs this main-thread system), the rest to `char_input`. Repeats arrive as `Pressed`.
    let sup = keys.pressed(KeyCode::SuperLeft) || keys.pressed(KeyCode::SuperRight);
    let mods = keymap::Mods {
        shift,
        ctrl,
        alt,
        sup,
    };
    let mac = cfg!(target_os = "macos");
    let events: Vec<(KeyboardInput, usize)> = p
        .keyboard
        .read_with_id()
        .map(|(ev, id)| (ev.clone(), id.id))
        .collect();
    for (ev, id) in &events {
        let at = p.clock.now();
        p.event_time.0 = p
            .stamps
            .stamp(crate::async_clock::TakenEvent::Key(*id), || at);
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
                lua!(|s| s.key_up(&name));
            }
            continue;
        }
        // Dispatched unconditionally: unfocused, they fall through to the camera and turn keys.
        let chord = keymap::chord(ev.key_code, token, mods, mac);
        // A keyboard frame gets these by name before their chord runs (a dialog needs BACKSPACE);
        // `frame_key_input` declines at a focused box, so no frame steals its editing keys. `true`
        // suppresses the chord and the key's binding (the reference's existence gate).
        let frame_named = frame_key_name(ev.key_code);
        if let Some(name) = frame_named {
            if lua!(|s| s.frame_key_input(name)) {
                // Not `typing`: a frame eating one key is not a box taking focus, and treating it
                // as one would stop a held movement key.
                p.capture.consumed.push(ev.key_code);
                continue;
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
                    p.capture.consumed.push(ev.key_code);
                }
            }
        }
        if let Some(name) = named {
            // An unconsumed press is not acted on here: ESCAPE's close ladder, TAB's targeting and
            // ENTER's chat open live in the binding dispatch (`crate::bindings`), which runs after
            // this pass and reads the capture gate.
            if lua!(|s| s.key_input(name)) {
                p.capture.consumed.push(ev.key_code);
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
                    lua!(|s| s.editbox_action(action));
                }
                // Declined: the key falls through to its binding, which `bindings.rs` allows
                // because `arrows_fall_through` exempts exactly these four from the typing gate.
                keymap::Chord::Edit(_) => {}
                // Copy and cut need a selection, and a password box yields its mask run, never the
                // real text; paste sanitizes and inserts.
                keymap::Chord::Copy => {
                    if let Some(text) = lua!(|s| s.editbox_copy()) {
                        p.clipboard.write(wl_display, &text);
                    }
                }
                keymap::Chord::Cut => {
                    if let Some(text) = lua!(|s| s.editbox_cut()) {
                        p.clipboard.write(wl_display, &text);
                    }
                }
                keymap::Chord::Paste => {
                    if let Some(text) = p.clipboard.read(wl_display) {
                        lua!(|s| s.paste(&text));
                    }
                }
            }
        } else if !(sup || (ctrl && !alt)) {
            // Command-modified chars never insert (Cmd+L must not type "l"), but Ctrl+Alt passes:
            // that is AltGr, and macOS Option+letter arrives with only `alt`.
            if let Some(text) = &ev.text {
                // Same suppression as the named keys: the number row is a binding, so a digit typed
                // into a keyboard frame (the stack-split spinner) must not also fire an action.
                if lua!(|s| s.char_input(text)) {
                    p.capture.consumed.push(ev.key_code);
                }
            }
        }
    }

    // The payload-held mirror, written last so a same-frame pickup or ESC clear shows: the
    // Send-side view the world-click deselect gates on.
    p.pointer.payload_held.0 = script.cursor_payload().is_some();

    let mut script = script;
    let errors = script.take_errors();
    let tally = error_tally.get(&script);
    for err in errors {
        tally.log("ui_script(input)", err);
    }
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
    use bevy::input::mouse::MouseScrollUnit;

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
