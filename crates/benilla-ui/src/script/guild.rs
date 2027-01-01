//! The guild bindings: roster, ranks, notes, MOTD, the event log and the membership verbs (12340's
//! table at `0xad0840`, registered by `0x5ca380`). 12340 keeps the guild as engine state the verbs
//! read at the call: the active player's descriptor (guild id and rank), the rank table
//! (`0xc21e60`) and its count (`0xc22ab8`), the sorted roster (`0xc22ad8`), the MOTD and info text,
//! the show-offline word (`0xc22abc`), the selected member's guid (`0xc22ac0`), the event log
//! (`0xc211e0`), and the guild cache's record for the rank names. Here the app keeps them and the
//! verbs read them through the lent view ([`super::LiveState`]); a verb that sends does it inside
//! its call ([`super::ScriptCall::Guild`]). Where no view is lent, a test's fixture answers.
//!
//! Two index bases: a roster `rankIndex` is 0-based with 0 the guild master, while the
//! `GuildControl*` family is 1-based, driven by the dropdown IDs (`FriendsFrame.lua:1760-1780`).

use mlua::{Lua, MultiValue, Value};

use super::binding_abi;
use super::get_text::global_text;
use super::Model;

/// The seventeen rank rights in `GuildControlGetRankFlags`' return order, which is also
/// `GuildControlSetRankFlag`'s index and the `GuildControlPopupFrameCheckbox<i>` order
/// (`FriendsFrame.lua:1782-1793`): 12340's `{mask, enabled}` table at `0xad07b8`. Not bit order:
/// Promote and Demote (5, 6) are `0x80` and `0x100`, above Invite and Remove (7, 8).
pub const RANK_RIGHT_BITS: [u32; 17] = [
    0x0000_0001, // 1  Guildchat Listen
    0x0000_0002, // 2  Guildchat Speak
    0x0000_0004, // 3  Officerchat Listen
    0x0000_0008, // 4  Officerchat Speak
    0x0000_0080, // 5  Promote
    0x0000_0100, // 6  Demote
    0x0000_0010, // 7  Invite Member
    0x0000_0020, // 8  Remove Member
    0x0000_1000, // 9  Set MOTD
    0x0000_2000, // 10 Edit Public Note
    0x0000_4000, // 11 View Officer Note
    0x0000_8000, // 12 Edit Officer Note
    0x0001_0000, // 13 Modify Guild Info
    0x0002_0000, // 14 the deprecated flag, which has no checkbox
    0x0004_0000, // 15 Withdraw Repair
    0x0008_0000, // 16 Withdraw Gold
    0x0010_0000, // 17 Create Guild Event
];

/// The three bank-tab rights `SetGuildBankTabPermissions` indexes, 1-based (`0xad07ac`): view,
/// deposit, update text.
const BANK_TAB_RIGHT_BITS: [u32; 3] = [0x1, 0x2, 0x4];

/// The bank tabs a rank record carries (`0x5cb285`'s loop of 6).
pub const BANK_TABS: usize = 6;

/// The rank table's records (`0xc21e60`, ten of 56 bytes).
pub const RANK_SLOTS: usize = 10;

/// One-based indices into [`RANK_RIGHT_BITS`], numbered as `GUILDCONTROL_OPTION<n>`.
mod right {
    pub(super) const PROMOTE: usize = 5;
    pub(super) const DEMOTE: usize = 6;
    pub(super) const INVITE: usize = 7;
    pub(super) const REMOVE: usize = 8;
    pub(super) const SET_MOTD: usize = 9;
    pub(super) const EDIT_PUBLIC_NOTE: usize = 10;
    pub(super) const VIEW_OFFICER_NOTE: usize = 11;
    pub(super) const EDIT_OFFICER_NOTE: usize = 12;
    pub(super) const MODIFY_GUILD_INFO: usize = 13;
    pub(super) const WITHDRAW_REPAIR: usize = 15;
    pub(super) const CREATE_GUILD_EVENT: usize = 17;
}

/// The fewest ranks: `GuildControlDelRank` sends only above it (`0x5cb3f0`).
pub const MIN_RANKS: u32 = 5;
/// The most ranks: `GuildControlAddRank` sends only below it (`0x5cb330`).
pub const MAX_RANKS: u32 = 10;

/// The rank indices `GuildControlSetRank` loads, 0-based; past them it clears the selection
/// (`0x5ca090`, `rank > 16`).
const CONTROL_RANKS: u32 = 17;

/// `GetGuildRosterLastOnline`'s four units, decomposed from the roster's one `f32` of days offline
/// (`0x5cabb0`). Each is an `_ftol2`, so a signed 32-bit integer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LastOnline {
    pub years: i32,
    pub months: i32,
    pub days: i32,
    pub hours: i32,
}

/// Days offline decomposed as `GetGuildRosterLastOnline` does (`0x5cabb0`): each step an `_ftol2`
/// (`0x5cac3c`, `0x5cac57`, `0x5cac6d`, `0x5cacae`: truncation, 0x80000000 for NaN and past the
/// i32 range), so a negative count of days answers negative units. The days are cast from the
/// remainder after months as computed; only the hours' subtraction reads it narrowed to f32
/// (`0x5cac6a` stores it, `0x5caca5` reads it back). The stock frame shows only the largest
/// non-zero unit, and all zeroes as under an hour (`FriendsFrame.lua:957-978`).
pub fn last_online(days: f32) -> LastOnline {
    use super::binding_abi::ftol;
    // f64 for the reference's x87 arithmetic, each product rounded once at the cast; it multiplies
    // by f32 reciprocals (`0xa19ce8`, `0xa19ce0`).
    const PER_YEAR: f32 = 1.0 / 365.0;
    const PER_MONTH: f32 = 1.0 / 30.0;
    let days = f64::from(days);
    let years = ftol(days * f64::from(PER_YEAR));
    let rem = days - f64::from(years) * 365.0;
    let months = ftol(rem * f64::from(PER_MONTH));
    let rem = rem - f64::from(months) * 30.0;
    let day = ftol(rem);
    LastOnline {
        years,
        months,
        days: day,
        hours: ftol((f64::from(rem as f32) - f64::from(day)) * 24.0),
    }
}

/// A unit's guild as `GetGuildInfo(unit)` reports it. `PLAYER_GUILDID` and `PLAYER_GUILDRANK` are
/// public descriptor fields, so every visible player carries one; the app names them through its
/// guild query cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitGuild {
    /// Never empty: an unresolved guild is `None`, as the binding takes the same nil path on a
    /// cache miss as for no guild.
    pub name: String,
    pub rank_name: String,
    /// 0-based, 0 the guild master.
    pub rank_index: u32,
}

/// The active player's guild fields, which every guild verb reads off the descriptor at the call
/// (`PLAYER_GUILDID`, `PLAYER_GUILDRANK`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuildPlayer {
    /// 0 guildless.
    pub guild_id: u32,
    /// 0-based, 0 the guild master.
    pub rank: u32,
}

/// One rank record of the rank table (`0xc21e60`): rights, the daily gold and each bank tab's
/// rights and daily withdrawals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuildRank {
    /// Tested with [`RANK_RIGHT_BITS`].
    pub rights: u32,
    /// The daily gold withdrawal: copper off the roster, and the gold amount
    /// `SetGuildBankWithdrawLimit` stores in place until the next roster (`0x5cb6f4`).
    pub money_per_day: u32,
    /// Per bank tab: its rights and its daily item withdrawals.
    pub tabs: [(u32, u32); BANK_TABS],
}

/// One roster row as `GetGuildRosterInfo` (`0x5cc9c0`) reads it, the DBC names resolved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuildMember {
    /// Not a Lua return: what the selection stores (`0x5caf40`).
    pub guid: u64,
    pub name: String,
    /// 0-based, 0 the guild master.
    pub rank: u32,
    pub level: u32,
    /// The class name in the member's gender (`0x7159e0`); `None` without a `ChrClasses` row.
    pub class: Option<String>,
    /// The zone's name; `None` without an `AreaTable` row.
    pub zone: Option<String>,
    pub note: String,
    pub officer_note: String,
    pub online: bool,
    /// The status byte: `0x2` AFK, `0x4` DND.
    pub status: u8,
    /// `ChrClasses`' file name (`"WARRIOR"`); `None` without a row.
    pub class_file: Option<String>,
    /// Days offline; 0 for an online member.
    pub last_online: f32,
}

/// The roster's counts and the show-offline word, as `GetNumGuildMembers` (`0x5ca130`) reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuildCounts {
    /// `[0xc22ab0]`.
    pub members: u32,
    /// `[0xc22ab4]`.
    pub online: u32,
    /// The show-offline word (`0xc22abc`), which the CVar's callback writes.
    pub show_offline: bool,
}

/// One event log row as `GetGuildEventInfo` (`0x5ccd90`) reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuildEventRow {
    /// 1 invite, 2 join, 3 promote, 4 demote, 5 remove, 6 quit.
    pub kind: u8,
    /// The names off the name cache, peeked with no ask; `None` while not cached.
    pub player1: Option<String>,
    pub player2: Option<String>,
    /// The rank a promote or demote reached, 0-based; 0 for the other kinds.
    pub rank: u8,
    /// Unix seconds when the event happened: arrival time less its age (`0x5ca6a0`).
    pub time: u32,
}

/// The rank-control popup's staging buffer: 12340's control rank (`0xad07a8`) and the `enabled`
/// halves of the flag table (`0xad07b8`), which only the verbs touch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuildRankEdit {
    /// The 1-based rank `GuildControlSetRank` last loaded, 0 for none (12340's -1).
    pub rank: u32,
    /// The seventeen staged checkboxes in [`RANK_RIGHT_BITS`] order, one slot per flag, so the
    /// save leaves every other bit of the live rights alone.
    pub staged: [bool; 17],
}

/// A test's guild, read where no view is lent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuildState {
    /// The active player's guild fields; `None` with no player object.
    pub player: Option<GuildPlayer>,
    /// `[0xc22ab8]`.
    pub rank_count: u32,
    /// The rank table by rank id; zeros past it.
    pub ranks: Vec<GuildRank>,
    /// Our guild's record's rank names; `None` until cached.
    pub rank_names: Option<Vec<String>>,
    /// The record misses a verb left waiting on the roster callback (`0x5cc990`).
    pub record_waits: u32,
    /// The roster, in sorted order.
    pub members: Vec<GuildMember>,
    /// The show-offline word (`0xc22abc`).
    pub show_offline: bool,
    pub motd: String,
    pub info_text: String,
    /// The selected member's guid, 0 for none.
    pub selected: u64,
    /// The event log, as the last answer wrote it.
    pub events: Vec<GuildEventRow>,
    /// Our guild's tabard fields, as the tabard verbs read the record.
    pub tabard: Option<[i32; 5]>,
}

/// The guild sends a verb makes inside its call, applied by the app ([`super::ScriptCall::Guild`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuildRequest {
    /// `GuildRoster()` (`0x5cb810` -> `0x5ca9b0`): `CMSG_GUILD_ROSTER` unless the 10 s throttle
    /// holds.
    Roster,
    /// `GuildInfo()` (`0x515c50`): `CMSG_GUILD_INFO`.
    Info,
    /// `AcceptGuild()` (`0x51abd0`).
    Accept,
    /// `DeclineGuild()` (`0x51ac00`).
    Decline,
    /// `GuildLeave()` (`0x515b70`).
    Leave,
    /// `GuildDisband()` (`0x515be0`).
    Disband,
    /// `GuildInvite(name)` (`0x522a20`).
    Invite(String),
    /// `GuildUninvite(name)` (`0x522af0`).
    Uninvite(String),
    /// `GuildPromote(name)` (`0x522bc0`).
    Promote(String),
    /// `GuildDemote(name)` (`0x522c90`).
    Demote(String),
    /// `GuildSetLeader(name)` (`0x522d60`).
    SetLeader(String),
    /// `GuildSetMOTD(text)` (`0x515a90`): the text scrubbed to 129 characters.
    SetMotd(String),
    /// `SetGuildInfoText(text)` (`0x5cb820`): the text scrubbed to 501 characters.
    SetInfoText(String),
    /// `GuildRosterSetPublicNote` / `GuildRosterSetOfficerNote` (`0x5cad00`, `0x5cae20`): the
    /// 0-based roster row; a stored note unlike `raw` sends the member's name and `scrubbed`.
    SetNote {
        index: u32,
        raw: String,
        scrubbed: String,
        officer: bool,
    },
    /// `GuildControlSaveRank(name)` as one `CMSG_GUILD_RANK` for the loaded rank (`0x5cb170`): the
    /// rank 0-based, the folded rights, the scrubbed name, the withdraw limit times 10000 and the
    /// six bank tabs' rights and withdrawals.
    SaveRank {
        rank_index: u32,
        rights: u32,
        name: String,
        money_per_day: u32,
        tabs: [(u32, u32); BANK_TABS],
    },
    /// `GuildControlAddRank(name)` (`0x5cb330`), the name scrubbed.
    AddRank(String),
    /// `GuildControlDelRank()` (`0x5cb3f0`): an empty `CMSG_GUILD_DEL_RANK`.
    DelRank,
    /// `QueryGuildEventLog()` (`0x5cc470`): `MSG_GUILD_EVENT_LOG_QUERY`.
    QueryEventLog,
}

impl super::UiScript {
    /// A test's guild, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_guild(&mut self, state: GuildState) {
        self.model_mut().fixture_guild = state;
    }

    /// A test's guild as the verbs left it.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn guild_fixture(&self) -> GuildState {
        self.model_ref().fixture_guild.clone()
    }

    /// The guild sends queued with no view lent to apply them.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_guild_requests(&mut self) -> Vec<GuildRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Guild(request) => Some(request.clone()),
            _ => None,
        })
    }
}

/// A guild verb's send, inside the call.
fn request(lua: &Lua, request: GuildRequest) {
    super::calls::make(lua, super::ScriptCall::Guild(request));
}

/// Read through the lent view, else the fixture.
fn read<R>(
    lua: &Lua,
    live: impl FnOnce(&dyn super::LiveState) -> Option<R>,
    fixture: impl FnOnce(&GuildState) -> R,
) -> R {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    read_in(&model, live, fixture)
}

/// [`read`] for a caller holding the model.
fn read_in<R>(
    model: &Model,
    live: impl FnOnce(&dyn super::LiveState) -> Option<R>,
    fixture: impl FnOnce(&GuildState) -> R,
) -> R {
    match super::read_live(live) {
        Some(Some(r)) => r,
        _ => fixture(&model.fixture_guild),
    }
}

/// Write through the lent view, else the fixture.
fn write<R>(
    lua: &Lua,
    live: impl FnOnce(&mut dyn super::LiveState) -> Option<R>,
    fixture: impl FnOnce(&mut GuildState) -> R,
) -> R {
    if let Some(Some(r)) = super::write_live(live) {
        return r;
    }
    fixture(&mut crate::script::model_mut_of(lua).fixture_guild)
}

/// The active player's guild fields; `None` with no player object.
pub(super) fn player_in(model: &Model) -> Option<GuildPlayer> {
    read_in(model, |l| l.guild_player(), |f| f.player)
}

/// The rank table's record `rank`. Deviation: zeros past the ten records, where 12340's reads run
/// past its array.
pub(super) fn rank_in(model: &Model, rank: u32) -> GuildRank {
    read_in(
        model,
        |l| l.guild_rank(rank),
        |f| f.ranks.get(rank as usize).copied().unwrap_or_default(),
    )
}

/// The rank count the last roster gave (`[0xc22ab8]`).
pub(super) fn rank_count_in(model: &Model) -> u32 {
    read_in(model, |l| l.guild_rank_count(), |f| f.rank_count)
}

/// Whether our rank holds `bit`: a player in a guild whose rank record has it, as every `Can*`
/// predicate tests (`0x5cbcf0`-`0x5cc360`, `0x5cbca0`).
pub(super) fn has_right_in(model: &Model, bit: u32) -> bool {
    player_in(model)
        .filter(|p| p.guild_id != 0)
        .is_some_and(|p| rank_in(model, p.rank).rights & bit != 0)
}

/// Our rank's bank tab `tab` (0-based): rights and daily withdrawals, 0s with no player or a tab
/// past six (`0x5a41c0`, `0x5a41f0`, the rank off the descriptor).
pub(super) fn own_tab_in(model: &Model, tab: u8) -> (u32, u32) {
    match player_in(model) {
        Some(p) if usize::from(tab) < BANK_TABS => rank_in(model, p.rank).tabs[usize::from(tab)],
        _ => (0, 0),
    }
}

/// Whether a roster row's name is `name`, case-insensitively, as `UnitIsInMyGuild`'s walk reads
/// the sorted roster (`0x60c550`).
pub(super) fn roster_has_name_in(model: &Model, name: &str) -> bool {
    let count = read_in(
        model,
        |l| l.guild_counts().map(|c| c.members),
        |f| f.members.len() as u32,
    );
    (0..count).any(|i| {
        read_in(
            model,
            |l| l.guild_member(i),
            |f| f.members.get(i as usize).cloned(),
        )
        .is_some_and(|m| m.name.eq_ignore_ascii_case(name))
    })
}

fn model_ref(lua: &Lua) -> mlua::AppDataRef<'_, crate::script::ModelCell> {
    lua.app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
}

fn player(lua: &Lua) -> Option<GuildPlayer> {
    player_in(&model_ref(lua))
}

fn rank(lua: &Lua, rank: u32) -> GuildRank {
    rank_in(&model_ref(lua), rank)
}

fn rank_count(lua: &Lua) -> u32 {
    rank_count_in(&model_ref(lua))
}

fn has_right(lua: &Lua, index: usize) -> bool {
    has_right_in(&model_ref(lua), RANK_RIGHT_BITS[index - 1])
}

fn counts(lua: &Lua) -> GuildCounts {
    read(
        lua,
        |l| l.guild_counts(),
        |f| GuildCounts {
            members: f.members.len() as u32,
            online: f.members.iter().filter(|m| m.online).count() as u32,
            show_offline: f.show_offline,
        },
    )
}

/// The roster row at 0-based `index`; `None` past the count.
fn member(lua: &Lua, index: u32) -> Option<GuildMember> {
    read(
        lua,
        |l| l.guild_member(index),
        |f| f.members.get(index as usize).cloned(),
    )
}

/// Our guild's record in the guild cache (`0x67d930` with the roster callback `0x5cc990`): whether
/// it is held. A miss leaves the callback, which fires a bare `GUILD_ROSTER_UPDATE` when the record
/// lands; guild 0 has no record and registers nothing.
fn record_wait(lua: &Lua) -> bool {
    write(
        lua,
        |l| l.guild_record_wait(),
        |f| {
            if f.player.is_none_or(|p| p.guild_id == 0) {
                return false;
            }
            if f.rank_names.is_none() {
                f.record_waits += 1;
            }
            f.rank_names.is_some()
        },
    )
}

/// The held record's rank name. Deviation: `""` past the ten names, where 12340 reads past them.
fn rank_name(lua: &Lua, rank: u32) -> String {
    read(
        lua,
        |l| l.guild_rank_name(rank),
        |f| {
            f.rank_names
                .as_ref()
                .and_then(|n| n.get(rank as usize).cloned())
                .unwrap_or_default()
        },
    )
}

/// The control rank's record, 12340's `[0xad07a8]` index. Deviation: zeros with none loaded, where
/// 12340 reads the record before the table (`-1`).
fn control_rank(lua: &Lua) -> Option<(u32, GuildRank)> {
    let control = model_ref(lua).guild_control.rank;
    let index = control.checked_sub(1)?;
    Some((index, rank(lua, index)))
}

/// Write the control rank's record in place, as the bank-half setters do; nothing with none loaded.
fn edit_control_rank(lua: &Lua, edit: impl FnOnce(&mut GuildRank)) {
    let Some((index, mut record)) = control_rank(lua) else {
        return;
    };
    edit(&mut record);
    write(
        lua,
        |l| l.set_guild_rank(index, record).then_some(()),
        |f| {
            let i = index as usize;
            if f.ranks.len() <= i {
                f.ranks.resize(i + 1, GuildRank::default());
            }
            f.ranks[i] = record;
        },
    );
}

/// `(uint32)lua_tonumber(L, 1) - 1`: the 0-based row of a 1-based Lua index; 0 and a negative wrap
/// past every list.
fn row(n: i32) -> u32 {
    (n as u32).wrapping_sub(1)
}

/// A string return, nil when absent: the bindings push nil for a missing DBC row.
fn opt_string(lua: &Lua, s: Option<&str>) -> mlua::Result<Value> {
    s.map_or(Ok(Value::Nil), |s| lua.create_string(s).map(Value::String))
}

/// The string scrub (`0x7e1830`): pipes stripped, the buffer's bytes and `max_chars - 1`
/// characters kept, cut at a line break when asked.
fn scrub(text: &str, max_chars: usize, size: usize, cut_lines: bool) -> String {
    super::calendar::scrub(text, max_chars, size, cut_lines)
}

/// A rank name as the save and add verbs send it: scrubbed into a 16-byte buffer, which strips
/// pipes, cuts at a line break and keeps fifteen characters (`0x7e1830`).
fn scrubbed_rank_name(name: &str) -> String {
    scrub(name, 16, 64, true)
}

/// The newline truncation (`0x7e1640`): a CR, an LF, or a `\n` or `|n` escape ends the text.
pub fn truncate_new_lines(text: &str) -> &str {
    &text[..new_line_cut(text.as_bytes())]
}

/// [`truncate_new_lines`] on bytes: the length the truncation leaves, always before an ASCII byte.
pub fn new_line_cut(bytes: &[u8]) -> usize {
    (0..bytes.len())
        .find(|&i| match bytes[i] {
            b'\r' | b'\n' => true,
            b'\\' | b'|' => bytes.get(i + 1) == Some(&b'n'),
            _ => false,
        })
        .unwrap_or(bytes.len())
}

/// The `guildShowOffline` CVar's callback (`0x512730` -> `0x5ca870`), run inside whichever call
/// sets it: a moved show-offline word re-sorts a roster with members and fires a bare
/// `GUILD_ROSTER_UPDATE` in the call (`0x5ca89a`, `0x5ca8a6`).
pub(super) fn show_offline_callback(lua: &Lua, on: bool) {
    let fire = write(
        lua,
        |l| l.set_guild_show_offline(on),
        |f| {
            let moved = f.show_offline != on;
            f.show_offline = on;
            moved && !f.members.is_empty()
        },
    );
    if fire {
        super::tick::fire_event_into(lua, "GUILD_ROSTER_UPDATE", Vec::new());
    }
}

/// The empty roster row (`0x5ccc21`): `nil, nil, 0, 0, nil, nil, nil, nil, nil, "", nil`.
fn empty_row(lua: &Lua) -> mlua::Result<MultiValue> {
    let mut out = vec![Value::Nil; 11];
    out[2] = Value::Integer(0);
    out[3] = Value::Integer(0);
    out[9] = Value::String(lua.create_string("")?);
    Ok(MultiValue::from_vec(out))
}

/// Register the guild globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // ── Membership and identity ──────────────────────────────────────────────────────────────
    // CanGuildBankRepair() (`0x5cc200`): 1 while in a guild whose rank table gives our rank
    // Withdraw Repair; it tests neither the bank's money nor the cost.
    g.set(
        "CanGuildBankRepair",
        lua.create_function(|lua, ()| {
            Ok(binding_abi::flag(has_right(lua, right::WITHDRAW_REPAIR)))
        })?,
    )?;
    // GetGuildBankMoney() (`0x5a4440`) and GetGuildBankWithdrawMoney() (`0x5a44a0`): the two stored
    // values as numbers.
    g.set(
        "GetGuildBankMoney",
        lua.create_function(|_, ()| Ok(super::guild_bank::bank_money() as f64))?,
    )?;
    g.set(
        "GetGuildBankWithdrawMoney",
        lua.create_function(|_, ()| {
            Ok(i64::from(
                super::read_live(|l| l.guild_bank_withdraw_money()).unwrap_or(0),
            ))
        })?,
    )?;

    // IsInGuild() (`0x60db20`): our descriptor's guild id, so it answers before any roster.
    g.set(
        "IsInGuild",
        lua.create_function(|lua, ()| {
            Ok(binding_abi::flag(
                player(lua).is_some_and(|p| p.guild_id != 0),
            ))
        })?,
    )?;

    // IsGuildLeader() (`0x60db80`): in a guild at rank 0.
    g.set(
        "IsGuildLeader",
        lua.create_function(|lua, ()| {
            Ok(binding_abi::flag(
                player(lua).is_some_and(|p| p.guild_id != 0 && p.rank == 0),
            ))
        })?,
    )?;

    // GetGuildInfo(unit) → guildName, rankName, rankIndex, per unit because the rank fields are
    // public: it reads the unit snapshot, not the player's guild. An unrecognised token raises; a
    // recognised but unresolvable token, a non-player, a guildless player and an unarrived guild
    // record all answer `nil, nil, 0`, the third the number 0.
    g.set(
        "GetGuildInfo",
        lua.create_function(|lua, unit: Option<String>| {
            let model = model_ref(lua);
            let Some(state) = unit.as_deref().and_then(|u| model.unit(u)) else {
                return Ok((Value::Nil, Value::Nil, Value::Integer(0)));
            };
            // The object's guild record, asked for on a miss (`0x5eab7a`); a fixture's push.
            let guild = match super::read_live(|l| l.unit_guild(state.guid)).flatten() {
                Some(live) => live,
                None => state.guild.clone(),
            };
            let Some(guild) = guild.as_ref() else {
                return Ok((Value::Nil, Value::Nil, Value::Integer(0)));
            };
            Ok((
                Value::String(lua.create_string(&guild.name)?),
                Value::String(lua.create_string(&guild.rank_name)?),
                Value::Integer(i64::from(guild.rank_index)),
            ))
        })?,
    )?;

    // ── The roster ───────────────────────────────────────────────────────────────────────────
    // GetNumGuildMembers([all]) (`0x5ca130`): every member with the show-offline word or `all`
    // (argument 1 as a boolean, default 0), else the online count.
    g.set(
        "GetNumGuildMembers",
        lua.create_function(|lua, args: MultiValue| {
            let all = binding_abi::bool_or_default(args.front(), false);
            let c = counts(lua);
            Ok(i64::from(if c.show_offline || all {
                c.members
            } else {
                c.online
            }))
        })?,
    )?;

    // GetGuildRosterInfo(index) → name, rank, rankIndex, level, class, zone, note, officernote,
    // online, status, classFileName (`0x5cc9c0`). With no player, no guild record (the miss leaves
    // the roster callback, `0x5cca2e`) or an index past the count, the empty row (`0x5ccc21`).
    g.set(
        "GetGuildRosterInfo",
        lua.create_function(|lua, index: Value| {
            let index = binding_abi::chop_arg(lua, index, "Usage: GetGuildRosterInfo(index)")?;
            if player(lua).is_none() || !record_wait(lua) {
                return empty_row(lua);
            }
            let Some(m) = member(lua, row(index)) else {
                return empty_row(lua);
            };
            let status = if m.status & 0x4 != 0 {
                global_text(lua, "CHAT_FLAG_DND")
            } else if m.status & 0x2 != 0 {
                global_text(lua, "CHAT_FLAG_AFK")
            } else {
                String::new()
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&m.name)?),
                Value::String(lua.create_string(rank_name(lua, m.rank))?),
                Value::Integer(i64::from(m.rank)),
                Value::Integer(i64::from(m.level)),
                opt_string(lua, m.class.as_deref())?,
                opt_string(lua, m.zone.as_deref())?,
                Value::String(lua.create_string(&m.note)?),
                Value::String(lua.create_string(&m.officer_note)?),
                binding_abi::flag(m.online),
                Value::String(lua.create_string(status)?),
                opt_string(lua, m.class_file.as_deref())?,
            ]))
        })?,
    )?;

    // GetGuildRosterLastOnline(index) → years, months, days, hours (`0x5cabb0`): four nils for an
    // online member or an index past the count.
    g.set(
        "GetGuildRosterLastOnline",
        lua.create_function(|lua, index: Value| {
            let index =
                binding_abi::chop_arg(lua, index, "Usage: GetGuildRosterLastOnline(index)")?;
            let Some(m) = member(lua, row(index)).filter(|m| !m.online) else {
                return Ok((Value::Nil, Value::Nil, Value::Nil, Value::Nil));
            };
            let last = last_online(m.last_online);
            Ok((
                Value::Integer(i64::from(last.years)),
                Value::Integer(i64::from(last.months)),
                Value::Integer(i64::from(last.days)),
                Value::Integer(i64::from(last.hours)),
            ))
        })?,
    )?;

    // GetGuildRosterMOTD() (`0x5ca190`) / GetGuildInfoText() (`0x5ca330`): the stored texts.
    g.set(
        "GetGuildRosterMOTD",
        lua.create_function(|lua, ()| {
            let motd = read(lua, |l| l.guild_motd(), |f| f.motd.clone());
            lua.create_string(motd)
        })?,
    )?;
    g.set(
        "GetGuildInfoText",
        lua.create_function(|lua, ()| {
            let text = read(lua, |l| l.guild_info_text(), |f| f.info_text.clone());
            lua.create_string(text)
        })?,
    )?;

    // GetGuildRosterSelection() (`0x5cafd0`): the stored guid's row, 1-based, 0 for none or a
    // member no longer listed (`0x5ca950`).
    g.set(
        "GetGuildRosterSelection",
        lua.create_function(|lua, ()| {
            let index = read(
                lua,
                |l| l.guild_selection(),
                |f| {
                    f.members
                        .iter()
                        .position(|m| f.selected != 0 && m.guid == f.selected)
                        .map_or(0, |i| i as u32 + 1)
                },
            );
            Ok(i64::from(index))
        })?,
    )?;
    // SetGuildRosterSelection(index) (`0x5caf40`): the row's guid, 0 past the count; no event.
    g.set(
        "SetGuildRosterSelection",
        lua.create_function(|lua, index: Value| {
            let index = binding_abi::chop_arg(lua, index, "Usage: SetGuildRosterSelection(index)")?;
            let index = row(index);
            write(
                lua,
                |l| l.select_guild_member(index).then_some(()),
                |f| f.selected = f.members.get(index as usize).map_or(0, |m| m.guid),
            );
            Ok(())
        })?,
    )?;

    // GetGuildRosterShowOffline() (`0x5ca1e0`): the `guildShowOffline` CVar's integer, not the
    // word the count reads.
    g.set(
        "GetGuildRosterShowOffline",
        lua.create_function(|lua, ()| {
            let on = model_ref(lua)
                .cvars
                .get("guildshowoffline")
                .is_some_and(|s| super::cvars::sstr_to_int(&s.value) != 0);
            Ok(binding_abi::flag(on))
        })?,
    )?;
    // SetGuildRosterShowOffline([flag]) (`0x5ca1b0`): the CVar set to argument 1 as a boolean,
    // default 1, with its callback ([`show_offline_callback`]).
    g.set(
        "SetGuildRosterShowOffline",
        lua.create_function(|lua, args: MultiValue| {
            let on = binding_abi::bool_or_default(args.front(), true);
            let value = if on { "1" } else { "0" };
            super::cvars::set_callback(lua, "guildShowOffline", value);
            super::cvars::write_cvar(
                &mut crate::script::model_mut_of(lua),
                "guildShowOffline",
                value.to_string(),
            );
            Ok(())
        })?,
    )?;

    // SortGuildRoster(type) (`0x5cb000` -> `0x5ca8b0`): the column promoted on the chain, the
    // roster sorted, then a bare `GUILD_ROSTER_UPDATE` in the call, members or not (`0x5ca937`).
    // Case-insensitive; anything else sorts by name.
    g.set(
        "SortGuildRoster",
        lua.create_function(|lua, field: Value| {
            let field = binding_abi::string_arg(lua, field, "Usage: SortGuildRoster(\"type\")")?;
            let column = [
                ("level", 1),
                ("class", 4),
                ("group", 5),
                ("rank", 0),
                ("zone", 3),
                ("online", 6),
                ("note", 7),
            ]
            .into_iter()
            .find(|(name, _)| field.eq_ignore_ascii_case(name))
            .map_or(2, |(_, column)| column);
            write(lua, |l| l.sort_guild_roster(column).then_some(()), |_| ());
            super::tick::fire_event_into(lua, "GUILD_ROSTER_UPDATE", Vec::new());
            Ok(())
        })?,
    )?;

    // CloseGuildRoster() (`0x8e5250`): a no-op that sends nothing.
    g.set("CloseGuildRoster", lua.create_function(|_, ()| Ok(()))?)?;

    // GuildRoster() (`0x5cb810`), GuildInfo() (`0x515c50`), GuildLeave() (`0x515b70`) and
    // GuildDisband() (`0x515be0`) send with no gate; AcceptGuild() (`0x51abd0`) and DeclineGuild()
    // (`0x51ac00`) only with a player object.
    for (global, req, gated) in [
        ("GuildRoster", GuildRequest::Roster, false),
        ("GuildInfo", GuildRequest::Info, false),
        ("AcceptGuild", GuildRequest::Accept, true),
        ("DeclineGuild", GuildRequest::Decline, true),
        ("GuildLeave", GuildRequest::Leave, false),
        ("GuildDisband", GuildRequest::Disband, false),
    ] {
        g.set(
            global,
            lua.create_function(move |lua, ()| {
                if !gated || player(lua).is_some() {
                    request(lua, req.clone());
                }
                Ok(())
            })?,
        )?;
    }

    // ── The by-name verbs ────────────────────────────────────────────────────────────────────
    // Five name-taking verbs (`0x522a20`-`0x522d60`): a missing name posts
    // `ERR_COMMAND_NEEDS_TARGET` (`0x522ace`), one over 48 bytes raises, and any other is sent,
    // the empty string included.
    for (global, make) in [
        ("GuildInvite", GuildRequest::Invite as fn(String) -> _),
        ("GuildUninvite", GuildRequest::Uninvite as fn(String) -> _),
        ("GuildPromote", GuildRequest::Promote as fn(String) -> _),
        ("GuildDemote", GuildRequest::Demote as fn(String) -> _),
        ("GuildSetLeader", GuildRequest::SetLeader as fn(String) -> _),
    ] {
        g.set(
            global,
            lua.create_function(move |lua, name: Value| {
                let Some(name) = lua.coerce_string(name)? else {
                    crate::script::ui_errors::show_now(lua, "ERR_COMMAND_NEEDS_TARGET");
                    return Ok(());
                };
                if name.as_bytes().len() > 48 {
                    return Err(mlua::Error::RuntimeError("Name too long".into()));
                }
                request(lua, make(name.to_string_lossy()));
                Ok(())
            })?,
        )?;
    }

    // GuildSetMOTD(text) (`0x515a90`): scrubbed to 129 characters with the line cut, then sent;
    // nothing is stored until `GE_MOTD` or a roster.
    g.set(
        "GuildSetMOTD",
        lua.create_function(|lua, text: Value| {
            let text = binding_abi::string_arg(lua, text, "Usage: GuildSetMOTD(\"message\")")?;
            let scrubbed = if text.is_empty() {
                text
            } else {
                scrub(&text, 129, 516, true)
            };
            request(lua, GuildRequest::SetMotd(scrubbed));
            Ok(())
        })?,
    )?;
    // SetGuildInfoText(text) (`0x5cb820`): scrubbed to 501 characters, then sent; nothing stored.
    g.set(
        "SetGuildInfoText",
        lua.create_function(|lua, text: Value| {
            let text = binding_abi::string_arg(lua, text, "Usage: SetGuildInfoText(text)")?;
            let scrubbed = if text.is_empty() {
                text
            } else {
                scrub(&text, 501, 2004, false)
            };
            request(lua, GuildRequest::SetInfoText(scrubbed));
            Ok(())
        })?,
    )?;

    // GuildRosterSetPublicNote(index, note) (`0x5cad00`) / GuildRosterSetOfficerNote (`0x5cae20`):
    // the note scrubbed to 32 characters; the app compares the stored note with the raw one and
    // sends the member's name and the scrubbed note on a difference, storing nothing.
    for (global, officer, usage) in [
        (
            "GuildRosterSetPublicNote",
            false,
            "Usage: GuildRosterSetPublicNote(index, note)",
        ),
        (
            "GuildRosterSetOfficerNote",
            true,
            "Usage: GuildRosterSetOfficerNote(index, note)",
        ),
    ] {
        g.set(
            global,
            lua.create_function(move |lua, args: MultiValue| {
                let mut args = args.into_iter();
                let index = binding_abi::chop_arg(lua, args.next().unwrap_or(Value::Nil), usage)?;
                let note = binding_abi::string_arg(lua, args.next().unwrap_or(Value::Nil), usage)?;
                let scrubbed = scrub(&note, 32, 128, true);
                request(
                    lua,
                    GuildRequest::SetNote {
                        index: row(index),
                        raw: note,
                        scrubbed,
                        officer,
                    },
                );
                Ok(())
            })?,
        )?;
    }

    // ── The permission predicates ────────────────────────────────────────────────────────────
    // Ten predicates, each one bit of our rank's rights in a guild (`0x5cbcf0`-`0x5cc360`).
    for (global, index) in [
        ("CanGuildPromote", right::PROMOTE),
        ("CanGuildDemote", right::DEMOTE),
        ("CanGuildInvite", right::INVITE),
        ("CanGuildRemove", right::REMOVE),
        ("CanEditMOTD", right::SET_MOTD),
        ("CanEditPublicNote", right::EDIT_PUBLIC_NOTE),
        ("CanViewOfficerNote", right::VIEW_OFFICER_NOTE),
        ("CanEditOfficerNote", right::EDIT_OFFICER_NOTE),
        ("CanEditGuildInfo", right::MODIFY_GUILD_INFO),
        ("CanEditGuildEvent", right::CREATE_GUILD_EVENT),
    ] {
        g.set(
            global,
            lua.create_function(move |lua, ()| Ok(binding_abi::flag(has_right(lua, index))))?,
        )?;
    }

    // ── The rank-control popup ───────────────────────────────────────────────────────────────
    // GuildControlGetNumRanks() (`0x5ca220`): the roster's rank count.
    g.set(
        "GuildControlGetNumRanks",
        lua.create_function(|lua, ()| Ok(i64::from(rank_count(lua))))?,
    )?;

    // GuildControlGetRankName(index) (`0x5ccc90`): with a player and a rank under the count, the
    // guild record's name (a miss leaves the roster callback, `0x5ccd35`), cut at a line break;
    // else `""`.
    g.set(
        "GuildControlGetRankName",
        lua.create_function(|lua, index: Value| {
            let index = binding_abi::chop_arg(lua, index, "Usage: GuildControlGetRankName(index)")?;
            let index = row(index);
            let name = if player(lua).is_some() && index < rank_count(lua) && record_wait(lua) {
                truncate_new_lines(&rank_name(lua, index)).to_string()
            } else {
                String::new()
            };
            lua.create_string(name)
        })?,
    )?;

    // GuildControlSetRank(index) (`0x5ca260` → `0x5ca090`): load a 1-based rank into the staging
    // buffer, each slot seeded from its live rights; past seventeen, or 0, clears the selection.
    g.set(
        "GuildControlSetRank",
        lua.create_function(|lua, index: Value| {
            let index = binding_abi::ftol_arg(lua, index, "Usage: GuildControlSetRank(rank)")?;
            let loaded = u32::try_from(index)
                .ok()
                .filter(|i| (1..=CONTROL_RANKS).contains(i))
                .unwrap_or(0);
            let rights = loaded.checked_sub(1).map_or(0, |i| rank(lua, i).rights);
            let mut staged = [false; 17];
            for (slot, bit) in staged.iter_mut().zip(RANK_RIGHT_BITS) {
                *slot = rights & bit != 0;
            }
            let mut model = crate::script::model_mut_of(lua);
            model.guild_control.rank = loaded;
            model.guild_control.staged = staged;
            Ok(())
        })?,
    )?;

    // GuildControlGetRankFlags() (`0x5cc3e0`): seventeen returns in `RANK_RIGHT_BITS` order, from
    // the loaded rank's live rights, never the staging buffer, each nil outside a guild.
    g.set(
        "GuildControlGetRankFlags",
        lua.create_function(|lua, ()| {
            let rights = control_rank(lua).map_or(0, |(_, r)| r.rights);
            let in_guild = player(lua).is_some_and(|p| p.guild_id != 0);
            Ok(MultiValue::from_vec(
                RANK_RIGHT_BITS
                    .iter()
                    .map(|bit| binding_abi::flag(in_guild && rights & bit != 0))
                    .collect(),
            ))
        })?,
    )?;

    // GuildControlSetRankFlag(index, enabled) (`0x5ca2b0`): stage one checkbox, 1 to 17, by
    // argument 2 as a boolean, default 0.
    g.set(
        "GuildControlSetRankFlag",
        lua.create_function(|lua, args: MultiValue| {
            let mut args = args.into_iter();
            let index = binding_abi::chop_arg(
                lua,
                args.next().unwrap_or(Value::Nil),
                "Usage: GuildControlSetRankFlag(index, enabled)",
            )?;
            let enabled = binding_abi::bool_or_default(args.next().as_ref(), false);
            let slot = row(index) as usize;
            if slot < RANK_RIGHT_BITS.len() {
                crate::script::model_mut_of(lua).guild_control.staged[slot] = enabled;
            }
            Ok(())
        })?,
    )?;

    // GuildControlSaveRank(name) (`0x5cb170`): an empty name is a silent no-op, and so is a loaded
    // rank at or past the roster's rank count; otherwise the scrubbed name, the staged flags folded
    // over the live rights (`or mask` / `and ~mask`), the withdraw limit times 10000 and the six
    // bank tabs, as one `CMSG_GUILD_RANK`.
    g.set(
        "GuildControlSaveRank",
        lua.create_function(|lua, name: Value| {
            let name = binding_abi::string_arg(lua, name, "Usage: GuildControlSaveRank(name)")?;
            if name.is_empty() {
                return Ok(());
            }
            let Some((rank_index, record)) = control_rank(lua) else {
                return Ok(());
            };
            if rank_index >= rank_count(lua) {
                return Ok(());
            }
            let staged = model_ref(lua).guild_control.staged;
            let mut rights = record.rights;
            for (on, bit) in staged.iter().zip(RANK_RIGHT_BITS) {
                if *on {
                    rights |= bit;
                } else {
                    rights &= !bit;
                }
            }
            request(
                lua,
                GuildRequest::SaveRank {
                    rank_index,
                    rights,
                    name: scrubbed_rank_name(&name),
                    money_per_day: record.money_per_day.wrapping_mul(10_000),
                    tabs: record.tabs,
                },
            );
            Ok(())
        })?,
    )?;

    // GuildControlAddRank(name) (`0x5cb330`): an empty name is a silent no-op, and so is a guild
    // already at `MAX_RANKS`; the name is scrubbed as the save's is.
    g.set(
        "GuildControlAddRank",
        lua.create_function(|lua, name: Value| {
            let name = binding_abi::string_arg(lua, name, "Usage: GuildControlAddRank(name)")?;
            if !name.is_empty() && rank_count(lua) < MAX_RANKS {
                request(lua, GuildRequest::AddRank(scrubbed_rank_name(&name)));
            }
            Ok(())
        })?,
    )?;

    // GuildControlDelRank() (`0x5cb3f0`) reads no argument and sends an empty `0x233` above
    // `MIN_RANKS`: the server deletes the last rank.
    g.set(
        "GuildControlDelRank",
        lua.create_function(|lua, _ignored: MultiValue| {
            if rank_count(lua) > MIN_RANKS {
                request(lua, GuildRequest::DelRank);
            }
            Ok(())
        })?,
    )?;

    // ── The loaded rank's bank half ──────────────────────────────────────────────────────────
    // Five verbs read and write the control rank's record in place, which the next roster or
    // permissions answer overwrites; the save sends what they left there.

    // GetGuildBankTabPermissions(tab) → view, deposit, updateText, withdrawals (`0x5cb560`):
    // three flags and a number, zeros past the six tabs.
    g.set(
        "GetGuildBankTabPermissions",
        lua.create_function(|lua, tab: Value| {
            let tab = binding_abi::ftol_arg(lua, tab, "Usage: GetGuildBankTabPermissions(tab)")?;
            let tab = tab.wrapping_sub(1) as u8 as usize;
            let (rights, stacks) = control_rank(lua)
                .filter(|_| tab < BANK_TABS)
                .map_or((0, 0), |(_, r)| r.tabs[tab]);
            Ok((
                binding_abi::flag(rights & BANK_TAB_RIGHT_BITS[0] != 0),
                binding_abi::flag(rights & BANK_TAB_RIGHT_BITS[1] != 0),
                binding_abi::flag(rights & BANK_TAB_RIGHT_BITS[2] != 0),
                i64::from(stacks as i32),
            ))
        })?,
    )?;

    // SetGuildBankTabPermissions(tab, index, enabled) (`0x5cb470`): one of the tab's three rights
    // by argument 3 as a boolean, default 0. Deviation: a tab or index out of range writes
    // nothing, where 12340 writes past the records.
    g.set(
        "SetGuildBankTabPermissions",
        lua.create_function(|lua, args: MultiValue| {
            const USAGE: &str = "Usage: SetGuildTabPermissions(tab, index, enabled)";
            let mut args = args.into_iter();
            let tab = binding_abi::ftol_arg(lua, args.next().unwrap_or(Value::Nil), USAGE)?;
            let index = binding_abi::ftol_arg(lua, args.next().unwrap_or(Value::Nil), USAGE)?;
            let enabled = binding_abi::bool_or_default(args.next().as_ref(), false);
            let tab = tab.wrapping_sub(1) as u8 as usize;
            let Some(&bit) = BANK_TAB_RIGHT_BITS.get(row(index) as usize) else {
                return Ok(());
            };
            if tab < BANK_TABS {
                edit_control_rank(lua, |r| {
                    if enabled {
                        r.tabs[tab].0 |= bit;
                    } else {
                        r.tabs[tab].0 &= !bit;
                    }
                });
            }
            Ok(())
        })?,
    )?;

    // SetGuildBankWithdrawLimit(amount) (`0x5cb6a0`): stores the gold amount, capped at 10^9, in
    // the copper slot the save multiplies by 10000.
    g.set(
        "SetGuildBankWithdrawLimit",
        lua.create_function(|lua, amount: Value| {
            let amount = binding_abi::ftol_arg(
                lua,
                amount,
                "Usage: Script_SetGuildBankWithdrawLimit(amount)",
            )?;
            edit_control_rank(lua, |r| {
                r.money_per_day = (amount as u32).min(1_000_000_000)
            });
            Ok(())
        })?,
    )?;

    // GetGuildBankWithdrawLimit() (`0x5cb700`): the slot over 10000 when it is not negative, so
    // the guild master's -1 stays -1.
    g.set(
        "GetGuildBankWithdrawLimit",
        lua.create_function(|lua, ()| {
            let limit = control_rank(lua).map_or(0, |(_, r)| r.money_per_day as i32);
            Ok(i64::from(if limit >= 0 { limit / 10_000 } else { limit }))
        })?,
    )?;

    // SetGuildBankTabWithdraw(tab, amount) (`0x5cb760`): a tab's daily withdrawals, capped at
    // 100000. Deviation: a tab past six writes nothing, where 12340 writes past the record.
    g.set(
        "SetGuildBankTabWithdraw",
        lua.create_function(|lua, (tab, amount): (Value, Value)| {
            const USAGE: &str = "Usage: SetGuildBankTabWithdraw(tab, amount)";
            let tab = binding_abi::ftol_arg(lua, tab, USAGE)?;
            let amount = binding_abi::ftol_arg(lua, amount, USAGE)?;
            let tab = row(tab) as usize;
            if tab < BANK_TABS {
                edit_control_rank(lua, |r| r.tabs[tab].1 = (amount as u32).min(100_000));
            }
            Ok(())
        })?,
    )?;

    // ── The event log ────────────────────────────────────────────────────────────────────────
    // QueryGuildEventLog() (`0x5cc470`): the empty ask, sent by a player in a guild.
    g.set(
        "QueryGuildEventLog",
        lua.create_function(|lua, ()| {
            if player(lua).is_some_and(|p| p.guild_id != 0) {
                request(lua, GuildRequest::QueryEventLog);
            }
            Ok(())
        })?,
    )?;
    // GetNumGuildEvents() (`0x5ca350`).
    g.set(
        "GetNumGuildEvents",
        lua.create_function(|lua, ()| {
            let n = read(lua, |l| l.guild_event_count(), |f| f.events.len() as u32);
            Ok(i64::from(n))
        })?,
    )?;
    // GetGuildEventInfo(index) (`0x5ccd90`) -> type, player1, player2, rank, year, month, day,
    // hour; a name not cached is nil (peeked, no ask), and an index past the log answers nil, nil,
    // nil, nil, 0, 0, 0, 0. With a player and a rank under the count, the guild record's rank name
    // (a miss leaves the roster callback, `0x5ccf44`). Deviation: otherwise nil, where 12340
    // pushes nothing and shifts the returns.
    g.set(
        "GetGuildEventInfo",
        lua.create_function(|lua, index: Value| {
            let index = binding_abi::chop_arg(lua, index, "Usage: GetGuildEventInfo(index)")?;
            let index = row(index);
            let entry = read(
                lua,
                |l| l.guild_event(index),
                |f| f.events.get(index as usize).cloned(),
            );
            let Some(entry) = entry else {
                let mut out = vec![Value::Nil; 4];
                out.extend(std::iter::repeat_n(Value::Integer(0), 4));
                return Ok(MultiValue::from_vec(out));
            };
            let kind = match entry.kind {
                1 => "invite",
                2 => "join",
                3 => "promote",
                4 => "demote",
                5 => "remove",
                6 => "quit",
                _ => "none",
            };
            let rank = if player(lua).is_some()
                && u32::from(entry.rank) < rank_count(lua)
                && record_wait(lua)
            {
                Value::String(lua.create_string(rank_name(lua, u32::from(entry.rank)))?)
            } else {
                Value::Nil
            };
            let mut out = vec![
                Value::String(lua.create_string(kind)?),
                opt_string(lua, entry.player1.as_deref())?,
                opt_string(lua, entry.player2.as_deref())?,
                rank,
            ];
            out.extend(
                super::guild_bank::age_parts(entry.time, super::guild_bank::unix_now())
                    .map(Value::Integer),
            );
            Ok(MultiValue::from_vec(out))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::UiScript;

    /// A guild member at rank `rank` of a guild with `n` ranks, their names cached.
    fn guild_with_ranks(n: u32) -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 7,
                rank: 0,
            }),
            rank_count: n,
            ranks: vec![GuildRank::default(); n as usize],
            rank_names: Some((0..n).map(|i| format!("Rank{i}")).collect()),
            ..Default::default()
        });
        s
    }

    fn saves(s: &mut UiScript) -> Vec<GuildRequest> {
        s.take_guild_requests()
            .into_iter()
            .filter(|r| matches!(r, GuildRequest::SaveRank { .. }))
            .collect()
    }

    /// A `GUILD_ROSTER_UPDATE` counter.
    fn watch_roster(s: &UiScript) {
        s.run(
            r#"
            fired = 0
            local f = CreateFrame("Frame")
            f:RegisterEvent("GUILD_ROSTER_UPDATE")
            f:SetScript("OnEvent", function() fired = fired + 1 end)
            "#,
        )
        .unwrap();
    }

    fn member(guid: u64, name: &str, online: bool) -> GuildMember {
        GuildMember {
            guid,
            name: name.into(),
            online,
            ..Default::default()
        }
    }

    /// Only an unrecognised token raises; `"player"` with no unit behind it, the paper doll's case
    /// at world entry, answers `nil, nil, 0`.
    #[test]
    fn a_recognised_but_unresolved_unit_answers_nils_and_only_an_unknown_token_raises() {
        let s = UiScript::new().unwrap();
        let (name, rank, idx): (Option<String>, Option<String>, i64) = s
            .eval(r#"return GetGuildInfo("player")"#)
            .expect("a recognised token must not raise");
        assert_eq!((name, rank, idx), (None, None, 0));
        assert!(s
            .eval::<bool>(r#"local a,b,c = GetGuildInfo("party3") return c == 0"#)
            .unwrap());
        assert!(s
            .eval::<i64>(r#"return GetGuildInfo("nosuchunit")"#)
            .is_err());
    }

    /// `IsInGuild` (`0x60db20`) and `IsGuildLeader` (`0x60db80`) read the descriptor: a guild id,
    /// and rank 0 in one.
    #[test]
    fn membership_reads_the_descriptor() {
        let mut s = UiScript::new().unwrap();
        assert!(s.eval::<bool>("return IsInGuild() == nil").unwrap());
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 0,
                rank: 0,
            }),
            ..Default::default()
        });
        assert!(
            s.eval::<bool>("return IsGuildLeader() == nil").unwrap(),
            "a guildless rank 0 is no leader"
        );
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 7,
                rank: 0,
            }),
            ..Default::default()
        });
        assert!(s
            .eval::<bool>("return IsInGuild() == 1 and IsGuildLeader() == 1")
            .unwrap());
    }

    /// `GetGuildEventInfo` (`0x5ccd90`): the kind's token, the cached names, the rank's name, and
    /// the age as 8760-hour years, 720-hour months, days and hours.
    #[test]
    fn the_event_log_verbs_read_the_rows() {
        let mut s = UiScript::new().unwrap();
        s.run("QueryGuildEventLog()").unwrap();
        assert!(
            s.take_guild_requests().is_empty(),
            "no ask from outside a guild"
        );
        let now = super::super::guild_bank::unix_now();
        // 1 year, 2 months, 3 days and 4 hours ago.
        let age = ((8760 + 2 * 720 + 3 * 24 + 4) * 3600) as u32;
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 7,
                rank: 2,
            }),
            rank_count: 3,
            rank_names: Some(vec![
                "Guild Master".into(),
                "Officer".into(),
                "Member".into(),
            ]),
            events: vec![
                GuildEventRow {
                    kind: 3,
                    player1: Some("Alice".into()),
                    player2: Some("Bob".into()),
                    rank: 1,
                    time: now - age,
                },
                GuildEventRow {
                    kind: 6,
                    player1: None,
                    time: now,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        s.run("QueryGuildEventLog()").unwrap();
        assert_eq!(s.take_guild_requests(), vec![GuildRequest::QueryEventLog]);

        assert_eq!(s.eval::<i64>("return GetNumGuildEvents()").unwrap(), 2);
        let row: (String, String, String, String, i64, i64, i64, i64) =
            s.eval("return GetGuildEventInfo(1)").unwrap();
        assert_eq!(
            row,
            (
                "promote".into(),
                "Alice".into(),
                "Bob".into(),
                "Officer".into(),
                1,
                2,
                3,
                4
            )
        );
        let quit: (String, Option<String>, Option<String>, Option<String>) =
            s.eval("return GetGuildEventInfo(2)").unwrap();
        assert_eq!(
            quit,
            ("quit".into(), None, None, Some("Guild Master".into()))
        );
        let past: (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
        ) = s.eval("return GetGuildEventInfo(3)").unwrap();
        assert_eq!(past, (None, None, None, None, 0));
        assert!(s.eval::<i64>("return GetGuildEventInfo('x')").is_err());
    }

    /// `CanGuildBankRepair` (`0x5cc200`) is our rank's Withdraw Repair while in a guild; the two
    /// money getters (`0x5a4440`, `0x5a44a0`) answer the stored values.
    #[test]
    fn the_guild_bank_repair_verbs_read_the_rank_and_the_stored_money() {
        let mut s = UiScript::new().unwrap();
        assert!(s
            .eval::<bool>("return CanGuildBankRepair() == nil")
            .unwrap());
        assert_eq!(s.eval::<i64>("return GetGuildBankMoney()").unwrap(), 0);
        assert_eq!(
            s.eval::<i64>("return GetGuildBankWithdrawMoney()").unwrap(),
            0
        );

        let rights = |rights: u32| GuildRank {
            rights,
            ..Default::default()
        };
        let in_guild = |guild_id, rights_word| GuildState {
            player: Some(GuildPlayer { guild_id, rank: 1 }),
            ranks: vec![rights(0), rights(rights_word)],
            ..Default::default()
        };
        // Both values read the bank at the call (`0xc1dc20`, `0xc1dc34`).
        let mut bank_v = crate::script::live::TestView {
            guild_bank_money: 12_345_678,
            guild_bank_withdraw_money: -1,
            ..Default::default()
        };
        crate::script::live::lending(&mut bank_v, || {
            s.set_guild(in_guild(7, 0x0004_0003));
            assert!(s.eval::<bool>("return CanGuildBankRepair() == 1").unwrap());
            assert_eq!(
                s.eval::<i64>("return GetGuildBankMoney()").unwrap(),
                12_345_678
            );
            assert_eq!(
                s.eval::<i64>("return GetGuildBankWithdrawMoney()").unwrap(),
                -1,
                "the guild master's unlimited"
            );

            s.set_guild(in_guild(7, 0x0000_0003));
            assert!(s
                .eval::<bool>("return CanGuildBankRepair() == nil")
                .unwrap());
            s.set_guild(in_guild(0, 0x0004_0000));
            assert!(
                s.eval::<bool>("return CanGuildBankRepair() == nil")
                    .unwrap(),
                "guildless"
            );
        });
    }

    #[test]
    fn the_rank_right_table_is_twelve_thousand_three_hundred_forty_s_seventeen_slots() {
        assert_eq!(RANK_RIGHT_BITS[right::PROMOTE - 1], 0x80);
        assert_eq!(RANK_RIGHT_BITS[right::DEMOTE - 1], 0x100);
        assert_eq!(RANK_RIGHT_BITS[right::INVITE - 1], 0x10);
        assert_eq!(RANK_RIGHT_BITS[right::REMOVE - 1], 0x20);
        assert_eq!(RANK_RIGHT_BITS[right::WITHDRAW_REPAIR - 1], 0x4_0000);
        assert_eq!(
            RANK_RIGHT_BITS[right::CREATE_GUILD_EVENT - 1],
            super::super::calendar::RIGHT_EDIT_GUILD_EVENT,
            "the last slot is the calendar's right"
        );
        let mut seen = 0u32;
        for bit in RANK_RIGHT_BITS {
            assert_eq!(bit.count_ones(), 1, "{bit:#x} is not a single bit");
            assert_eq!(seen & bit, 0, "duplicate bit {bit:#x}");
            seen |= bit;
        }
    }

    /// `0x5cb170` sends any non-empty name, scrubbed to fifteen characters with its pipes gone
    /// (`0x7e1830`), and refuses no rank loaded or one at the count.
    #[test]
    fn saving_a_rank_scrubs_the_name_and_refuses_what_the_reference_refuses() {
        let mut s = guild_with_ranks(5);
        let name = |r: &GuildRequest| match r {
            GuildRequest::SaveRank { name, .. } => name.clone(),
            _ => unreachable!(),
        };

        s.run(r#"GuildControlSetRank(2); GuildControlSaveRank("")"#)
            .unwrap();
        assert!(saves(&mut s).is_empty(), "an empty name is a silent no-op");

        s.run(r#"GuildControlSetRank(2); GuildControlSaveRank(string.rep("a", 20))"#)
            .unwrap();
        assert_eq!(
            saves(&mut s).iter().map(name).collect::<Vec<_>>(),
            vec!["a".repeat(15)],
            "the sixteenth character is where the scrub cuts"
        );
        s.run(r#"GuildControlSetRank(2); GuildControlSaveRank("Of|ficer\nnext")"#)
            .unwrap();
        assert_eq!(
            saves(&mut s).iter().map(name).collect::<Vec<_>>(),
            vec!["Officer".to_string()]
        );

        let mut fresh = guild_with_ranks(5);
        fresh.run(r#"GuildControlSaveRank("Officer")"#).unwrap();
        assert!(saves(&mut fresh).is_empty(), "nothing selected");
        s.run(r#"GuildControlSetRank(6); GuildControlSaveRank("Officer")"#)
            .unwrap();
        assert!(saves(&mut s).is_empty(), "rank index 5 >= 5 ranks");
    }

    /// The save folds the seventeen staged flags over the live rights and carries the rank's bank
    /// half as the popup's verbs left it: the gold limit times 10000 and six tab pairs.
    #[test]
    fn saving_a_rank_carries_the_staged_flags_and_the_bank_half() {
        let mut s = UiScript::new().unwrap();
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 7,
                rank: 0,
            }),
            rank_count: 2,
            ranks: vec![
                GuildRank {
                    rights: 0x001F_F1FF,
                    ..Default::default()
                },
                GuildRank {
                    // Listen, Speak, Set MOTD, and a bit outside the seventeen.
                    rights: 0x0000_1003 | 0x0000_0040,
                    money_per_day: 50_000,
                    tabs: [(0x1, 5); BANK_TABS],
                },
            ],
            ..Default::default()
        });
        s.run(
            r#"
            GuildControlSetRank(2)
            GuildControlSetRankFlag(9, nil)    -- Set MOTD off
            GuildControlSetRankFlag(16, 1)     -- Withdraw Gold on
            SetGuildBankWithdrawLimit(25)
            SetGuildBankTabPermissions(2, 2, 1)
            SetGuildBankTabWithdraw(3, 250000)
            GuildControlSaveRank("Officer")
        "#,
        )
        .unwrap();
        let mut tabs = [(0x1, 5); BANK_TABS];
        tabs[1].0 = 0x1 | 0x2;
        tabs[2].1 = 100_000;
        assert_eq!(
            saves(&mut s),
            vec![GuildRequest::SaveRank {
                rank_index: 1,
                rights: 0x0000_0003 | 0x0000_0040 | 0x0008_0000,
                name: "Officer".into(),
                money_per_day: 250_000,
                tabs,
            }]
        );
        assert_eq!(
            s.guild_fixture().ranks[1].money_per_day,
            25,
            "the edit stays in the rank table until a roster overwrites it"
        );
    }

    /// `0x5cb700` divides the stored slot by 10000 unless it is negative; `0x5cb560` answers three
    /// flags and the withdrawals, zeros past the tabs.
    #[test]
    fn the_bank_limit_getters_read_the_loaded_rank() {
        let mut s = UiScript::new().unwrap();
        let mut tabs = [(0, 0); BANK_TABS];
        tabs[0] = (0x5, 7);
        s.set_guild(GuildState {
            player: Some(GuildPlayer {
                guild_id: 7,
                rank: 0,
            }),
            rank_count: 2,
            ranks: vec![
                GuildRank {
                    money_per_day: u32::MAX,
                    ..Default::default()
                },
                GuildRank {
                    money_per_day: 1_234_567,
                    tabs,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        s.run("GuildControlSetRank(1)").unwrap();
        assert_eq!(
            s.eval::<i64>("return GetGuildBankWithdrawLimit()").unwrap(),
            -1
        );
        s.run("GuildControlSetRank(2)").unwrap();
        assert_eq!(
            s.eval::<i64>("return GetGuildBankWithdrawLimit()").unwrap(),
            123
        );
        assert!(s
            .eval::<bool>(
                "local v, d, u, n = GetGuildBankTabPermissions(1) \
                 return v == 1 and d == nil and u == 1 and n == 7"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local v, d, u, n = GetGuildBankTabPermissions(7) \
                 return v == nil and d == nil and u == nil and n == 0"
            )
            .unwrap());
    }

    /// `0x5cc3e0` answers seventeen values, all nil before any rank is loaded.
    #[test]
    fn the_rank_flags_are_seventeen_values() {
        let s = guild_with_ranks(5);
        assert_eq!(
            s.eval::<i64>("return select('#', GuildControlGetRankFlags())")
                .unwrap(),
            17
        );
        assert!(s
            .eval::<bool>("return GuildControlGetRankFlags() == nil")
            .unwrap());
    }

    /// `0x5ccc90` answers `""` at or past the count and cuts a name at its line break.
    #[test]
    fn a_rank_name_past_the_count_is_empty() {
        let mut s = guild_with_ranks(5);
        let mut g = s.guild_fixture();
        g.rank_count = 1;
        g.rank_names = Some(vec!["Master\nof all".into(), "Officer".into()]);
        s.set_guild(g);
        assert_eq!(
            s.eval::<String>("return GuildControlGetRankName(1)")
                .unwrap(),
            "Master"
        );
        assert_eq!(
            s.eval::<String>("return GuildControlGetRankName(2)")
                .unwrap(),
            "",
            "rank 1 is past a count of 1, though the record names it"
        );
    }

    /// `0x5cc9c0`: eleven returns, the eleventh the class file; the empty row with no player, no
    /// record or out of range; `0x5cabb0`: nothing for an online member.
    #[test]
    fn the_roster_row_is_eleven_values_and_an_online_member_has_no_last_online() {
        let mut s = guild_with_ranks(1);
        let mut g = s.guild_fixture();
        g.rank_names = Some(vec!["Guild Master".into()]);
        g.members = vec![
            GuildMember {
                guid: 1,
                name: "Tigole".into(),
                level: 80,
                class: Some("Warrior".into()),
                class_file: Some("WARRIOR".into()),
                online: true,
                status: 0x2 | 0x4,
                ..Default::default()
            },
            GuildMember {
                guid: 2,
                name: "Kaplan".into(),
                last_online: 3.5,
                ..Default::default()
            },
        ];
        s.set_guild(g.clone());
        s.run("CHAT_FLAG_DND = '<DND>'").unwrap();
        assert_eq!(
            s.eval::<i64>("return select('#', GetGuildRosterInfo(1))")
                .unwrap(),
            11
        );
        assert!(s
            .eval::<bool>(
                "local n, r, ri, l, c, z, no, o, on, st, cf = GetGuildRosterInfo(1) \
                 return n == 'Tigole' and r == 'Guild Master' and ri == 0 and l == 80 \
                 and c == 'Warrior' and on == 1 and st == '<DND>' and cf == 'WARRIOR'"
            )
            .unwrap());
        let empty = "local n, r, ri, l, c, z, no, o, on, st, cf = GetGuildRosterInfo(%d) \
             return n == nil and r == nil and ri == 0 and l == 0 and c == nil and z == nil \
             and no == nil and o == nil and on == nil and st == '' and cf == nil";
        for index in [0, 3] {
            assert!(
                s.eval::<bool>(&empty.replace("%d", &index.to_string()))
                    .unwrap(),
                "row {index}"
            );
        }
        assert!(s
            .eval::<bool>(
                "local n, r, ri, l, c, z = GetGuildRosterInfo(2) return c == nil and z == nil"
            )
            .unwrap());
        assert!(s
            .eval::<bool>("return GetGuildRosterLastOnline(1) == nil")
            .unwrap());
        assert_eq!(
            s.eval::<i64>("return select(3, GetGuildRosterLastOnline(2))")
                .unwrap(),
            3
        );
        assert_eq!(s.eval::<i64>("return GetNumGuildMembers()").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return GetNumGuildMembers(1)").unwrap(), 2);
        s.run("SetGuildRosterSelection(2)").unwrap();
        assert_eq!(
            s.eval::<i64>("return GetGuildRosterSelection()").unwrap(),
            2
        );
        s.run("SetGuildRosterSelection(3)").unwrap();
        assert_eq!(
            s.eval::<i64>("return GetGuildRosterSelection()").unwrap(),
            0,
            "an index past the roster clears the selection"
        );

        // No player object: the empty row, the record not asked.
        g.player = None;
        s.set_guild(g);
        assert!(s.eval::<bool>(&empty.replace("%d", "1")).unwrap());
    }

    /// `0x5cca2e`: each call that misses our guild's record leaves one more roster callback, with
    /// no de-duplication; guild 0 has no record to wait on.
    #[test]
    fn each_record_miss_leaves_its_own_callback() {
        let mut s = guild_with_ranks(1);
        let mut g = s.guild_fixture();
        g.rank_names = None;
        g.members = vec![member(1, "Tigole", true)];
        s.set_guild(g.clone());
        s.run("GetGuildRosterInfo(1) GetGuildRosterInfo(1) GuildControlGetRankName(1)")
            .unwrap();
        assert!(s
            .eval::<bool>("return GetGuildRosterInfo(1) == nil")
            .unwrap());
        assert_eq!(s.guild_fixture().record_waits, 4);

        g.player = Some(GuildPlayer {
            guild_id: 0,
            rank: 0,
        });
        g.record_waits = 0;
        s.set_guild(g);
        s.run("GetGuildRosterInfo(1)").unwrap();
        assert_eq!(s.guild_fixture().record_waits, 0);
    }

    /// `SortGuildRoster` (`0x5cb000`) raises on a non-string and fires `GUILD_ROSTER_UPDATE` in
    /// its call, with no members too (`0x5ca937`).
    #[test]
    fn sorting_fires_in_the_call_even_with_no_members() {
        let s = UiScript::new().unwrap();
        watch_roster(&s);
        s.run("SortGuildRoster('level')").unwrap();
        assert_eq!(s.eval::<i64>("return fired").unwrap(), 1);
        assert!(s.run("SortGuildRoster()").is_err());
        assert!(s.run("SortGuildRoster(1)").is_ok(), "a number is a string");
        assert_eq!(s.eval::<i64>("return fired").unwrap(), 2);
    }

    /// `SetGuildRosterShowOffline` (`0x5ca1b0`) sets the CVar, whose callback moves the word
    /// (`0x5ca870`): a change with members fires in the call; the getter reads the CVar.
    #[test]
    fn show_offline_goes_through_the_cvar_and_its_callback() {
        let mut s = UiScript::new().unwrap();
        s.seed_cvars([crate::script::SeededCvar {
            name: "guildShowOffline".into(),
            value: "1".into(),
            default: "1".into(),
            device_default: None,
            latched: false,
            per_account: true,
            per_character: false,
        }]);
        watch_roster(&s);
        assert!(
            s.eval::<bool>("return GetGuildRosterShowOffline() == 1")
                .unwrap(),
            "the CVar's default, whatever the word"
        );
        s.run("SetGuildRosterShowOffline(1)").unwrap();
        assert!(s.guild_fixture().show_offline);
        assert_eq!(
            s.eval::<i64>("return fired").unwrap(),
            0,
            "no members: the word moves with no event"
        );
        s.set_guild(GuildState {
            members: vec![member(1, "Tigole", true), member(2, "Kaplan", false)],
            show_offline: true,
            ..Default::default()
        });
        s.run("SetGuildRosterShowOffline(1)").unwrap();
        assert_eq!(s.eval::<i64>("return fired").unwrap(), 0, "unchanged");
        assert_eq!(s.eval::<i64>("return GetNumGuildMembers()").unwrap(), 2);
        s.run("SetGuildRosterShowOffline(nil)").unwrap();
        assert_eq!(s.eval::<i64>("return fired").unwrap(), 1);
        assert!(s
            .eval::<bool>("return GetGuildRosterShowOffline() == nil")
            .unwrap());
        assert_eq!(s.eval::<i64>("return GetNumGuildMembers()").unwrap(), 1);
        s.run("SetCVar('guildShowOffline', '1')").unwrap();
        assert_eq!(
            s.eval::<i64>("return fired").unwrap(),
            2,
            "a SetCVar runs the same callback"
        );
    }

    /// The text verbs scrub before they send (`0x515a90`, `0x5cb820`, `0x5cad00`); the note verbs
    /// carry the raw note the app compares and the scrubbed one it sends.
    #[test]
    fn the_text_verbs_scrub_what_they_send() {
        let mut s = UiScript::new().unwrap();
        s.run(
            r#"
            GuildSetMOTD("Raid|cff at eight\nsecond line")
            SetGuildInfoText("")
            GuildRosterSetOfficerNote(2, "al|t" .. string.rep("x", 40))
            "#,
        )
        .unwrap();
        assert_eq!(
            s.take_guild_requests(),
            vec![
                GuildRequest::SetMotd("Raidcff at eight".into()),
                GuildRequest::SetInfoText(String::new()),
                GuildRequest::SetNote {
                    index: 1,
                    raw: format!("al|t{}", "x".repeat(40)),
                    scrubbed: format!("alt{}", "x".repeat(28)),
                    officer: true,
                },
            ]
        );
        assert!(s.run("GuildSetMOTD()").is_err());
        assert!(s.run("GuildRosterSetPublicNote(1)").is_err());
    }

    /// `AcceptGuild` and `DeclineGuild` need a player object (`0x51abd0`, `0x51ac00`); the others
    /// send with no gate.
    #[test]
    fn the_invitation_answers_need_a_player() {
        let mut s = UiScript::new().unwrap();
        s.run("AcceptGuild() DeclineGuild() GuildRoster() GuildLeave()")
            .unwrap();
        assert_eq!(
            s.take_guild_requests(),
            vec![GuildRequest::Roster, GuildRequest::Leave]
        );
        s.set_guild(GuildState {
            player: Some(GuildPlayer::default()),
            ..Default::default()
        });
        s.run("AcceptGuild()").unwrap();
        assert_eq!(s.take_guild_requests(), vec![GuildRequest::Accept]);
    }

    /// `0x5cb330` scrubs the name as the save does and sends only below ten ranks.
    #[test]
    fn adding_a_rank_scrubs_the_name() {
        let mut s = guild_with_ranks(5);
        s.run(r#"GuildControlAddRank(""); GuildControlAddRank(string.rep("a", 17))"#)
            .unwrap();
        assert_eq!(
            s.take_guild_requests(),
            vec![GuildRequest::AddRank("a".repeat(15))]
        );
        let mut full = guild_with_ranks(MAX_RANKS);
        full.run(r#"GuildControlAddRank("Peon") GuildControlDelRank()"#)
            .unwrap();
        assert_eq!(full.take_guild_requests(), vec![GuildRequest::DelRank]);
        let mut few = guild_with_ranks(MIN_RANKS);
        few.run("GuildControlDelRank()").unwrap();
        assert!(few.take_guild_requests().is_empty());
    }

    /// `GuildInvite` and its four siblings (`0x522a20`-`0x522d60`): no name posts the needs-target
    /// error, a name over 48 bytes raises, and an empty one is sent.
    #[test]
    fn the_by_name_verbs_send_any_name_up_to_48_bytes() {
        let mut s = UiScript::new().unwrap();
        s.run(r#"GuildInvite("Thrall"); GuildSetLeader(""); GuildUninvite()"#)
            .unwrap();
        assert_eq!(
            s.take_guild_requests(),
            vec![
                GuildRequest::Invite("Thrall".into()),
                GuildRequest::SetLeader(String::new()),
            ]
        );
        assert_eq!(s.take_shown(), vec!["ERR_COMMAND_NEEDS_TARGET"]);
        assert!(s.run(r#"GuildPromote(string.rep("a", 49))"#).is_err());
        s.run(r#"GuildDemote(string.rep("a", 48))"#).unwrap();
        assert_eq!(s.take_guild_requests().len(), 1);
        assert!(
            s.eval::<bool>("return GuildInviteByName == nil").unwrap(),
            "the 1.12 names are gone"
        );
    }

    #[test]
    fn last_online_decomposes_largest_unit_first() {
        // Under an hour: every unit zero.
        assert_eq!(last_online(0.02), LastOnline::default());
        assert_eq!(last_online(0.0), LastOnline::default());
        // Just over an hour.
        assert_eq!(
            last_online(1.0 / 24.0 + 0.001),
            LastOnline {
                hours: 1,
                ..Default::default()
            }
        );
        // Just under and just over a day.
        assert_eq!(last_online(0.99).days, 0);
        assert_eq!(last_online(0.99).hours, 23);
        assert_eq!(last_online(1.01).days, 1);
        // Just under and just over a month (30 days).
        assert_eq!(last_online(29.9).months, 0);
        assert_eq!(last_online(29.9).days, 29);
        assert_eq!(
            last_online(30.0),
            LastOnline {
                months: 1,
                ..Default::default()
            }
        );
        // Just under and just over a year (365 days).
        assert_eq!(last_online(364.9).years, 0);
        assert_eq!(last_online(364.9).months, 12, "12 months, not 1 year");
        assert_eq!(
            last_online(365.0),
            LastOnline {
                years: 1,
                ..Default::default()
            }
        );
        // The full decomposition: 400.5 days is 1 year, 1 month, 5 days, 12 hours.
        assert_eq!(
            last_online(400.5),
            LastOnline {
                years: 1,
                months: 1,
                days: 5,
                hours: 12,
            }
        );
        // Each unit is an `_ftol2` (`0x5cac3c`..`0x5cacae`): a negative count truncates toward
        // zero into negative units, and NaN is 0x80000000 in every one.
        assert_eq!(
            last_online(-1.5),
            LastOnline {
                days: -1,
                hours: -12,
                ..Default::default()
            }
        );
        assert_eq!(
            last_online(f32::NAN),
            LastOnline {
                years: i32::MIN,
                months: i32::MIN,
                days: i32::MIN,
                hours: i32::MIN,
            }
        );
    }
}
