//! The chord codec: Bevy input to and from the binding strings `[ALT-][CTRL-][SHIFT-]<TOKEN>`.
//! These strings are what the table stores, the window shows and the files save; a press matches by
//! equality, then by each subset of its modifiers ([`Chord::reductions`]).
//!
//! Prefix order is ALT-CTRL-SHIFT (`Blizzard_BindingUI.lua:176-182`), and it orders the subsets.
//! Super/Cmd is not a binding modifier, so a chord never carries it; that a press with it held runs
//! nothing is `crate::runtime::bindings`'s deviation.

use std::fmt;

use bevy::input::mouse::MouseButton;
use bevy::prelude::KeyCode;

use super::layout::{LayoutName, LayoutNames};

/// A key's 1.12 name: one character (`Z`, `1`, `ù`), or a word from the reference's name table
/// (`F1`, `NUMPAD7`, `SPACE`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum KeyName {
    Char(char),
    Word(&'static str),
}

impl fmt::Display for KeyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyName::Char(c) => write!(f, "{c}"),
            KeyName::Word(w) => f.write_str(w),
        }
    }
}

/// A bindable base input: a keyboard key by its 1.12 name, a mouse button, or one wheel direction.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum BindKey {
    Key(KeyName),
    Mouse(MouseButton),
    WheelUp,
    WheelDown,
}

/// One parsed binding chord: the modifier set and the base input, matched by equality.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Chord {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub key: BindKey,
}

impl Chord {
    /// The chord and its modifier reductions in the key lookup's order (`0x5622e0`): every subset of
    /// the held modifiers, the first of them the lowest bit, from all down to the bare key.
    pub(crate) fn reductions(self) -> Vec<Chord> {
        const MASKS: [&[u8]; 4] = [&[0], &[1, 0], &[3, 2, 1, 0], &[7, 6, 5, 3, 4, 2, 1, 0]];
        let held: Vec<u8> = [(self.alt, 0), (self.ctrl, 1), (self.shift, 2)]
            .into_iter()
            .filter_map(|(on, bit)| on.then_some(bit))
            .collect();
        MASKS[held.len()]
            .iter()
            .map(|&mask| {
                let has = |bit: u8| {
                    held.iter()
                        .enumerate()
                        .any(|(j, &b)| b == bit && mask & (1 << j) != 0)
                };
                Chord {
                    alt: has(0),
                    ctrl: has(1),
                    shift: has(2),
                    key: self.key,
                }
            })
            .collect()
    }

    /// Parse a canonical chord string (`"CTRL--"` is Ctrl+minus); an unknown base token is `None`,
    /// held in the table but never pressable.
    pub(crate) fn parse(s: &str) -> Option<Chord> {
        let (mut alt, mut ctrl, mut shift) = (false, false, false);
        let mut rest = s;
        loop {
            if let Some(r) = rest.strip_prefix("ALT-") {
                alt = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("CTRL-") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("SHIFT-") {
                shift = true;
                rest = r;
            } else {
                break;
            }
        }
        Some(Chord {
            alt,
            ctrl,
            shift,
            key: token_key(rest)?,
        })
    }
}

/// The name of one of the six modifier keys (`0x4f5fb0`), which binds nothing alone.
pub(crate) fn modifier_name(k: KeyCode) -> Option<&'static str> {
    Some(match k {
        KeyCode::ShiftLeft => "LSHIFT",
        KeyCode::ShiftRight => "RSHIFT",
        KeyCode::ControlLeft => "LCTRL",
        KeyCode::ControlRight => "RCTRL",
        KeyCode::AltLeft => "LALT",
        KeyCode::AltRight => "RALT",
        _ => return None,
    })
}

/// The name a key press gets (`0x4f5fb0`): a letter, digit or punctuation key what the active
/// layout names it ([`LayoutNames`]), every other key its fixed name. `None` for a key the
/// reference names `UNKNOWN` or drops, and for the modifiers, which are only prefixes (the
/// reference's ignored-key test). Both Enters are `ENTER`.
pub(crate) fn key_token(k: KeyCode, layout: &LayoutNames) -> Option<KeyName> {
    match layout.name(k) {
        // The lookup folds `a`-`z` up, so Turkish `VK_OEM_7`'s `i` is `I`'s key.
        Some(LayoutName::Char(c)) => Some(KeyName::Char(c.to_ascii_uppercase())),
        Some(LayoutName::Dropped) => None,
        None => fixed_name(k),
    }
}

/// The fixed half of the reference's Windows key table, and the Mac table: every key no layout
/// names ([`super::layout::position`]).
fn fixed_name(k: KeyCode) -> Option<KeyName> {
    use KeyCode::*;
    use KeyName::Word;
    Some(match k {
        F1 => Word("F1"),
        F2 => Word("F2"),
        F3 => Word("F3"),
        F4 => Word("F4"),
        F5 => Word("F5"),
        F6 => Word("F6"),
        F7 => Word("F7"),
        F8 => Word("F8"),
        F9 => Word("F9"),
        F10 => Word("F10"),
        F11 => Word("F11"),
        F12 => Word("F12"),
        // On a Mac F13 is print-screen: the Mac key table maps keycode `0x69` to `0x212`,
        // `PRINTSCREEN`, and macOS has no PrintScreen keycode.
        #[cfg(target_os = "macos")]
        F13 => Word("PRINTSCREEN"),
        // The key-string check accepts `F` + any digits and the Mac table maps keycode `0x6A` to
        // `F16` (`0x30d`). Deviation: the Windows key table stops at `VK_F12` and drops later
        // F-keys; they are named here so a stored `F13`-`F24` can be pressed.
        #[cfg(not(target_os = "macos"))]
        F13 => Word("F13"),
        // On a Mac F14 and F15 are ScrollLock and Pause: keycodes `0x6B` and `0x71` map to
        // `0x210` and `0x211`, which the namer calls `UNKNOWN`, so they stay unbindable there.
        #[cfg(not(target_os = "macos"))]
        F14 => Word("F14"),
        #[cfg(not(target_os = "macos"))]
        F15 => Word("F15"),
        F16 => Word("F16"),
        F17 => Word("F17"),
        F18 => Word("F18"),
        F19 => Word("F19"),
        F20 => Word("F20"),
        F21 => Word("F21"),
        F22 => Word("F22"),
        F23 => Word("F23"),
        F24 => Word("F24"),
        Space => Word("SPACE"),
        Tab => Word("TAB"),
        Enter | NumpadEnter => Word("ENTER"),
        Escape => Word("ESCAPE"),
        Backspace => Word("BACKSPACE"),
        Insert => Word("INSERT"),
        Delete => Word("DELETE"),
        Home => Word("HOME"),
        End => Word("END"),
        PageUp => Word("PAGEUP"),
        PageDown => Word("PAGEDOWN"),
        ArrowUp => Word("UP"),
        ArrowDown => Word("DOWN"),
        ArrowLeft => Word("LEFT"),
        ArrowRight => Word("RIGHT"),
        Numpad0 => Word("NUMPAD0"),
        Numpad1 => Word("NUMPAD1"),
        Numpad2 => Word("NUMPAD2"),
        Numpad3 => Word("NUMPAD3"),
        Numpad4 => Word("NUMPAD4"),
        Numpad5 => Word("NUMPAD5"),
        Numpad6 => Word("NUMPAD6"),
        Numpad7 => Word("NUMPAD7"),
        Numpad8 => Word("NUMPAD8"),
        Numpad9 => Word("NUMPAD9"),
        NumpadAdd => Word("NUMPADPLUS"),
        NumpadSubtract => Word("NUMPADMINUS"),
        NumpadDivide => Word("NUMPADDIVIDE"),
        NumpadMultiply => Word("NUMPADMULTIPLY"),
        NumpadDecimal => Word("NUMPADDECIMAL"),
        // The Mac keypad's `=`: the namer's `0x30c`, and in the key-string check's table.
        NumpadEqual => Word("NUMPADEQUALS"),
        NumLock => Word("NUMLOCK"),
        PrintScreen => Word("PRINTSCREEN"),
        // No ScrollLock or Pause: the namer calls `0x210`/`0x211` `UNKNOWN`, and the key-string
        // check has neither name.
        CapsLock => Word("CAPSLOCK"),
        _ => return None,
    })
}

/// Fold the keys the reference gives one code (`NumpadEnter` → `Enter`, both `0x201`), so the
/// pressed-key list and a latch treat them as one key.
pub(crate) fn normalize_key(k: KeyCode) -> KeyCode {
    match k {
        KeyCode::NumpadEnter => KeyCode::Enter,
        other => other,
    }
}

/// `BUTTON6` to `BUTTON20`, indexed by `Other(n) - 5`: the reference names further buttons
/// `BUTTON<n>` (a bit-scan fallback), and winit passes the platform's button number, so the sixth
/// button is `Other(5)`.
const EXTRA_BUTTONS: &[&str] = &[
    "BUTTON6", "BUTTON7", "BUTTON8", "BUTTON9", "BUTTON10", "BUTTON11", "BUTTON12", "BUTTON13",
    "BUTTON14", "BUTTON15", "BUTTON16", "BUTTON17", "BUTTON18", "BUTTON19", "BUTTON20",
];

/// Token to base input: the inverse of [`key_token`], the mouse buttons and the wheel pair.
/// BUTTON4 is winit's `Back` and BUTTON5 its `Forward`: the reference turns `WM_XBUTTON*` with
/// `XBUTTON1`, the rear thumb button, into button bit `0x08` and `XBUTTON2` into `0x10`
/// (`0x869542`), named BUTTON4 and BUTTON5 (`0x55e3c0`), Button4 and Button5 in the UI
/// (`0x96f530`); winit maps them (and X11's buttons 8 and 9) to `Back` and `Forward`.
fn token_key(t: &str) -> Option<BindKey> {
    use KeyCode::*;
    if let Some(b) = match t {
        "BUTTON1" => Some(MouseButton::Left),
        "BUTTON2" => Some(MouseButton::Right),
        "BUTTON3" => Some(MouseButton::Middle),
        "BUTTON4" => Some(MouseButton::Back),
        "BUTTON5" => Some(MouseButton::Forward),
        _ => EXTRA_BUTTONS
            .iter()
            .position(|n| *n == t)
            .and_then(|i| u16::try_from(i + 5).ok())
            .map(MouseButton::Other),
    } {
        return Some(BindKey::Mouse(b));
    }
    match t {
        "MOUSEWHEELUP" => return Some(BindKey::WheelUp),
        "MOUSEWHEELDOWN" => return Some(BindKey::WheelDown),
        _ => {}
    }
    // One character: what a layout names some key, which the namer writes as UTF-8 (its
    // `[0x21, 0xff]` arm). [`key_token`] folds `a`-`z` up as the lookup does, so a lowercase letter
    // is no press's name.
    let mut chars = t.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let pressable = !c.is_control() && !c.is_whitespace() && !c.is_ascii_lowercase();
        return pressable.then_some(BindKey::Key(KeyName::Char(c)));
    }
    let k = match t {
        "F1" => F1,
        "F2" => F2,
        "F3" => F3,
        "F4" => F4,
        "F5" => F5,
        "F6" => F6,
        "F7" => F7,
        "F8" => F8,
        "F9" => F9,
        "F10" => F10,
        "F11" => F11,
        "F12" => F12,
        "F13" => F13,
        "F14" => F14,
        "F15" => F15,
        "F16" => F16,
        "F17" => F17,
        "F18" => F18,
        "F19" => F19,
        "F20" => F20,
        "F21" => F21,
        "F22" => F22,
        "F23" => F23,
        "F24" => F24,
        "SPACE" => Space,
        "TAB" => Tab,
        "ENTER" => Enter,
        "ESCAPE" => Escape,
        "BACKSPACE" => Backspace,
        "INSERT" => Insert,
        "DELETE" => Delete,
        "HOME" => Home,
        "END" => End,
        "PAGEUP" => PageUp,
        "PAGEDOWN" => PageDown,
        "UP" => ArrowUp,
        "DOWN" => ArrowDown,
        "LEFT" => ArrowLeft,
        "RIGHT" => ArrowRight,
        "NUMPAD0" => Numpad0,
        "NUMPAD1" => Numpad1,
        "NUMPAD2" => Numpad2,
        "NUMPAD3" => Numpad3,
        "NUMPAD4" => Numpad4,
        "NUMPAD5" => Numpad5,
        "NUMPAD6" => Numpad6,
        "NUMPAD7" => Numpad7,
        "NUMPAD8" => Numpad8,
        "NUMPAD9" => Numpad9,
        "NUMPADPLUS" => NumpadAdd,
        "NUMPADMINUS" => NumpadSubtract,
        "NUMPADDIVIDE" => NumpadDivide,
        "NUMPADMULTIPLY" => NumpadMultiply,
        "NUMPADDECIMAL" => NumpadDecimal,
        "NUMPADEQUALS" => NumpadEqual,
        "NUMLOCK" => NumLock,
        "PRINTSCREEN" => PrintScreen,
        "CAPSLOCK" => CapsLock,
        _ => return None,
    };
    // Only a name the namer gives on this platform: on a Mac, F13-F15 are other keys.
    match fixed_name(k) {
        Some(name @ KeyName::Word(w)) if w == t => Some(BindKey::Key(name)),
        _ => None,
    }
}

#[cfg(test)]
mod reduction_tests {
    use super::*;

    /// `0x5622e0`: the masks 7, 6, 5, 3, 4, 2, 1, 0 over ALT, CTRL and SHIFT.
    #[test]
    fn a_chord_reduces_through_every_subset_of_its_modifiers() {
        let chord = Chord::parse("ALT-CTRL-SHIFT-Z").unwrap();
        let want = [
            "ALT-CTRL-SHIFT-Z",
            "CTRL-SHIFT-Z",
            "ALT-SHIFT-Z",
            "ALT-CTRL-Z",
            "SHIFT-Z",
            "CTRL-Z",
            "ALT-Z",
            "Z",
        ]
        .map(|k| Chord::parse(k).unwrap());
        assert_eq!(chord.reductions(), want);
        assert_eq!(Chord::parse("Z").unwrap().reductions().len(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ties this namer to the engine's key-string check: every chord the install's
    /// `WTF\DefaultBindings.wtf` ships is a key string it accepts and a chord the dispatcher can
    /// press, and one key of each token shape, since `KeyCode` cannot be enumerated.
    #[test]
    fn every_token_the_codec_names_is_one_setbinding_accepts() {
        use benilla_ui::script::keybind::normalize_binding_key;
        let defaults = crate::ui_host::script::default_bindings();
        if benilla_formats::wow_data().is_some() {
            assert!(
                defaults.len() > 100,
                "the install's defaults: {}",
                defaults.len()
            );
        }
        for (default, command) in &defaults {
            assert_eq!(
                normalize_binding_key(default).as_deref(),
                Some(default.as_str()),
                "the default chord '{default}' ({command}) is not a bindable key string"
            );
            assert!(
                Chord::parse(default).is_some(),
                "{command}: default '{default}' does not parse"
            );
        }
        let us = LayoutNames::default();
        for k in [
            KeyCode::KeyW,
            KeyCode::Digit0,
            KeyCode::F1,
            KeyCode::F12,
            KeyCode::Numpad7,
            KeyCode::NumpadAdd,
            KeyCode::NumpadDecimal,
            KeyCode::ArrowUp,
            KeyCode::Space,
            KeyCode::Enter,
            KeyCode::Escape,
            KeyCode::Backspace,
            KeyCode::Tab,
            KeyCode::Insert,
            KeyCode::Delete,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::NumLock,
            KeyCode::CapsLock,
            KeyCode::PrintScreen,
            KeyCode::Minus,
            KeyCode::Equal,
            KeyCode::BracketLeft,
            KeyCode::Backslash,
            KeyCode::Semicolon,
            KeyCode::Quote,
            KeyCode::Comma,
            KeyCode::Period,
            KeyCode::Slash,
            KeyCode::Backquote,
        ] {
            let token = key_token(k, &us).expect("named").to_string();
            assert!(
                normalize_binding_key(&token).is_some(),
                "{k:?} names '{token}', which SetBinding refuses"
            );
        }
        for token in [
            "BUTTON1", "BUTTON2", "BUTTON3", "BUTTON4", "BUTTON5", "BUTTON20",
        ] {
            assert!(token_key(token).is_some(), "'{token}' names no button");
            assert!(normalize_binding_key(token).is_some(), "'{token}'");
        }
        for token in ["MOUSEWHEELUP", "MOUSEWHEELDOWN"] {
            assert!(normalize_binding_key(token).is_some());
        }
        // The reference's namer calls these `UNKNOWN` (`0x210`/`0x211`).
        assert_eq!(key_token(KeyCode::ScrollLock, &us), None);
        assert_eq!(key_token(KeyCode::Pause, &us), None);
    }

    /// The validator's accept set is infinite, so this covers the tokens a real keyboard or mouse
    /// has; `F25`, `BUTTON21` and `NUMPAD11` stay unpressable, as no such key exists.
    #[test]
    fn every_token_setbinding_accepts_for_a_real_key_is_one_the_codec_can_press() {
        use benilla_ui::script::keybind::normalize_binding_key;

        let mut tokens: Vec<String> = Vec::new();
        tokens.extend((1..=24).map(|n| format!("F{n}")));
        // On a Mac F13 is print-screen and F14/F15 are the unbindable ScrollLock and Pause.
        if cfg!(target_os = "macos") {
            tokens.retain(|t| !matches!(t.as_str(), "F13" | "F14" | "F15"));
        }
        tokens.extend((0..=9).map(|n| format!("NUMPAD{n}")));
        tokens.extend((1..=20).map(|n| format!("BUTTON{n}")));
        tokens.extend(
            [
                "SPACE",
                "NUMPADPLUS",
                "NUMPADMINUS",
                "NUMPADMULTIPLY",
                "NUMPADDIVIDE",
                "NUMPADDECIMAL",
                "NUMPADEQUALS",
                "ESCAPE",
                "ENTER",
                "BACKSPACE",
                "TAB",
                "LEFT",
                "UP",
                "RIGHT",
                "DOWN",
                "INSERT",
                "DELETE",
                "HOME",
                "END",
                "PAGEUP",
                "PAGEDOWN",
                "NUMLOCK",
                "CAPSLOCK",
                "PRINTSCREEN",
                "MOUSEWHEELDOWN",
                "MOUSEWHEELUP",
            ]
            .map(str::to_string),
        );
        tokens.extend(
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-=[]\\;',./`"
                .chars()
                .map(String::from),
        );

        for token in tokens {
            assert_eq!(
                normalize_binding_key(&token).as_deref(),
                Some(token.as_str()),
                "the test's own list has a token SetBinding refuses: '{token}'"
            );
            assert!(
                Chord::parse(&token).is_some(),
                "'{token}' is a key SetBinding stores and this codec cannot press"
            );
        }
    }

    #[test]
    fn the_codec_round_trips_every_keyboard_token() {
        let us = LayoutNames::default();
        let mut checked = 0;
        for k in [
            KeyCode::KeyW,
            KeyCode::Digit0,
            KeyCode::F11,
            KeyCode::Space,
            KeyCode::NumLock,
            KeyCode::NumpadDivide,
            KeyCode::ArrowUp,
            KeyCode::Minus,
            KeyCode::Backquote,
            KeyCode::Quote,
        ] {
            let name = key_token(k, &us).unwrap();
            assert_eq!(
                token_key(&name.to_string()),
                Some(BindKey::Key(name)),
                "token {name}"
            );
            checked += 1;
        }
        assert_eq!(checked, 10);
        let enter = Some(KeyName::Word("ENTER"));
        assert_eq!(key_token(KeyCode::NumpadEnter, &us), enter);
        assert_eq!(key_token(KeyCode::Enter, &us), enter);
        assert_eq!(token_key("ENTER"), enter.map(BindKey::Key));
    }

    /// macOS has no `PrintScreen`, so capture and dispatch must both read F13 as `PRINTSCREEN`.
    #[cfg(target_os = "macos")]
    #[test]
    fn f13_is_print_screen_on_a_mac() {
        let name = key_token(KeyCode::F13, &LayoutNames::default());
        assert_eq!(name, Some(KeyName::Word("PRINTSCREEN")));
        assert_eq!(
            token_key("PRINTSCREEN"),
            name.map(BindKey::Key),
            "a chord parsed from the shipped default matches an F13 press"
        );
        assert_eq!(token_key("F13"), None, "no Mac key is F13");
    }

    #[test]
    fn chords_parse_with_the_112_prefix_order_and_punctuation_bases() {
        assert_eq!(
            Chord::parse("ALT-CTRL-SHIFT-F1"),
            Some(Chord {
                alt: true,
                ctrl: true,
                shift: true,
                key: BindKey::Key(KeyName::Word("F1"))
            })
        );
        // `CTRL--` is Ctrl + the minus key.
        assert_eq!(
            Chord::parse("CTRL--"),
            Some(Chord {
                alt: false,
                ctrl: true,
                shift: false,
                key: BindKey::Key(KeyName::Char('-'))
            })
        );
        assert_eq!(
            Chord::parse("SHIFT-MOUSEWHEELUP"),
            Some(Chord {
                alt: false,
                ctrl: false,
                shift: true,
                key: BindKey::WheelUp
            })
        );
        assert_eq!(
            Chord::parse("BUTTON4"),
            Some(Chord {
                alt: false,
                ctrl: false,
                shift: false,
                key: BindKey::Mouse(MouseButton::Back)
            })
        );
        assert_eq!(
            Chord::parse("CTRL-BUTTON5"),
            Some(Chord {
                alt: false,
                ctrl: true,
                shift: false,
                key: BindKey::Mouse(MouseButton::Forward)
            })
        );
        assert_eq!(Chord::parse("BOGUS"), None);
        assert_eq!(
            Chord::parse("ALT-SHIFT-PAGEDOWN").unwrap(),
            Chord {
                alt: true,
                ctrl: false,
                shift: true,
                key: BindKey::Key(KeyName::Word("PAGEDOWN"))
            }
        );
    }

    /// The names a layout gives its keys, as `layout::record_layout_names` keeps them.
    fn layout(keys: &[(KeyCode, char)]) -> LayoutNames {
        let mut names = LayoutNames::default();
        for &(k, c) in keys {
            names.set(k, Some(LayoutName::Char(c)));
        }
        names
    }

    fn name(k: KeyCode, layout: &LayoutNames) -> Option<String> {
        key_token(k, layout).map(|n| n.to_string())
    }

    /// 1.12 names a letter, digit or punctuation key what the active layout names it, its ASCII
    /// letters folded up as the lookup folds them, and every other key by the fixed table. AZERTY
    /// on Windows: `VK_Z` where a US W sits, `VK_M` on the semicolon key.
    #[test]
    fn a_layout_key_is_named_what_its_layout_names_it() {
        use KeyCode::*;
        let mut azerty = layout(&[
            (KeyW, 'Z'),
            (KeyZ, 'W'),
            (KeyQ, 'A'),
            (KeyA, 'Q'),
            (Semicolon, 'M'),
            (KeyM, ','),
            (Comma, ';'),
            (Period, ':'),
            (Slash, '!'),
            (Quote, 'ù'),
            (Backquote, '²'),
            (Minus, ')'),
            (BracketLeft, '^'),
            (BracketRight, '$'),
            (Backslash, '*'),
            (IntlBackslash, '<'),
            (NumpadComma, '.'),
            (Digit1, '1'),
        ]);
        // Turkish Q's `VK_OEM_7` names its key `i`, which the lookup folds to `I`.
        azerty.set(KeyCode::KeyI, Some(LayoutName::Char('i')));
        for (k, expected) in [
            (KeyW, "Z"),
            (KeyZ, "W"),
            (KeyQ, "A"),
            (KeyA, "Q"),
            (Semicolon, "M"),
            (KeyM, ","),
            (Comma, ";"),
            (Period, ":"),
            (Slash, "!"),
            (Quote, "ù"),
            (Backquote, "²"),
            (Minus, ")"),
            (BracketLeft, "^"),
            (BracketRight, "$"),
            (Backslash, "*"),
            (IntlBackslash, "<"),
            (NumpadComma, "."),
            (Digit1, "1"),
            (KeyI, "I"),
            (F1, "F1"),
            (Numpad7, "NUMPAD7"),
            (Space, "SPACE"),
        ] {
            assert_eq!(name(k, &azerty).as_deref(), Some(expected), "{k:?}");
            let token = key_token(k, &azerty).unwrap();
            assert_eq!(
                token_key(expected),
                Some(BindKey::Key(token)),
                "the stored '{expected}' is that key's chord"
            );
        }
        // A key its layout drops binds nothing.
        azerty.set(Backquote, Some(LayoutName::Dropped));
        assert_eq!(name(Backquote, &azerty), None);
    }

    /// A US layout, reported or not, names every key as it always has.
    #[test]
    fn a_us_layout_names_its_keys_as_the_us_positions() {
        use KeyCode::*;
        let reported = layout(&[
            (KeyW, 'w'),
            (KeyZ, 'z'),
            (Quote, '\''),
            (Backquote, '`'),
            (Minus, '-'),
            (IntlBackslash, '\\'),
        ]);
        let unreported = LayoutNames::default();
        for layout in [&reported, &unreported] {
            for (k, expected) in [
                (KeyW, "W"),
                (KeyZ, "Z"),
                (Quote, "'"),
                (Backquote, "`"),
                (Minus, "-"),
                (Digit1, "1"),
            ] {
                assert_eq!(name(k, layout).as_deref(), Some(expected), "{k:?}");
            }
        }
        assert_eq!(name(IntlBackslash, &reported).as_deref(), Some("\\"));
        assert_eq!(
            name(IntlBackslash, &unreported),
            None,
            "an ISO key no layout has named yet"
        );
    }

    /// Modifiers are prefixes, never part of the name: Shift+1 is `SHIFT-1`, not `!`.
    #[test]
    fn a_chord_names_its_key_unshifted() {
        let azerty = layout(&[(KeyCode::KeyW, 'z')]);
        let key = |k| BindKey::Key(key_token(k, &azerty).unwrap());
        assert_eq!(
            Chord::parse("SHIFT-Z").map(|c| (c.shift, c.key)),
            Some((true, key(KeyCode::KeyW)))
        );
        assert_eq!(
            Chord::parse("SHIFT-1").map(|c| (c.shift, c.key)),
            Some((true, key(KeyCode::Digit1)))
        );
        // Nothing presses a lowercase letter, a space or a control character.
        for t in ["w", " ", "\u{7}"] {
            assert_eq!(Chord::parse(t), None, "{t:?}");
        }
        assert_eq!(
            Chord::parse("ù").map(|c| c.key),
            Some(BindKey::Key(KeyName::Char('ù')))
        );
    }
}
