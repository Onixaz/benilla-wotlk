//! A chat event's line as `ChatFrame_MessageEventHandler` composes it, transcribed for the log files:
//! every format is resolved by key from the player's `GlobalStrings.lua`.

use crate::frames::chat::event::{ChatEvent, ChatEventKind};
use crate::strings::{fill, Arg};

/// A line's chat type as the event kind: 26 a skill line, 27 a loot line, any other a system line.
pub fn kind_of_type(chat_type: u8) -> ChatEventKind {
    match chat_type {
        26 => ChatEventKind::Skill,
        27 => ChatEventKind::Loot,
        _ => ChatEventKind::System,
    }
}

/// The chat log's line for one added line, composed C-side after its event while logging is on
/// (`0x50a975`): the channel list's prefix (`0x50a9fc`), a notice's `CHAT_<TOKEN>_NOTICE` filled
/// as the window fills it (`0x50aa65`, see docs/deviations/bugs.md), the IGNORED, FILTERED and
/// RESTRICTED texts (`0x50a998`, `0x50a9c1`, `0x50a9e9`), else the speech line (`0x50ab09`): a
/// `[channel] ` prefix cut at its zone, `CHAT_<TYPE>_GET` filled with the sender, the language
/// header, then the text with its links collapsed to their bracketed name and `%` doubled outside
/// the monster types, the whole written as a format with the sender (`0x50ad3f`).
pub fn log_line(
    event: &ChatEvent,
    kind: ChatEventKind,
    default_language: Option<u32>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    use crate::frames::chat::event::ChatEventKind as K;
    let sender = event.sender.as_str();
    let channel = event.arg4();
    Some(match kind {
        K::ChannelList => {
            let prefix = if channel.is_empty() {
                String::new()
            } else {
                // The roster's prefix takes the name as it came (`0x50aa05`).
                let base = if event.channel_base.is_empty() {
                    event.channel.as_str()
                } else {
                    event.channel_base.as_str()
                };
                fill(
                    &get("CHAT_CHANNEL_LIST_GET").unwrap_or_default(),
                    &[Arg::D(i64::from(event.zone_channel_id)), Arg::S(base)],
                )
            };
            format!("{prefix}{}", event.text)
        }
        K::ChannelNotice | K::ChannelNoticeUser => {
            let token = match event.notice_byte() {
                Some(byte) => super::event::notice_token(byte, event.slot_state, event.suspended)?,
                None => event.text.as_str(),
            };
            // 12340 fills this with the "%d. %s" buffer's address and the sender (`0x50aa65`),
            // printing a stack address and an empty bracket; benilla fills it as the window does.
            fill(
                &get(&format!("CHAT_{token}_NOTICE")).unwrap_or_default(),
                &notice_args(event, kind, token),
            )
        }
        // A missing string reads as the lookup's empty default (`0x819d4c`), still written.
        K::Ignored => fill(&get("CHAT_IGNORED").unwrap_or_default(), &[Arg::S(sender)]),
        K::Filtered => fill(&get("CHAT_FILTERED").unwrap_or_default(), &[Arg::S(sender)]),
        K::Restricted => fill(&get("CHAT_RESTRICTED").unwrap_or_default(), &[]),
        _ => {
            // `"[%s] "`, its first `" - "` replaced by `"] "` and the rest cut (`0x50ab19`-`0x50ab52`).
            let prefix = if channel.is_empty() {
                String::new()
            } else {
                match channel.find(" - ") {
                    Some(i) => format!("[{}] ", &channel[..i]),
                    None => format!("[{channel}] "),
                }
            };
            let ty = chat_type(kind);
            let mut header = fill(
                &get(&format!("CHAT_{ty}_GET")).unwrap_or_default(),
                &[Arg::S(sender)],
            );
            // The language record's name (`0x50abd6`) when it is set, a player is active and it
            // is not that player's default read now (`0x50abb7`-`0x50ac06`).
            // An id with no record faults 12340 at `0x50abd6` (a null record); benilla writes `[] `.
            if event.language_id != 0 && default_language.is_some_and(|d| d != event.language_id) {
                header.push_str(&format!("[{}] ", event.language));
            }
            let monster = matches!(
                kind,
                K::MonsterSay
                    | K::MonsterParty
                    | K::MonsterYell
                    | K::MonsterWhisper
                    | K::MonsterEmote
                    | K::RaidBossEmote
                    | K::RaidBossWhisper
            );
            let line = format!(
                "{prefix}{header}{}",
                log_text(&crate::language::process(&event.text), !monster)
            );
            fill(&line, &[Arg::S(sender)])
        }
    })
}

/// The log's copy of a line's text (`0x50ac60`-`0x50ad28`): `||` is one `|`, any other escape skips
/// to the next `[` and keeps what lies up to its `]`, dropping a `|h` then a `|r` after it, and a
/// `%` doubles when `escape`.
fn log_text(text: &str, escape: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '|' {
            if rest[1..].starts_with('|') {
                out.push('|');
                rest = &rest[2..];
                continue;
            }
            // No `[` after it ends the copy (`0x50ac91` -> `0x50ad30`), so a colour-only line logs empty.
            let Some(open) = rest.find('[') else {
                break;
            };
            rest = &rest[open..];
            loop {
                let Some(c) = rest.chars().next() else {
                    return out;
                };
                rest = &rest[c.len_utf8()..];
                match c {
                    '[' => {}
                    ']' => {
                        rest = rest.strip_prefix("|h").unwrap_or(rest);
                        rest = rest.strip_prefix("|r").unwrap_or(rest);
                        break;
                    }
                    c => out.push(c),
                }
            }
            continue;
        }
        if c == '%' && escape {
            out.push('%');
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The `ChatTypeInfo` key, `strsub(event, 10)` (`ChatFrame.lua:2677`).
pub fn chat_type(kind: ChatEventKind) -> &'static str {
    super::event::type_name(kind)
}

/// The window's fill for a `CHAT_<TOKEN>_NOTICE` (`ChatFrame.lua:2778-2802`): arg8 and arg4, then
/// for CHANNEL_NOTICE_USER arg2 and any arg5; INVITE takes arg4 and arg2 alone.
pub fn notice_args<'a>(event: &'a ChatEvent, kind: ChatEventKind, token: &str) -> Vec<Arg<'a>> {
    let number = Arg::D(i64::from(event.channel_number));
    let channel = Arg::S(event.arg4());
    let sender = Arg::S(event.sender.as_str());
    if kind == ChatEventKind::ChannelNotice {
        vec![number, channel]
    } else if !event.target.is_empty() {
        vec![number, channel, sender, Arg::S(event.target.as_str())]
    } else if token == "INVITE" {
        vec![channel, sender]
    } else {
        vec![number, channel, sender]
    }
}
