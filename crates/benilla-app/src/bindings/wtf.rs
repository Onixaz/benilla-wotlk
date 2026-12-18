//! `bindings-cache.wtf`, 12340's grammar both ways, the account set in account-data slot 2 and the
//! character's in slot 3. CRLF, no header:
//!
//! ```text
//! BINDINGMODE 0
//! bind F JUMP
//! bind SPACE NONE
//! modifiedclick CTRL SELFCAST
//! ```
//!
//! - Write (`0x55f1b0`): a `BINDINGMODE` line before a mode's first key, then
//!   `bind <key> <command>` for each key the set holds off the defaults, `NONE` for a default key
//!   it unbinds; then `modifiedclick <binding> <action>` for each action off its default.
//! - Read (`0x5641c0`): the defaults first, then line by line, `BINDINGMODE n` (n <= 3) switching
//!   the mode, `bind` taking a key token of at most 31 bytes and the rest of the line as its
//!   command, `modifiedclick` the same; any other line is ignored.

use benilla_ui::script::keybind::{ModeBindings, BINDING_MODES};

/// A key bound to nothing (the bind at `0x562ed0` stores the literal).
const NONE: &str = "NONE";

/// The reader's key buffer, 32 bytes with the terminator (`0x5641c0`).
const KEY_MAX: usize = 31;

/// The set as its file: for each mode `0..=3`, the keys off the defaults in the set's order then
/// the defaults' keys the set unbinds; then the modified clicks off theirs, `(action, binding)`.
pub(crate) fn encode(
    set: &ModeBindings,
    defaults: &ModeBindings,
    clicks: &[(String, String)],
) -> String {
    let mut out = String::new();
    for mode in 0..BINDING_MODES {
        let mode_set = &set[mode];
        let mode_defaults = &defaults[mode];
        let default_of = |key: &str| mode_defaults.iter().find(|(k, _)| k == key).map(|(_, c)| c);
        let mut binds: Vec<(&str, &str)> = mode_set
            .iter()
            .filter(|(k, c)| default_of(k).is_none_or(|d| !d.eq_ignore_ascii_case(c)))
            .map(|(k, c)| (k.as_str(), c.as_str()))
            .collect();
        binds.extend(
            mode_defaults
                .iter()
                .filter(|(k, _)| !mode_set.iter().any(|(s, _)| s == k))
                .map(|(k, _)| (k.as_str(), NONE)),
        );
        if !binds.is_empty() {
            out.push_str(&format!("BINDINGMODE {mode}\r\n"));
            for (key, command) in binds {
                out.push_str(&format!("bind {key} {command}\r\n"));
            }
        }
    }
    for (action, binding) in clicks {
        out.push_str(&format!("modifiedclick {binding} {action}\r\n"));
    }
    out
}

/// A file back into its 4-mode set over the defaults, and its modified clicks as `(action, binding)`.
pub(crate) fn decode(text: &str, defaults: &ModeBindings) -> (ModeBindings, Vec<(String, String)>) {
    let mut set = defaults.clone();
    let mut clicks = Vec::new();
    let mut mode = 0usize;
    for line in text.split(['\r', '\n']) {
        let line = line.trim_start_matches([' ', '\t']);
        if let Some(n) = strip_ci(line, "BINDINGMODE ") {
            if let Ok(n) = n.trim().parse::<usize>() {
                if n < BINDING_MODES {
                    mode = n;
                }
            }
        } else if let Some(rest) = strip_ci(line, "bind ") {
            let Some((key, command)) = split_token(rest) else {
                continue;
            };
            let list = &mut set[mode];
            list.retain(|(k, _)| k != key);
            // Mode 0's `NONE` is the default key unbound; a higher mode keeps it, as the bind
            // stores it there to shadow the lower modes (`0x562ed0`).
            if !command.eq_ignore_ascii_case(NONE) {
                list.push((key.to_string(), command.to_string()));
            } else if mode > 0 {
                list.push((key.to_string(), NONE.to_string()));
            }
        } else if let Some(rest) = strip_ci(line, "modifiedclick ") {
            if let Some((binding, action)) = split_token(rest) {
                clicks.push((action.to_string(), binding.to_string()));
            }
        }
    }
    (set, clicks)
}

fn strip_ci<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let head = line.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &line[prefix.len()..])
}

/// A space-ended token of at most [`KEY_MAX`] bytes, then the rest of the line, both non-empty.
fn split_token(rest: &str) -> Option<(&str, &str)> {
    let (token, tail) = rest.split_once(' ')?;
    let tail = tail.trim();
    (!token.is_empty() && token.len() <= KEY_MAX && !tail.is_empty()).then_some((token, tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_ui::script::keybind::KeyBinding;

    fn kb(pairs: &[(&str, &str)]) -> Vec<KeyBinding> {
        pairs
            .iter()
            .map(|(k, c)| (k.to_string(), c.to_string()))
            .collect()
    }

    fn mode0(pairs: &[(&str, &str)]) -> ModeBindings {
        [kb(pairs), Vec::new(), Vec::new(), Vec::new()]
    }

    #[test]
    fn the_defaults_write_nothing() {
        let d = mode0(&[("W", "MOVEFORWARD"), ("SPACE", "JUMP")]);
        assert_eq!(encode(&d, &d, &[]), "");
    }

    #[test]
    fn a_rebind_and_an_unbind_round_trip_in_the_references_lines() {
        let d = mode0(&[
            ("W", "MOVEFORWARD"),
            ("SPACE", "JUMP"),
            ("Z", "TOGGLESHEATH"),
        ]);
        let set = [
            kb(&[
                ("W", "MOVEFORWARD"),
                ("F", "JUMP"),
                ("SPACE", "TOGGLEAUTORUN"),
            ]),
            kb(&[("G", "MOVEBACKWARD")]),
            Vec::new(),
            Vec::new(),
        ];
        let clicks = vec![("SELFCAST".to_string(), "CTRL".to_string())];
        let text = encode(&set, &d, &clicks);
        assert_eq!(
            text,
            "BINDINGMODE 0\r\nbind F JUMP\r\nbind SPACE TOGGLEAUTORUN\r\nbind Z NONE\r\n\
             BINDINGMODE 1\r\nbind G MOVEBACKWARD\r\n\
             modifiedclick CTRL SELFCAST\r\n"
        );
        let (mut back, back_clicks) = decode(&text, &d);
        let mut want = set;
        for m in 0..BINDING_MODES {
            back[m].sort();
            want[m].sort();
        }
        assert_eq!(back, want);
        assert_eq!(back_clicks, clicks);
    }

    #[test]
    fn the_reader_takes_what_the_reference_takes() {
        let d = mode0(&[("SPACE", "JUMP")]);
        let text =
            "  bind F JUMP\r\nBINDINGMODE 9\r\njunk\r\nbind TOOLONGKEYNAMEXXXXXXXXXXXXXXXXXX X\r\n\
                    BINDINGMODE 1\r\nbind G MOVEBACKWARD\r\nbindingmode 0\r\nBIND H SITORSTAND\r\n";
        let (set, _) = decode(text, &d);
        assert!(set[0].contains(&("F".into(), "JUMP".into())));
        assert!(
            set[0].contains(&("H".into(), "SITORSTAND".into())),
            "case-blind keywords"
        );
        assert!(
            !set[0].iter().any(|(k, _)| k == "G"),
            "mode 1 binds into mode 1, not mode 0"
        );
        assert!(
            set[1].contains(&("G".into(), "MOVEBACKWARD".into())),
            "mode 1 binding preserved"
        );
        assert!(
            !set[0].iter().any(|(_, c)| c == "X"),
            "a key past 31 bytes is refused"
        );
        assert!(
            set[0].contains(&("SPACE".into(), "JUMP".into())),
            "the defaults stand"
        );
    }

    /// A higher mode's unbind is a stored `NONE` (`0x562ed0`), written under its mode and read
    /// back as one, where mode 0's `NONE` is a default key dropped.
    #[test]
    fn a_higher_modes_none_round_trips() {
        let d = mode0(&[("Z", "TOGGLESHEATH")]);
        let set = [
            kb(&[("Z", "TOGGLESHEATH")]),
            kb(&[("Z", "NONE")]),
            Vec::new(),
            Vec::new(),
        ];
        let text = encode(&set, &d, &[]);
        assert_eq!(text, "BINDINGMODE 1\r\nbind Z NONE\r\n");
        assert_eq!(decode(&text, &d).0, set);
    }
}
