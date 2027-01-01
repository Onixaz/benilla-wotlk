//! `/afk` and `/dnd`, which the reference's `SendChatMessage` handles differently: DND reads
//! `PLAYER_FLAGS` bit `0x4` live, AFK the client's own mirror of its flag.

/// What a `/dnd` resolves to: the line to print and the wire body; DND has no mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwayOutcome {
    /// The `CHAT_MSG_SYSTEM` line.
    pub line: String,
    /// The `CMSG_MESSAGECHAT` body's bytes, after the client's own default-message substitution.
    pub body: Vec<u8>,
}

/// `/dnd <msg>` against the live `PLAYER_FLAGS` bit `0x4`, the DND arm; unlike `/afk`, a repeat
/// with a message re-prints. `MARKED_DND` carries its period inside the format string, so it is
/// filled, never composed.
pub fn dnd_line(
    msg: &[u8],
    is_dnd: bool,
    strings: &impl Fn(&str) -> Option<String>,
) -> AwayOutcome {
    let text = |key: &str| strings(key).unwrap_or_default();
    if is_dnd && msg.is_empty() {
        return AwayOutcome {
            line: text("CLEARED_DND"),
            body: Vec::new(),
        };
    }
    let body = if msg.is_empty() {
        text("DEFAULT_DND_MESSAGE").into_bytes()
    } else {
        msg.to_vec()
    };
    AwayOutcome {
        line: shown(&fill_one_bytes(text("MARKED_DND").as_bytes(), &body)),
        body,
    }
}

/// A composed line as the chat event's text: the line's bytes, a sequence that is no UTF-8 read
/// as U+FFFD, since the event carries a `String` (#1517).
pub fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Fill the first `%s` of a GlobalString, as the reference's `snprintf` fills it with any bytes;
/// `%%` is a percent.
pub fn fill_one_bytes(template: &[u8], arg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(template.len() + arg.len());
    let mut used = false;
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        match template.get(i).copied() {
            Some(b'%') => out.push(b'%'),
            Some(b's') if !used => {
                out.extend_from_slice(arg);
                used = true;
            }
            Some(other) => {
                out.push(b'%');
                out.push(other);
            }
            None => {
                out.push(b'%');
                continue;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The enUS `GlobalStrings.lua` values; `MARKED_DND` carries its period inside the format.
    fn strings(key: &str) -> Option<String> {
        Some(
            match key {
                "MARKED_AFK_MESSAGE" => "You are now AFK: %s",
                "CLEARED_AFK" => "You are no longer AFK.",
                "MARKED_DND" => "You are now DND: %s.",
                "CLEARED_DND" => "You are no longer marked DND.",
                "DEFAULT_AFK_MESSAGE" => "Away from Keyboard",
                "DEFAULT_DND_MESSAGE" => "Do not Disturb",
                _ => return None,
            }
            .to_string(),
        )
    }

    #[test]
    fn the_truth_table_row_for_row() {
        let dnd = |msg: &str, is: bool| dnd_line(msg.as_bytes(), is, &strings);

        assert_eq!(
            dnd("", false),
            AwayOutcome {
                line: "You are now DND: Do not Disturb.".into(),
                body: "Do not Disturb".into(),
            }
        );
        assert_eq!(
            dnd("", true),
            AwayOutcome {
                line: "You are no longer marked DND.".into(),
                body: Vec::new(),
            }
        );
        assert_eq!(
            dnd("busy", false),
            AwayOutcome {
                line: "You are now DND: busy.".into(),
                body: "busy".into(),
            }
        );
        // `/dnd M` while DND re-prints: DND reads the live bit and has no mirror.
        assert_eq!(
            dnd("busy", true),
            AwayOutcome {
                line: "You are now DND: busy.".into(),
                body: "busy".into(),
            },
            "DND re-marks where AFK stays silent — the reference's own asymmetry"
        );
    }

    fn fill_one(template: &str, arg: &str) -> String {
        shown(&fill_one_bytes(template.as_bytes(), arg.as_bytes()))
    }

    #[test]
    fn the_fill_handles_the_shapes_globalstrings_can_carry() {
        assert_eq!(
            fill_one("You are now AFK: %s", "brb"),
            "You are now AFK: brb"
        );
        assert_eq!(fill_one("%s.", "x"), "x.");
        assert_eq!(fill_one("no slot", "x"), "no slot");
        assert_eq!(fill_one("100%% sure", "x"), "100% sure");
        assert_eq!(
            fill_one("%s and %s", "x"),
            "x and %s",
            "only the first slot is ours"
        );
    }

    #[test]
    fn a_missing_string_table_does_not_invent_english() {
        let none = |_: &str| None;
        let out = dnd_line(b"brb", false, &none);
        assert_eq!(out.line, "");
        assert_eq!(
            out.body, b"brb",
            "the wire half never depends on the strings"
        );
    }
}
