//! The slash-command index: the aliases the player's own strings define, as `ChatEdit_ParseText` walks
//! them (`ChatFrame.lua:2164-2200`), and the macro commands.

use std::collections::HashMap;

/// The commands a macro's parse (`0x565c40`) keeps a line for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroCommandKind {
    /// A `#show` or `#showtooltip` line.
    Show,
    /// `/cast` and `/use`.
    Cast,
    /// `/castrandom` and `/userandom`.
    Random,
    /// `/castsequence`.
    Sequence,
    /// `/equip`.
    Equip,
    /// `/equipslot`.
    EquipToSlot,
}

/// The parse's command globals, in the order it tries them (`SLASH_<key>1` to `9`).
pub const MACRO_COMMANDS: [(&str, MacroCommandKind); 7] = [
    ("CAST", MacroCommandKind::Cast),
    ("CASTRANDOM", MacroCommandKind::Random),
    ("CASTSEQUENCE", MacroCommandKind::Sequence),
    ("USE", MacroCommandKind::Cast),
    ("USERANDOM", MacroCommandKind::Random),
    ("EQUIP", MacroCommandKind::Equip),
    ("EQUIP_TO_SLOT", MacroCommandKind::EquipToSlot),
];

/// A command benilla implements, named by its `SlashCmdList` index, the `SLASH_<INDEX><n>` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashIndex {
    Reply,
    Join,
    Leave,
    ListChannel,
    ChatAfk,
    ChatDnd,
    Random,
    Played,
    Help,
    Logout,
    Quit,
    Invite,
    Uninvite,
    Promote,
    Duel,
    DuelCancel,
    Pvp,
    Who,
    Friends,
    RemoveFriend,
    Ignore,
    Unignore,
    Trade,
    Inspect,
    Script,
    LootFfa,
    LootRoundRobin,
    LootMaster,
    Target,
    Assist,
    Follow,
    /// `/cast <name>`: the reference's handler calls `CastSpellByName(msg)` (`ChatFrame.lua:1120`).
    Cast,
    /// `/macro`, `/m`: the reference's `ShowMacroFrame()`.
    MacroUi,
    /// `/macrohelp`: the reference's five-line help text.
    MacroHelp,
    /// `/console <line>`: `ConsoleExec(msg)`, as the reference's handler (`ChatFrame.lua:671`).
    Console,
}

impl SlashIndex {
    /// The reference's index name, the `SLASH_<KEY><n>` prefix its aliases live under.
    pub fn key(self) -> &'static str {
        match self {
            Self::Reply => "REPLY",
            Self::Join => "JOIN",
            Self::Leave => "LEAVE",
            Self::ListChannel => "LIST_CHANNEL",
            Self::ChatAfk => "CHAT_AFK",
            Self::ChatDnd => "CHAT_DND",
            Self::Random => "RANDOM",
            Self::Played => "PLAYED",
            Self::Help => "HELP",
            Self::Logout => "LOGOUT",
            Self::Quit => "QUIT",
            Self::Invite => "INVITE",
            Self::Uninvite => "UNINVITE",
            Self::Promote => "PROMOTE",
            Self::Duel => "DUEL",
            Self::DuelCancel => "DUEL_CANCEL",
            Self::Pvp => "PVP",
            Self::Who => "WHO",
            Self::Friends => "FRIENDS",
            Self::RemoveFriend => "REMOVEFRIEND",
            Self::Ignore => "IGNORE",
            Self::Unignore => "UNIGNORE",
            Self::Trade => "TRADE",
            Self::Inspect => "INSPECT",
            Self::Script => "SCRIPT",
            Self::LootFfa => "LOOT_FFA",
            Self::LootRoundRobin => "LOOT_ROUNDROBIN",
            Self::LootMaster => "LOOT_MASTER",
            Self::Target => "TARGET",
            Self::Assist => "ASSIST",
            Self::Follow => "FOLLOW",
            Self::Cast => "CAST",
            Self::MacroUi => "MACRO",
            Self::MacroHelp => "MACROHELP",
            Self::Console => "CONSOLE",
        }
    }

    /// Every registered index; any other command answers `HELP_TEXT_SIMPLE`, as unknown ones do.
    pub const ALL: [Self; 35] = [
        Self::Reply,
        Self::Join,
        Self::Leave,
        Self::ListChannel,
        Self::ChatAfk,
        Self::ChatDnd,
        Self::Random,
        Self::Played,
        Self::Help,
        Self::Logout,
        Self::Quit,
        Self::Invite,
        Self::Uninvite,
        Self::Promote,
        Self::Duel,
        Self::DuelCancel,
        Self::Pvp,
        Self::Who,
        Self::Friends,
        Self::RemoveFriend,
        Self::Ignore,
        Self::Unignore,
        Self::Trade,
        Self::Inspect,
        Self::Script,
        Self::LootFfa,
        Self::LootRoundRobin,
        Self::LootMaster,
        Self::Target,
        Self::Assist,
        Self::Follow,
        Self::Cast,
        Self::MacroUi,
        Self::MacroHelp,
        Self::Console,
    ];
}

/// benilla's own diagnostic commands, in dev builds only; their aliases are literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevCmd {
    CastVis,
    ChatTest,
    PartyTest,
    Shot,
    Liquid,
    Reaction,
}

impl DevCmd {
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::CastVis => &["castvis"],
            Self::ChatTest => &["chattest"],
            Self::PartyTest => &["partytest"],
            Self::Shot => &["shot"],
            Self::Liquid => &["liquid"],
            Self::Reaction => &["reaction", "react"],
        }
    }

    pub const ALL: [Self; 6] = [
        Self::CastVis,
        Self::ChatTest,
        Self::PartyTest,
        Self::Shot,
        Self::Liquid,
        Self::Reaction,
    ];
}

/// What a typed `/command` resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// A reference `SlashCmdList` command benilla implements.
    Slash(SlashIndex),
    /// An emote alias, with its token's `EmotesText` id (`/lol` → LAUGH → 45).
    Emote { text_id: u32 },
    /// One of benilla's own instruments.
    Dev(DevCmd),
}

/// The first source to claim an alias keeps it: the reference's pass order, made static.
pub fn insert(map: &mut HashMap<String, Command>, alias: &str, cmd: Command) {
    let key = alias.trim().trim_start_matches('/').to_ascii_lowercase();
    if !key.is_empty() {
        map.entry(key).or_insert(cmd);
    }
}
