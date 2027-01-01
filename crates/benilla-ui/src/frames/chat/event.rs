//! [`ChatEvent`]: the reference's `CHAT_MSG_*` event and its `arg1..arg10`, typed. Every source,
//! the wire and the client-composed lines alike, produces one, and [`super::frames::route`] fires
//! it at the VM, where the stock `ChatFrame_OnEvent` prints it.

use crate::script::ScriptValue;

/// The chat-event kinds: the `ChatTypeInfo` keys benilla produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatEventKind {
    Say,
    Party,
    /// 3.3.5a's party line from the group's leader, a lane of its own (`0x33`).
    PartyLeader,
    Raid,
    Guild,
    Officer,
    Yell,
    Whisper,
    WhisperInform,
    Emote,
    TextEmote,
    System,
    MonsterSay,
    /// 3.3.5a's creature line to the party (`0x0D`).
    MonsterParty,
    MonsterYell,
    MonsterEmote,
    MonsterWhisper,
    Channel,
    ChannelJoin,
    ChannelLeave,
    ChannelNotice,
    ChannelNoticeUser,
    ChannelList,
    Afk,
    Dnd,
    Ignored,
    Skill,
    Loot,
    Money,
    /// The client-composed XP line (`SMSG_LOG_XPGAIN`).
    CombatXpGain,
    /// The client-composed honor line (`SMSG_PVP_CREDIT`), built once the victim's name resolves.
    CombatHonorGain,
    RaidLeader,
    RaidWarning,
    RaidBossEmote,
    /// A boss's whisper (`0x2A`), its own event in 12340's table (`0x9fbe80`).
    RaidBossWhisper,
    /// `CHAT_MSG_FILTERED` (`0x5B`), the server's "your message was filtered" notice; `arg2` is the
    /// addressee the stock frame formats `CHAT_FILTERED` over (`ChatFrame.lua:1406`).
    Filtered,
    Battleground,
    BattlegroundLeader,
    /// 3.3.5a's trial-account refusal (`0x2E`), printed as `CHAT_RESTRICTED`.
    Restricted,
    BgSystemNeutral,
    BgSystemAlliance,
    BgSystemHorde,
    /// 3.3.5a's award lines, the `$a` link already written.
    Achievement,
    GuildAchievement,
    // ── the lines beside the combat log ──────────────────────────────────────────────
    /// `CHAT_MSG_COMBAT_MISC_INFO`: the death's durability loss.
    CombatMiscInfo,
    /// `CHAT_MSG_COMBAT_FACTION_CHANGE`, a reputation delta.
    CombatFactionChange,
    /// `CHAT_MSG_TRADESKILLS`, a created item (`0x50bd90`).
    Tradeskills,
    /// `CHAT_MSG_PET_INFO`: a pet fed, dismissed or drained of happiness.
    PetInfo,
    /// `CHAT_MSG_OPENING`, a lock opened (`0x50dde0`).
    Opening,
    /// `CHAT_MSG_TARGETICONS`, a raid mark set (`0x50b0f0`).
    TargetIcons,
    /// Type `0x32`, the turn-in's arena award (`0x6d0ff4`): its event slot has no name, so the
    /// line raises nothing and only its log line shows.
    ArenaPoints,
}

impl ChatEventKind {
    /// Every kind, for the exhaustive sweeps; `windows::chat::tests::every_kind_is_in_all` fails
    /// when one is missing.
    #[cfg(any(test, feature = "fixtures"))]
    pub const ALL: &'static [ChatEventKind] = {
        use crate::frames::chat::event::ChatEventKind as K;
        &[
            K::Say,
            K::Party,
            K::PartyLeader,
            K::Raid,
            K::Guild,
            K::Officer,
            K::Yell,
            K::Whisper,
            K::WhisperInform,
            K::Emote,
            K::TextEmote,
            K::System,
            K::MonsterSay,
            K::MonsterParty,
            K::MonsterYell,
            K::MonsterEmote,
            K::MonsterWhisper,
            K::Channel,
            K::ChannelJoin,
            K::ChannelLeave,
            K::ChannelNotice,
            K::ChannelNoticeUser,
            K::ChannelList,
            K::Afk,
            K::Dnd,
            K::Ignored,
            K::Skill,
            K::Loot,
            K::Money,
            K::CombatXpGain,
            K::CombatHonorGain,
            K::RaidLeader,
            K::RaidWarning,
            K::RaidBossEmote,
            K::RaidBossWhisper,
            K::Filtered,
            K::Battleground,
            K::BattlegroundLeader,
            K::Restricted,
            K::BgSystemNeutral,
            K::BgSystemAlliance,
            K::BgSystemHorde,
            K::Achievement,
            K::GuildAchievement,
            K::CombatMiscInfo,
            K::CombatFactionChange,
            K::Tradeskills,
            K::PetInfo,
            K::Opening,
            K::TargetIcons,
            K::ArenaPoints,
        ]
    };
}

/// One `CHAT_MSG_*` fire, typed. The fire helper signals it with the format
/// `"%s%s%s%s%s%s%d%d%s%d"` (`.rdata`): arg7, arg8 and arg10 are numbers, the rest strings, never
/// nil, as `ChatFrame_OnEvent` compares `arg7 > 0` bare.
///
/// | arg | field | what `ChatFrame_OnEvent` reads |
/// |---|---|---|
/// | 1 | `text`, `notice` | the body, or a channel notice's `CHAT_<token>_NOTICE` token |
/// | 2 | `sender` | the speaker, or a notice's affected player |
/// | 3 | `language` | a language name; empty prints no header |
/// | 4 | `channel` | the display form, "N. Name - Zone" when numbered |
/// | 5 | `target` | a two-name notice's second name, "X kicked by Y" |
/// | 6 | `flag` | "AFK", "DND" or "GM", as `CHAT_FLAG_<flag>` |
/// | 7 | `zone_channel_id` | the ChannelID, 0 for a custom channel (`ChatFrame.lua:1379`) |
/// | 8 | `channel_number` | the local slot, `ChatTypeInfo["CHANNEL"..arg8]` |
/// | 9 | `channel_base` | the channel name without its number |
/// | 10 | none | the split index, 0 from vmangos (`Chat/Channel.cpp:823-827`) |
///
/// arg4, arg7, arg8 and arg9 are one record ([`super::edit::ChannelState::stamp_channel`]). arg1 is
/// the garbled text: the reference fills one buffer that the line, arg1 and the bubble share
/// ([`super::language`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatEvent {
    pub kind: Option<ChatEventKind>,
    pub text: String,
    pub sender: String,
    pub language: String,
    /// arg3's language id, 0 for none: the log's header tests it against the player's default.
    pub language_id: u32,
    pub channel: String,
    /// arg4 as the profanity filter left it, where it changed `channel` (`0x50a4ad`-`0x50a5d5`);
    /// the record, the lookups and arg9 keep the name as it came.
    pub channel_masked: Option<String>,
    pub target: String,
    pub flag: String,
    /// arg7, the ChannelID behind a zone channel (1 General, 2 Trade, 22 LocalDefense), else 0.
    pub zone_channel_id: u32,
    pub channel_number: u32,
    pub channel_base: String,
    pub notice: String,
    /// The speaker's guid on a wire line, 0 otherwise: 3.3.5a's arg12.
    pub sender_guid: u64,
    /// Our slot's state for this channel as the notice arrived (`None`: no slot), set before
    /// [`super::feed::deliver`] changes it: the reference's notice arms read `slot+0x9c` for the
    /// token before they write it.
    pub slot_state: Option<super::edit::SlotState>,
    /// `YOU_LEFT`'s wire byte: the channel is a constant one.
    pub left_constant: bool,
    /// `YOU_JOINED`'s flags byte, which the join writes into the record's `+0x90` (`0x5078eb`).
    pub joined_flags: u8,
    /// `YOU_JOINED`'s `u32` after the ChannelID, which the record keeps at `+0x98` (`0x5078e5`).
    pub joined_instance: u32,
    /// `YOU_LEFT` reads `SUSPENDED`: a slot we did not ask to leave, on a constant channel
    /// (`0x50e31b`, `0x50e324`); set in [`super::feed::deliver`].
    pub suspended: bool,
}

impl ChatEvent {
    /// A bare kind+text event (SYSTEM lines, loot receive lines, TEXT_EMOTE sentences).
    pub fn text_only(kind: ChatEventKind, text: String) -> Self {
        ChatEvent {
            kind: Some(kind),
            text,
            ..Default::default()
        }
    }

    /// The `SMSG_CHANNEL_NOTIFY` byte behind a channel notice, which `notice` holds in decimal.
    pub fn notice_byte(&self) -> Option<u8> {
        self.notice.parse().ok()
    }

    /// The channel string as the line shows it.
    pub fn arg4(&self) -> &str {
        self.channel_masked.as_deref().unwrap_or(&self.channel)
    }

    /// This event's `arg1..arg10` in the reference's order and types; ten values, never nil.
    pub(crate) fn script_args(&self) -> Vec<ScriptValue> {
        // arg1 is the token for a channel notice, else the body: a notice with no byte (a mode
        // change's token, a join's second line) carries its arg1 as text.
        let arg1 = match (self.kind, self.notice_byte()) {
            (Some(ChatEventKind::ChannelNotice | ChatEventKind::ChannelNoticeUser), Some(byte)) => {
                notice_token(byte, self.slot_state, self.suspended)
                    .unwrap_or_default()
                    .to_string()
            }
            _ => self.text.clone(),
        };
        vec![
            ScriptValue::Str(arg1),
            ScriptValue::Str(self.sender.clone()),
            ScriptValue::Str(self.language.clone()),
            ScriptValue::Str(self.arg4().to_string()),
            ScriptValue::Str(self.target.clone()),
            ScriptValue::Str(self.flag.clone()),
            ScriptValue::Int(i64::from(self.zone_channel_id)),
            ScriptValue::Int(i64::from(self.channel_number)),
            ScriptValue::Str(self.channel_base.clone()),
            // arg10: always 0, see the struct doc.
            ScriptValue::Int(0),
        ]
    }

    /// 3.3.5a's thirteen: [`Self::script_args`], then arg11 the line id, arg12 the sender's guid as
    /// `0x` and sixteen upper-case hex digits when it is a player's (high nibble clear) and else
    /// empty, and arg13 the Battle.net presence id, 0 for a realm line.
    pub fn script_args_with_line(&self, line_id: u32) -> Vec<ScriptValue> {
        let guid = self.sender_guid;
        let player = guid >> 60 == 0 && guid & 0xf07f_ffff_ffff_ffff != 0;
        let mut args = self.script_args();
        args.push(ScriptValue::Int(i64::from(line_id)));
        args.push(ScriptValue::Str(if player {
            format!("0x{guid:016X}")
        } else {
            String::new()
        }));
        args.push(ScriptValue::Int(0));
        args
    }
}

/// The reference's event name for a kind, `CHAT_MSG_` and its `ChatTypeInfo` key, which
/// `ChatFrame_OnEvent` recovers with `strsub(event, 10)`.
pub fn event_name(kind: ChatEventKind) -> &'static str {
    use crate::frames::chat::event::ChatEventKind as K;
    match kind {
        K::Say => "CHAT_MSG_SAY",
        K::Party => "CHAT_MSG_PARTY",
        K::PartyLeader => "CHAT_MSG_PARTY_LEADER",
        K::Raid => "CHAT_MSG_RAID",
        K::Guild => "CHAT_MSG_GUILD",
        K::Officer => "CHAT_MSG_OFFICER",
        K::Yell => "CHAT_MSG_YELL",
        K::Whisper => "CHAT_MSG_WHISPER",
        K::WhisperInform => "CHAT_MSG_WHISPER_INFORM",
        K::Emote => "CHAT_MSG_EMOTE",
        K::TextEmote => "CHAT_MSG_TEXT_EMOTE",
        K::System => "CHAT_MSG_SYSTEM",
        K::MonsterSay => "CHAT_MSG_MONSTER_SAY",
        K::MonsterParty => "CHAT_MSG_MONSTER_PARTY",
        K::MonsterYell => "CHAT_MSG_MONSTER_YELL",
        K::MonsterEmote => "CHAT_MSG_MONSTER_EMOTE",
        K::MonsterWhisper => "CHAT_MSG_MONSTER_WHISPER",
        K::Channel => "CHAT_MSG_CHANNEL",
        K::ChannelJoin => "CHAT_MSG_CHANNEL_JOIN",
        K::ChannelLeave => "CHAT_MSG_CHANNEL_LEAVE",
        K::ChannelNotice => "CHAT_MSG_CHANNEL_NOTICE",
        K::ChannelNoticeUser => "CHAT_MSG_CHANNEL_NOTICE_USER",
        K::ChannelList => "CHAT_MSG_CHANNEL_LIST",
        K::Afk => "CHAT_MSG_AFK",
        K::Dnd => "CHAT_MSG_DND",
        K::Ignored => "CHAT_MSG_IGNORED",
        K::Skill => "CHAT_MSG_SKILL",
        K::Loot => "CHAT_MSG_LOOT",
        K::Money => "CHAT_MSG_MONEY",
        K::CombatXpGain => "CHAT_MSG_COMBAT_XP_GAIN",
        K::CombatHonorGain => "CHAT_MSG_COMBAT_HONOR_GAIN",
        K::RaidLeader => "CHAT_MSG_RAID_LEADER",
        K::RaidWarning => "CHAT_MSG_RAID_WARNING",
        K::RaidBossEmote => "CHAT_MSG_RAID_BOSS_EMOTE",
        K::RaidBossWhisper => "CHAT_MSG_RAID_BOSS_WHISPER",
        K::Filtered => "CHAT_MSG_FILTERED",
        K::Battleground => "CHAT_MSG_BATTLEGROUND",
        K::BattlegroundLeader => "CHAT_MSG_BATTLEGROUND_LEADER",
        K::Restricted => "CHAT_MSG_RESTRICTED",
        K::BgSystemNeutral => "CHAT_MSG_BG_SYSTEM_NEUTRAL",
        K::BgSystemAlliance => "CHAT_MSG_BG_SYSTEM_ALLIANCE",
        K::BgSystemHorde => "CHAT_MSG_BG_SYSTEM_HORDE",
        K::Achievement => "CHAT_MSG_ACHIEVEMENT",
        K::GuildAchievement => "CHAT_MSG_GUILD_ACHIEVEMENT",
        K::CombatMiscInfo => "CHAT_MSG_COMBAT_MISC_INFO",
        K::CombatFactionChange => "CHAT_MSG_COMBAT_FACTION_CHANGE",
        K::Tradeskills => "CHAT_MSG_TRADESKILLS",
        K::PetInfo => "CHAT_MSG_PET_INFO",
        K::Opening => "CHAT_MSG_OPENING",
        K::TargetIcons => "CHAT_MSG_TARGETICONS",
        // Event slot 658 (`0x9fbe80`) is never named.
        K::ArenaPoints => "",
    }
}

/// The `arg1` token for a `SMSG_CHANNEL_NOTIFY` byte, read as `CHAT_<token>_NOTICE`
/// (`GlobalStrings.lua:494-745`), matching the client's jump table. `None`: the member-line bytes
/// `0x00`/`0x01`, MODE_CHANGE `0x0C`, whose lines carry their own tokens, and anything past
/// `0x1F`. `0x02` answers `YOU_CHANGED` in state 2; `0x03` answers `SUSPENDED` when `suspended`,
/// where `YOU_LEFT` would delete the window's channel.
pub fn notice_token(
    byte: u8,
    state: Option<super::edit::SlotState>,
    suspended: bool,
) -> Option<&'static str> {
    use crate::frames::chat::edit::SlotState;
    use benilla_protocol::messages::channel_notice as n;
    Some(match byte {
        // A border crossing prints "Changed Channel: [1. General - Westfall]".
        n::YOU_JOINED if state == Some(SlotState::Renamed) => "YOU_CHANGED",
        n::YOU_JOINED => "YOU_JOINED",
        // Walking out of a capital keeps the record, so not the token that deletes it.
        n::YOU_LEFT if suspended => "SUSPENDED",
        n::YOU_LEFT => "YOU_LEFT",
        n::WRONG_PASSWORD => "WRONG_PASSWORD",
        n::NOT_MEMBER => "NOT_MEMBER",
        n::NOT_MODERATOR => "NOT_MODERATOR",
        n::PASSWORD_CHANGED => "PASSWORD_CHANGED",
        n::OWNER_CHANGED => "OWNER_CHANGED",
        n::PLAYER_NOT_FOUND => "PLAYER_NOT_FOUND",
        n::NOT_OWNER => "NOT_OWNER",
        n::CHANNEL_OWNER => "CHANNEL_OWNER",
        n::ANNOUNCEMENTS_ON => "ANNOUNCEMENTS_ON",
        n::ANNOUNCEMENTS_OFF => "ANNOUNCEMENTS_OFF",
        n::MODERATION_ON => "MODERATION_ON",
        n::MODERATION_OFF => "MODERATION_OFF",
        n::MUTED => "MUTED",
        n::PLAYER_KICKED => "PLAYER_KICKED",
        n::BANNED => "BANNED",
        n::PLAYER_BANNED => "PLAYER_BANNED",
        n::PLAYER_UNBANNED => "PLAYER_UNBANNED",
        n::PLAYER_NOT_BANNED => "PLAYER_NOT_BANNED",
        n::PLAYER_ALREADY_MEMBER => "PLAYER_ALREADY_MEMBER",
        n::INVITE => "INVITE",
        n::INVITE_WRONG_FACTION => "INVITE_WRONG_FACTION",
        n::WRONG_FACTION => "WRONG_FACTION",
        n::INVALID_NAME => "INVALID_NAME",
        n::NOT_MODERATED => "NOT_MODERATED",
        n::PLAYER_INVITED => "PLAYER_INVITED",
        n::PLAYER_INVITE_BANNED => "PLAYER_INVITE_BANNED",
        n::THROTTLED => "THROTTLED",
        // 3.3.5a's tokens.
        n::NOT_IN_AREA => "NOT_IN_AREA",
        n::NOT_IN_LFG => "NOT_IN_LFG",
        n::VOICE_ON => "VOICE_ON",
        n::VOICE_OFF => "VOICE_OFF",
        _ => return None,
    })
}

/// The kind's name in the chat type table (`0x9fb430` for `0x32`), which its event carries after
/// `CHAT_MSG_` where it has one.
pub fn type_name(kind: ChatEventKind) -> &'static str {
    match kind {
        ChatEventKind::ArenaPoints => "ARENA_POINTS",
        _ => event_name(kind)
            .strip_prefix("CHAT_MSG_")
            .unwrap_or_default(),
    }
}

/// The kind's colour as the player has it (`0x4fb9c0`): the live table (`0xb746e8`)
/// `ChangeChatColor` writes, which the chat bubble tints with; its shipped one with no VM.
pub fn type_color(vm: Option<&crate::script::UiScript>, kind: ChatEventKind) -> [u8; 3] {
    vm.and_then(|vm| vm.chat_color(type_name(kind)))
        .unwrap_or_else(|| default_color(kind))
}

/// The kind's row in the shipped default colour table (`0x9fa558`).
pub fn default_color(kind: ChatEventKind) -> [u8; 3] {
    let key = type_name(kind);
    crate::script::default_chat_color(key)
        .unwrap_or_else(|| panic!("{key} is a fixed row of the reference's chat type table"))
}

/// Map a wire `ChatMsg` byte to its kind; `None` for a type vmangos never sends as wire chat (the
/// combat log) or one not modelled, which the router drops loudly.
pub fn kind_of_wire(chat_type: u8) -> Option<ChatEventKind> {
    use crate::frames::chat::event::ChatEventKind as K;
    use benilla_protocol::messages as m;
    Some(match chat_type {
        m::CHAT_MSG_SAY => K::Say,
        m::CHAT_MSG_PARTY => K::Party,
        m::CHAT_MSG_PARTY_LEADER => K::PartyLeader,
        m::CHAT_MSG_RAID => K::Raid,
        m::CHAT_MSG_GUILD => K::Guild,
        m::CHAT_MSG_OFFICER => K::Officer,
        m::CHAT_MSG_YELL => K::Yell,
        m::CHAT_MSG_WHISPER => K::Whisper,
        m::CHAT_MSG_WHISPER_INFORM => K::WhisperInform,
        m::CHAT_MSG_EMOTE => K::Emote,
        m::CHAT_MSG_TEXT_EMOTE => K::TextEmote,
        m::CHAT_MSG_SYSTEM => K::System,
        m::CHAT_MSG_MONSTER_SAY => K::MonsterSay,
        m::CHAT_MSG_MONSTER_PARTY => K::MonsterParty,
        m::CHAT_MSG_MONSTER_YELL => K::MonsterYell,
        m::CHAT_MSG_MONSTER_EMOTE => K::MonsterEmote,
        m::CHAT_MSG_CHANNEL => K::Channel,
        m::CHAT_MSG_CHANNEL_JOIN => K::ChannelJoin,
        m::CHAT_MSG_CHANNEL_LEAVE => K::ChannelLeave,
        m::CHAT_MSG_CHANNEL_LIST => K::ChannelList,
        m::CHAT_MSG_CHANNEL_NOTICE => K::ChannelNotice,
        m::CHAT_MSG_CHANNEL_NOTICE_USER => K::ChannelNoticeUser,
        m::CHAT_MSG_AFK => K::Afk,
        m::CHAT_MSG_DND => K::Dnd,
        m::CHAT_MSG_IGNORED => K::Ignored,
        m::CHAT_MSG_SKILL => K::Skill,
        m::CHAT_MSG_LOOT => K::Loot,
        m::CHAT_MSG_MONEY => K::Money,
        m::CHAT_MSG_OPENING => K::Opening,
        m::CHAT_MSG_TRADESKILLS => K::Tradeskills,
        m::CHAT_MSG_PET_INFO => K::PetInfo,
        m::CHAT_MSG_COMBAT_MISC_INFO => K::CombatMiscInfo,
        m::CHAT_MSG_COMBAT_XP_GAIN => K::CombatXpGain,
        m::CHAT_MSG_COMBAT_HONOR_GAIN => K::CombatHonorGain,
        m::CHAT_MSG_COMBAT_FACTION_CHANGE => K::CombatFactionChange,
        m::CHAT_MSG_RESTRICTED => K::Restricted,
        m::CHAT_MSG_TARGETICONS => K::TargetIcons,
        m::CHAT_MSG_MONSTER_WHISPER => K::MonsterWhisper,
        m::CHAT_MSG_RAID_BOSS_WHISPER => K::RaidBossWhisper,
        m::CHAT_MSG_RAID_LEADER => K::RaidLeader,
        m::CHAT_MSG_RAID_WARNING => K::RaidWarning,
        m::CHAT_MSG_RAID_BOSS_EMOTE => K::RaidBossEmote,
        m::CHAT_MSG_FILTERED => K::Filtered,
        m::CHAT_MSG_BATTLEGROUND => K::Battleground,
        m::CHAT_MSG_BATTLEGROUND_LEADER => K::BattlegroundLeader,
        m::CHAT_MSG_BG_SYSTEM_NEUTRAL => K::BgSystemNeutral,
        m::CHAT_MSG_BG_SYSTEM_ALLIANCE => K::BgSystemAlliance,
        m::CHAT_MSG_BG_SYSTEM_HORDE => K::BgSystemHorde,
        m::CHAT_MSG_ACHIEVEMENT => K::Achievement,
        m::CHAT_MSG_GUILD_ACHIEVEMENT => K::GuildAchievement,
        _ => return None,
    })
}

/// The 3.3.5a type a composed line of `kind` hands the add (`0x509dd0`'s second argument): the lane
/// whose event is the kind's, the arena-points line its unnamed `0x32` (`0x6d0ff4`); a whisper is 7,
/// ahead of the foreign whisper's 8 the handler rewrites to it (`0x50bfc7`).
pub fn wotlk_type_of_kind(kind: ChatEventKind) -> Option<u8> {
    use benilla_protocol::messages::{wotlk_chat_type as w, wotlk_chat_type_shared};
    if kind == ChatEventKind::ArenaPoints {
        return Some(w::ARENA_POINTS);
    }
    (w::SYSTEM..=w::TARGETICONS)
        .find(|&t| wotlk_chat_type_shared(t).and_then(kind_of_wire) == Some(kind))
}

/// The arg6 flag token for a wire chat-tag byte (vmangos `Player::GetChatTag`), read as
/// `CHAT_FLAG_<flag>`.
pub fn flag_of_tag(chat_tag: u8) -> &'static str {
    use benilla_protocol::messages::chat_tag as t;
    // The first bit set in the handler's order (`0x50c070`-`0x50c09a`).
    [
        (t::DEV, "DEV"),
        (t::GM, "GM"),
        (t::DND, "DND"),
        (t::AFK, "AFK"),
    ]
    .into_iter()
    .find(|(bit, _)| chat_tag & bit != 0)
    .map_or("", |(_, flag)| flag)
}

#[cfg(test)]
mod line_args_tests {
    use super::*;

    /// 3.3.5a's tag bits read as one flag, DEV over GM over DND over AFK (`0x50c070`-`0x50c09a`).
    #[test]
    fn the_chat_tag_reads_its_highest_flag() {
        assert_eq!(flag_of_tag(0x00), "");
        assert_eq!(flag_of_tag(0x01), "AFK");
        assert_eq!(flag_of_tag(0x03), "DND");
        assert_eq!(flag_of_tag(0x04), "GM");
        assert_eq!(flag_of_tag(0x07), "GM");
        assert_eq!(flag_of_tag(0x14), "DEV");
        assert_eq!(flag_of_tag(0x08), "");
    }

    fn say(sender_guid: u64) -> ChatEvent {
        ChatEvent {
            sender_guid,
            ..ChatEvent::text_only(ChatEventKind::Say, "hello".into())
        }
    }

    /// 1.12.1 fires ten; 3.3.5a appends the line id, the player's guid string and presence 0.
    #[test]
    fn a_3_3_5a_fire_appends_the_line_id_guid_and_presence() {
        assert_eq!(say(0x21).script_args().len(), 10);
        let args = say(0x21).script_args_with_line(7);
        assert_eq!(args.len(), 13);
        assert_eq!(args[10], ScriptValue::Int(7));
        assert_eq!(args[11], ScriptValue::Str("0x0000000000000021".into()));
        assert_eq!(args[12], ScriptValue::Int(0));
    }

    /// A creature's or a system line's guid stays out of arg12.
    #[test]
    fn only_a_player_guid_fills_arg12() {
        let creature = say(0xF130_0000_0001_0002).script_args_with_line(1);
        assert_eq!(creature[11], ScriptValue::Str(String::new()));
        let system = say(0).script_args_with_line(1);
        assert_eq!(system[11], ScriptValue::Str(String::new()));
    }
}
