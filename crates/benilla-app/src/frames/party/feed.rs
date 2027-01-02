//! The party and raid unit tokens' snapshots, the units' fan-out (#1289), and the Lua
//! [`PartyRequest`] intents applied inside their calls as `CMSG_*` sends. The state, its handlers
//! and their lines live in the parent module.

use benilla_protocol::messages::{
    member_status, GroupLootInfo, GroupMemberEntry, PartyMemberStatsInfo, GROUP_MEMBER_ASSISTANT,
    GROUP_MEMBER_MAIN_ASSIST, GROUP_MEMBER_MAIN_TANK,
};
#[cfg(test)]
use benilla_ui::script::UiScript;
use benilla_ui::script::{GroupQuery, PartyRequest, RaidMemberInfo, UnheldMember, UnitState};
use bevy::prelude::*;

use crate::target::Selection;
use crate::units::creature_type::CreatureTypeSources;
use crate::units::names::NameCache;
use benilla_session::net::{ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, SelfPlayer};

use super::pets;
use super::GroupState;

// ─── The unit tokens and the verbs ───────────────────────────────────────────────────────────────

/// `partypet1..partypet4`, the pet of each party slot.
#[cfg(test)]
pub(crate) const PARTY_PET_TOKENS: [&str; 4] = ["partypet1", "partypet2", "partypet3", "partypet4"];

/// `SMSG_GROUP_LIST`'s first byte for a raid; 0 is a party (vmangos `Group/Group.h:119`).
pub(crate) const GROUPTYPE_RAID: u8 = 1;

/// The subgroup bits (0-2) of a member's flags byte; `0x80` is the assistant bit.
pub(crate) const GROUP_MEMBER_SUBGROUP: u8 = 0x07;

/// Our own raid row, which `GroupState` lacks: `SMSG_GROUP_LIST` never lists the recipient.
pub(crate) struct RaidSelf {
    pub(super) guid: u64,
    /// Our subgroup bits and assistant flag, `SMSG_GROUP_LIST`'s second byte.
    pub(super) flags: u8,
    /// Our object is held. Without it our row reads no unit and its record arm is unset: level
    /// 0, `PLAYER_OFFLINE`, not dead (`0x573690`).
    pub(super) held: bool,
    pub(super) level: u32,
    /// Our zone (`[0xbd080c]`), walked to a name by the caller; a held member's zone too.
    pub(super) area: Option<u32>,
    /// Return 9's live-object arm, health 0 or below: `unit_is_dead`, not `unit_reads_dead`, so
    /// a feigning hunter does not read dead.
    pub(super) dead: bool,
    /// Our class byte, off our descriptor: the login seeds our own name without traits
    /// (`net::session::connected`), so the name cache never has our class.
    pub(super) class: Option<u8>,
}

/// The raid rows as guids, in the order [`raid_roster`] builds them, which the RaidFrame's drag,
/// kick and menu verbs address by index: the two must agree. The wire's members in list order, then
/// us, appended at the list's count (`0x6d8be5`, `0x6d900a`). Empty outside a raid.
pub(crate) fn raid_row_guids(group: &GroupState, self_guid: Option<u64>) -> Vec<u64> {
    raid_rows(group, self_guid).collect()
}

/// [`raid_row_guids`] as an iterator, so a per-token lookup allocates nothing.
pub(super) fn raid_rows(
    group: &GroupState,
    self_guid: Option<u64>,
) -> impl Iterator<Item = u64> + '_ {
    let in_raid = group.group_type == GROUPTYPE_RAID;
    group
        .members
        .iter()
        .filter(move |_| in_raid)
        .map(|m| m.guid)
        .chain(own_row(group, self_guid).filter(|_| in_raid))
}

/// Our raid row's guid: the one the rebuild stored (`0x6d9002`), else the active player's.
pub(super) fn own_row(group: &GroupState, self_guid: Option<u64>) -> Option<u64> {
    group.raid_self.or(self_guid)
}

/// The guid at a 1-based raid row, [`raid_row_guids`]`[index - 1]` by index, with no walk.
pub(crate) fn raid_row_guid(
    group: &GroupState,
    self_guid: Option<u64>,
    index: usize,
) -> Option<u64> {
    if group.group_type != GROUPTYPE_RAID {
        return None;
    }
    let row = index.checked_sub(1)?;
    match group.members.get(row) {
        Some(m) => Some(m.guid),
        // Our row follows the wire's (`0x6d900a`).
        None if row == group.members.len() => own_row(group, self_guid),
        None => None,
    }
}

/// A 1-based raid row index to its guid; row 0, a row past the end or no raid gives `None`.
fn raid_guid_at(group: &GroupState, self_guid: Option<u64>, index: u32) -> Option<u64> {
    raid_row_guid(group, self_guid, usize::try_from(index).ok()?)
}

/// A guid to its name for the by-name opcodes: ours from the name cache, others' from the roster.
fn raid_name_of(
    group: &GroupState,
    self_guid: Option<u64>,
    names: &NameCache,
    guid: u64,
) -> Option<String> {
    if Some(guid) == self_guid {
        return names.peek(guid).map(str::to_string);
    }
    group
        .members
        .iter()
        .find(|m| m.guid == guid)
        .map(|m| m.name.clone())
}

/// `GetRaidRosterInfo`'s array in [`raid_row_guids`]' order, each row built by
/// [`raid_roster_row`]: empty outside a raid, so `GetNumRaidMembers()` answers 0 in a party.
#[cfg(test)]
pub(super) fn raid_roster(
    group: &GroupState,
    me: Option<&RaidSelf>,
    names: &NameCache,
    zone_name: &dyn Fn(u32) -> Option<String>,
    held: &dyn Fn(u64) -> Option<(u32, bool)>,
) -> Vec<RaidMemberInfo> {
    (0..=group.members.len())
        .map_while(|i| raid_roster_row(group, me, names, zone_name, held, i))
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How many raid rows [`raid_roster_row`] built on this thread, for the cost tests.
    pub(crate) static RAID_ROW_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One 0-based row of `GetRaidRosterInfo`'s array (`0x573690`), built alone: the wire's members
/// in list order, then ours, appended at the list's count (`0x6d8be5`, `0x6d900a`). The wire's
/// list never holds us, so our row comes from [`RaidSelf`]. `None` past the count or outside a
/// raid.
pub(super) fn raid_roster_row(
    group: &GroupState,
    me: Option<&RaidSelf>,
    names: &NameCache,
    zone_name: &dyn Fn(u32) -> Option<String>,
    held: &dyn Fn(u64) -> Option<(u32, bool)>,
    index: usize,
) -> Option<RaidMemberInfo> {
    if group.group_type != GROUPTYPE_RAID {
        return None;
    }
    #[cfg(test)]
    RAID_ROW_BUILDS.with(|n| n.set(n.get() + 1));
    // Rank 2 leader, 1 assistant, 0 member, as the reference's roster rebuild writes it and the
    // binding returns it unchanged.
    let rank_of = |guid: u64, flags: u8| {
        if guid == group.raid_leader {
            2
        } else if flags & GROUP_MEMBER_ASSISTANT != 0 {
            1
        } else {
            0
        }
    };
    // The class byte comes from the name cache for a member, from our descriptor for us.
    let row = |guid: u64,
               name: String,
               flags: u8,
               level: u32,
               zone: Option<String>,
               online: bool,
               ninth: bool,
               class_byte: Option<u8>,
               roles: u8| {
        let class = class_byte.and_then(crate::runtime::locale_names::class_names);
        RaidMemberInfo {
            name,
            guid,
            rank: rank_of(guid, flags),
            // Stored 0-based; the binding adds one.
            subgroup: u32::from(flags & GROUP_MEMBER_SUBGROUP),
            level,
            class: class.map(|(n, _)| n.to_string()),
            class_file: class.map(|(_, f)| f.to_string()),
            zone,
            online,
            ninth,
            assignments: member_assignments(flags),
            roles,
        }
    };
    let Some(m) = group.members.get(index) else {
        // Our row, past the wire's (`0x6d900a`).
        let me = me.filter(|_| index == group.members.len())?;
        return Some(row(
            me.guid,
            // The row's name off the cache, never asked (`0x573722`), as `name-realm`
            // (`0x57373f`); a miss is the binding's miss tuple (`0x57372b`).
            names.peek_full_name(me.guid).unwrap_or_default(),
            me.flags,
            if me.held { me.level } else { 0 },
            me.area.filter(|_| me.held).and_then(zone_name),
            me.held,
            me.held && me.dead,
            me.class,
            group.own_roles,
        ));
    };
    let stats = group.stats.get(&m.guid);
    let held = held(m.guid);
    let online = held.is_some() || m.status & member_status::ONLINE != 0;
    // Held, the level and death are the object's and the zone is our own area; else the
    // record's (`0x573690`).
    let (level, zone, dead) = match held {
        Some((level, dead)) => (level, me.and_then(|me| me.area).and_then(zone_name), dead),
        None => (
            stats.and_then(|s| s.level).map_or(0, u32::from),
            stats
                .and_then(|s| s.zone)
                .and_then(|z| zone_name(u32::from(z))),
            // The record arm needs both `DEAD` and `ONLINE`: an offline dead member is nil.
            online && m.status & member_status::DEAD != 0,
        ),
    };
    Some(row(
        m.guid,
        // Off the name cache like ours, never the list's name (`0x573722`-`0x57373f`).
        names.peek_full_name(m.guid).unwrap_or_default(),
        m.flags,
        level,
        zone,
        online,
        dead,
        names.player_traits(m.guid).map(|(_, class, _)| class),
        m.roles,
    ))
}

/// The folded member flags' main tank and main assist marks as the roster's assignment bits
/// (the raid member's assignment bits: main tank 0x2, main assist 0x4).
pub(crate) fn member_assignments(flags: u8) -> u8 {
    let mut bits = 0;
    if flags & GROUP_MEMBER_MAIN_TANK != 0 {
        bits |= 0x2;
    }
    if flags & GROUP_MEMBER_MAIN_ASSIST != 0 {
        bits |= 0x4;
    }
    bits
}

/// One member's merged-view unit snapshot.
pub(crate) fn member_unit_state(
    m: &GroupMemberEntry,
    stats: Option<&PartyMemberStatsInfo>,
    // Their live descriptor while the object manager holds them.
    store: Option<&ObjectStore>,
    own_group: Option<String>,
    // `ChrClasses.dbc`, for the relic slot alone: only the live leg has a class byte to key it
    // by, so an unstreamed paladin reads no relic slot.
    classes: Option<&benilla_formats::ChrClasses>,
    // The creature type resolves from the live descriptor alone, so an unstreamed member has none.
    types: CreatureTypeSources<'_>,
) -> UnitState {
    let mut s = match store {
        Some(store) => crate::frames::unit::snapshot(
            store,
            m.guid,
            Some(m.name.clone()),
            0,
            true,
            classes,
            types,
        ),
        // Unstreamed: the roster record, snapshotted from the descriptor at despawn, seated at 1/1
        // for a member never seen and patched by the wire. The reference's getters read the
        // descriptor, then the party record, then the pet record; a `partyN` token names a player,
        // so only `partypetN` reaches that last leg ([`pets`]).
        None => UnitState {
            exists: true,
            guid: m.guid,
            name: Some(m.name.clone()),
            health: stats.and_then(|s| s.cur_hp).unwrap_or(0),
            max_health: stats.and_then(|s| s.max_hp).unwrap_or(0),
            level: stats.and_then(|s| s.level).map_or(0, u32::from),
            power_type: stats.map_or(0, PartyMemberStatsInfo::shown_power_type),
            // Divided as on the live leg (`UnitMana`'s record path).
            power: stats.map_or(0, PartyMemberStatsInfo::shown_power),
            max_power: stats.map_or(0, PartyMemberStatsInfo::shown_max_power),
            // Connected is the record's own online bit (`+0x08 & 1`), which each list rewrites from
            // its row's status and a stats packet's status moves alone, so the roster byte is not
            // read. A held member never gets here, its 1 is `snapshot`'s; a member with no record
            // has no bit to read.
            is_connected: stats.is_some_and(PartyMemberStatsInfo::is_online),
            // Dead and ghost from the record, as the reference's `UnitIsDead` (`+0x08 & 4`) and
            // `UnitIsGhost` (`& 8`) read it: fresher than the roster byte, which only
            // `SMSG_GROUP_LIST` moves. AFK and DND likewise (`0x60cd0c`, `0x60cde9`).
            dead: stats.is_some_and(|s| s.has_status(member_status::DEAD)),
            ghost: stats.is_some_and(|s| s.has_status(member_status::GHOST)),
            // PvP and free-for-all likewise, the record's bits 1 and 4 (`0x60cedc`, `0x60d057`).
            pvp: stats.is_some_and(|s| s.has_status(member_status::PVP)),
            is_pvp_ffa: stats.is_some_and(|s| s.has_status(member_status::PVP_FFA)),
            afk: stats.is_some_and(|s| s.has_status(member_status::AFK)),
            dnd: stats.is_some_and(|s| s.has_status(member_status::DND)),
            in_vehicle: stats.is_some_and(PartyMemberStatsInfo::in_vehicle),
            ..Default::default()
        },
    };
    // A party member is always a same-faction friendly player: the popup's `UnitCanCooperate`
    // gate reads the reaction, which neither leg resolves for a party token.
    s.reaction = 5;
    s.faction_group = own_group;
    // A held member's status bits are its object's, an unheld one's its record's: the roster's
    // status byte is read by neither leg.
    overlay_roles(&mut s, m);
    s
}

/// The roster's legs a member reads over either leg: a player and its roles. The status getters
/// read the object and reach the member's record only when the lookup fails (`UnitIsDead`
/// `0x60f4f4` / `0x60f54b`, `UnitIsGhost` `0x60f5f6` / `0x60f631`, `UnitIsPVP` `0x60ce96` /
/// `0x60cecc`, `UnitIsPVPFreeForAll` `0x60d03c` / `0x60d047`).
pub(crate) fn overlay_roles(s: &mut UnitState, m: &GroupMemberEntry) {
    s.is_player = true;
    s.group_roles = m.roles;
}

/// The `"target"` snapshot of a group member or pet selected by guid alone: the getters read the
/// party record, then the pet record, as for a `partyN` or `partypetN` the object manager does not
/// hold (`0x60c2a0` answers it existing on the group test alone).
pub(crate) fn unheld_group_state(
    group: &GroupState,
    guid: u64,
    own_group: Option<String>,
    classes: Option<&benilla_formats::ChrClasses>,
    types: CreatureTypeSources<'_>,
    // `AreaTable.dbc`, for the tooltip's zone line.
    areas: Option<&benilla_formats::AreaTableCatalog>,
    // The name record, for the race and class of a unit with no object.
    names: &NameCache,
) -> Option<UnitState> {
    if let Some(m) = group.members.iter().find(|m| m.guid == guid) {
        let stats = group.stats.get(&guid);
        let mut s = member_unit_state(m, stats, None, own_group, classes, types);
        // No object: the record's PvP bit (`0x521fda`).
        s.selection_color = crate::target::selection_color_unheld(
            stats.is_some_and(|r| r.has_status(member_status::PVP)),
        );
        // Race and class off the name record, by its sex (`UnitRace` `0x60fe37`, `UnitClass`
        // `0x60ffb7`, the tooltip `0x6218d4`).
        if let Some((race, class, gender)) = names.player_traits(guid) {
            if let Some((n, f)) = crate::runtime::locale_names::race_names_of(race, Some(gender)) {
                (s.race, s.race_file) = (Some(n.into()), Some(f.into()));
            }
            if let Some((n, f)) = crate::runtime::locale_names::class_names_of(class, Some(gender))
            {
                (s.class, s.class_file) = (Some(n.into()), Some(f.into()));
            }
        }
        // The zone's bare row name (`0x78ed80` with no parent).
        s.unheld_member = stats.map(|r| UnheldMember {
            name_record: names.peek(guid).is_some(),
            zone: r
                .zone
                .and_then(|z| areas?.name(z.into()))
                .map(str::to_string),
        });
        return Some(s);
    }
    let owner = group
        .stats
        .iter()
        .find(|(_, r)| r.pet_guid == Some(guid))
        .map(|(&owner, _)| owner)?;
    Some(pets::record_state(group, guid, owner, true))
}

/// A group pet the object manager does not hold, off its owner's record (`0x60c2a0`): it exists
/// while the roster still names it, its owner held or listed online.
pub(crate) fn unheld_pet_state(
    group: &GroupState,
    guid: u64,
    owner_held: impl Fn(u64) -> bool,
) -> Option<UnitState> {
    let owner = group
        .stats
        .iter()
        .find(|(_, r)| r.pet_guid == Some(guid))
        .map(|(&owner, _)| owner)?;
    let exists = group.roster_names_pet(owner, owner_held(owner));
    Some(pets::record_state(group, guid, owner, exists))
}

/// An unheld arena opponent's state off its slot's own stats record (`0x5497c0` -> `0x513c30`)
/// and the cached player name and traits.
pub(crate) fn unheld_arena_opponent_state(
    stats: &PartyMemberStatsInfo,
    names: &crate::units::names::NameCache,
    guid: u64,
) -> UnitState {
    let stats = Some(stats);
    let (race, class, gender) = names.player_traits(guid).unwrap_or((0, 0, 0));
    let (class_name, class_file) = crate::runtime::locale_names::class_names(class)
        .map(|(n, f)| (Some(n.to_string()), Some(f.to_string())))
        .unwrap_or((None, None));
    let (race_name, race_file) = crate::runtime::locale_names::race_names(race)
        .map(|(n, f)| (Some(n.to_string()), Some(f.to_string())))
        .unwrap_or((None, None));
    UnitState {
        // `0x60c2a0` (`UnitExists`) returns nil when an arena opponent is not in the object
        // manager and not a party/raid member (`0x512a30`), while `UnitName`/`UnitHealth` etc.
        // still read the remote stats record (`0x5497c0`) and name cache (`0x60e920`).
        // `UnitIsPlayer` (`0x60c4b0`) and the reaction verbs (`0x60d280`, `0x60d330`) need a held
        // object, so they answer nil here.
        exists: false,
        guid,
        is_player: false,
        name: names.peek(guid).map(str::to_string),
        health: stats.and_then(|s| s.cur_hp).unwrap_or(0),
        max_health: stats.and_then(|s| s.max_hp).unwrap_or(0),
        level: stats.and_then(|s| s.level).map_or(0, u32::from),
        power_type: stats.map_or(0, PartyMemberStatsInfo::shown_power_type),
        power: stats.map_or(0, PartyMemberStatsInfo::shown_power),
        max_power: stats.map_or(0, PartyMemberStatsInfo::shown_max_power),
        is_connected: stats.is_some_and(PartyMemberStatsInfo::is_online),
        dead: stats.is_some_and(|s| s.has_status(member_status::DEAD)),
        ghost: stats.is_some_and(|s| s.has_status(member_status::GHOST)),
        pvp: stats.is_some_and(|s| s.has_status(member_status::PVP)),
        is_pvp_ffa: stats.is_some_and(|s| s.has_status(member_status::PVP_FFA)),
        afk: stats.is_some_and(|s| s.has_status(member_status::AFK)),
        dnd: stats.is_some_and(|s| s.has_status(member_status::DND)),
        in_vehicle: stats.is_some_and(PartyMemberStatsInfo::in_vehicle),
        class: class_name,
        class_file,
        race: race_name,
        race_file,
        sex: if race != 0 || class != 0 {
            gender + 2
        } else {
            0
        },
        reaction: 0,
        // No object: the record's PvP bit (`0x521ffe`).
        selection_color: crate::target::selection_color_unheld(
            stats.is_some_and(|r| r.has_status(member_status::PVP)),
        ),
        ..Default::default()
    }
}

/// An unheld arena pet's state off its owner's slot record (`0x549810`, `0x549860`).
pub(crate) fn unheld_arena_pet_state(record: &PartyMemberStatsInfo, pet_guid: u64) -> UnitState {
    pets::stats_state(Some(record), pet_guid, 0, false)
}

/// `"party1".."party4"` → the roster entry it names.
fn member_for_token<'a>(group: &'a GroupState, token: &str) -> Option<&'a GroupMemberEntry> {
    let n: usize = token.strip_prefix("party")?.parse().ok()?;
    // The slot view the feed publishes the tokens from, so the two agree.
    (1..=4)
        .contains(&n)
        .then(|| group.party_slots().nth(n - 1))?
}

/// The script layer's unit-token resolve, `(unit, guid, true)` (`0x60abf0`): "" is the target,
/// then a token, then a name.
fn unit_guid(
    group: &GroupState,
    self_guid: Option<u64>,
    target: Option<u64>,
    self_name: Option<&str>,
    unit: &str,
) -> Option<u64> {
    let token = unit.to_ascii_lowercase();
    match token.as_str() {
        "" | "target" => return target,
        "player" => return self_guid,
        _ => {}
    }
    if token
        .strip_prefix("party")
        .is_some_and(|n| n.parse::<u8>().is_ok())
    {
        return member_for_token(group, &token).map(|m| m.guid);
    }
    if let Some(n) = token
        .strip_prefix("raid")
        .and_then(|n| n.parse::<u32>().ok())
    {
        return raid_guid_at(group, self_guid, n);
    }
    if self_name.is_some_and(|n| n.eq_ignore_ascii_case(unit)) {
        return self_guid;
    }
    group
        .members
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(unit))
        .map(|m| m.guid)
}

/// What the party intents apply against.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PartyDrain<'w, 's> {
    group: ResMut<'w, GroupState>,
    selection: Res<'w, Selection>,
    names: Res<'w, NameCache>,
    name_waits: Option<ResMut<'w, crate::units::names::NameWaits>>,
    /// The active player's guid, kept through a worldport (`0x6d9002`).
    active: Option<Res<'w, benilla_session::net::SelfGuid>>,
    self_q: Query<'w, 's, &'static Guid, With<SelfPlayer>>,
    commands: Res<'w, NetCommands>,
    /// The Grouping flag `InviteUnit` sets and sends ahead of its refusal (`0x6d430c`).
    tutorials: crate::frames::tutorial::TutorialLive<'w>,
    /// Its refusals and lines, shown at the display (`0x5216f0`) as the call's step returns.
    ui_errors: ResMut<'w, crate::ui_host::script::live::UiEvents>,
    raid_map: super::net::CurrentRaidMap<'w>,
    signals: Option<NonSendMut<'w, crate::ui_host::script::live::UniqueSignals>>,
    /// What `SetRaidTarget`'s refusals read off the marked unit (`0x574c0d`, `0x574c5b`).
    marked: MarkedUnit<'w, 's>,
    /// The held players the group verbs' name scan walks (`0x520190`).
    players: crate::target::PlayerLookup<'w, 's>,
}

/// The objects and faction table `SetRaidTarget` reads.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MarkedUnit<'w, 's> {
    index: Option<Res<'w, GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    me: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
}

impl MarkedUnit<'_, '_> {
    fn store(&self, guid: u64) -> Option<&ObjectStore> {
        let &e = self.index.as_deref()?.0.get(&guid)?;
        self.stores.get(e).ok()
    }
}

/// The board walk (`0x5728c0`): the first icon holding `guid`, 8 for none; no zero guard, so 0
/// matches the first unset icon.
fn board_index(board: &[u64; 8], guid: u64) -> usize {
    board.iter().position(|&g| g == guid).unwrap_or(8)
}

/// The stored loot cells (`[0xacc6c8]`, `[0xbd1970]`, `[0xacc6cc]`), the reset's group loot at
/// threshold 2 (`0x52d8a0`) before any list.
fn stored_loot(group: &GroupState) -> GroupLootInfo {
    group.loot.unwrap_or(GroupLootInfo {
        method: 3,
        master: 0,
        threshold: 2,
    })
}

/// The group verbs' player (`0x520190`, typemask `0x10`): ourselves or a group member, 0 on a
/// miss. Filter mode 5 (a party) and 6 (a raid) keep the same guids where the verbs pick them.
pub(crate) fn group_player<'a>(
    group: &GroupState,
    self_guid: Option<u64>,
    names: &NameCache,
    players: &crate::target::PlayerLookup,
    held: impl Fn(u64) -> Option<&'a ObjectStore>,
    query: &GroupQuery,
) -> u64 {
    // The resolver needs our object (`0x5201b9`).
    let Some(me) = self_guid.filter(|&g| held(g).is_some()) else {
        return 0;
    };
    let member = |g: u64| group.in_party_or_raid(Some(me), g);
    match query.token {
        // A token's guid (`0x5201f5`): 0 is a miss (`0x520209`); a held object must be a player
        // and pass the filter (`0x52022d`, `0x520245`), an unheld one the filter past ourselves
        // (`0x52025d`), each keeping ourselves and the group alone (`0x518e40`, `0x5130d0`).
        Some(g) => match held(g) {
            Some(store) => {
                let player =
                    store.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player);
                if player && member(g) {
                    g
                } else {
                    0
                }
            }
            None if g != me && member(g) => g,
            None => 0,
        },
        // An empty name with no target is a miss, not a scan (`0x60b029`, `0x520209`).
        None if query.name.is_empty() => 0,
        // The name scan (`0x52027e`), the exact flag its compare length (`0x520293`).
        None => {
            let roster = crate::spell::group_relation::GroupRoster::of(group, Some(me));
            players
                .find_group_member(
                    names,
                    &roster,
                    me,
                    |g| held(g).is_some(),
                    &query.name,
                    name_match(query),
                )
                .unwrap_or(0)
        }
    }
}

fn name_match(query: &GroupQuery) -> crate::target::NameMatch {
    if query.exact {
        crate::target::NameMatch::ExactOnly
    } else {
        crate::target::NameMatch::PrefixOk
    }
}

/// The assignment verbs' second ask on a miss (`0x52e30f`, `0x52e0b2`, typemask 8, mode 0): does
/// the argument name a held unit at all? A token naming nobody falls to the name scan.
pub(crate) fn names_held_unit<'a>(
    names: &NameCache,
    players: &crate::target::PlayerLookup,
    held: impl Fn(u64) -> Option<&'a ObjectStore>,
    query: &GroupQuery,
) -> bool {
    match query.token {
        Some(g) => held(g).is_some_and(|s| s.0.is_unit()),
        None => players.held_unit_named(names, &query.name, name_match(query)),
    }
}

/// `/partytest`'s member: the token's guid, else a mirror member's whole name.
fn sandbox_guid(group: &GroupState, query: &GroupQuery) -> Option<u64> {
    query.token.or_else(|| {
        group
            .members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&query.name))
            .map(|m| m.guid)
    })
}

/// One party verb's request inside its call, with the lent `World`: its send, its store and its
/// lines (`0x51ab20`, `0x51a6e0`, `0x51a7a0`, `0x573e10`, `0x52cf00`, `0x526050`, `0x50dc10`).
pub(crate) fn run_request(world: &mut World, request: PartyRequest) {
    if let Err(e) = world.run_system_cached_with(apply_party_request, request) {
        error!("ui_party: a party request did not run: {e}");
    }
}

fn apply_party_request(In(req): In<PartyRequest>, p: PartyDrain) {
    use crate::frames::action::signals::SignalSink;
    let PartyDrain {
        mut group,
        selection,
        names,
        mut name_waits,
        active,
        self_q,
        commands,
        mut tutorials,
        mut ui_errors,
        raid_map,
        mut signals,
        marked,
        players,
    } = p;
    // Our raid row is the active player's guid, our object or not (`0x6d9002`).
    let self_guid = active
        .as_deref()
        .and_then(|s| s.0)
        .or_else(|| self_q.iter().next().map(|g| g.0));
    let self_name = self_guid.and_then(|g| names.peek(g)).map(str::to_string);
    #[allow(clippy::never_loop)] // one request; `continue` is its early return
    for req in [req] {
        // In the sandbox the server holds no group, so the group-changing intents apply to the
        // mirror as its echo would. Invites and accept/decline stay real: a real group ends it.
        if group.test
            && test_apply_local(
                &mut group,
                &mut ui_errors,
                &mut signals,
                &req,
                self_guid,
                (self_name.as_deref(), name_waits.as_deref_mut()),
                selection.guid,
            )
        {
            continue;
        }
        match req {
            PartyRequest::Accept { roles } => {
                let _ = commands.0.send(ClientCommand::GroupAccept { roles });
                group.pending_invite = None;
            }
            PartyRequest::OptOutOfLoot(on) => {
                // The flag, then its send (`0x52cb40`).
                group.opt_out_of_loot = on;
                let _ = commands.0.send(ClientCommand::OptOutOfLoot { on });
            }
            PartyRequest::Decline => {
                let _ = commands.0.send(ClientCommand::GroupDecline);
                group.pending_invite = None;
            }
            PartyRequest::Leave => {
                let _ = commands.0.send(ClientCommand::GroupLeave);
            }
            PartyRequest::InviteUnit { name, flags } => {
                // `0x51a6e0` needs the active player; `0x6d4300` flags the tutorial, then refuses our name.
                if self_guid.is_none() {
                    continue;
                }
                // `0x6d430c` -> `0x530450`: the flag's packet goes out ahead of the invite's.
                tutorials.flag(crate::frames::tutorial::id::GROUPING, Some(&commands));
                if self_name
                    .as_deref()
                    .is_some_and(|me| me.eq_ignore_ascii_case(&name))
                {
                    ui_errors.line(benilla_ui::frames::action::errors::UiError::key(
                        "ERR_INVITE_SELF",
                    ));
                    continue;
                }
                let _ = commands.0.send(ClientCommand::GroupInvite { name, flags });
            }
            PartyRequest::UninviteUnit { unit, reason } => {
                // `0x51a7a0` sends by guid only, `CMSG_GROUP_UNINVITE_GUID` with the reason.
                if self_guid.is_none() {
                    continue;
                }
                if let Some(guid) = unit_guid(
                    &group,
                    self_guid,
                    selection.guid,
                    self_name.as_deref(),
                    &unit,
                ) {
                    let _ = commands
                        .0
                        .send(ClientCommand::GroupUninviteGuid { guid, reason });
                }
            }
            PartyRequest::PromoteToLeader(member) => {
                // `0x573e6b`: a miss sends nothing.
                let held = |g| marked.store(g);
                let guid = group_player(&group, self_guid, &names, &players, held, &member);
                if guid != 0 {
                    let _ = commands.0.send(ClientCommand::GroupSetLeader { guid });
                }
            }
            PartyRequest::LootMethod { method, master } => {
                // Master loot names its looter, refused with 0x51 on a miss (`0x52ddd5`).
                let looter = match &master {
                    Some(m) => {
                        let held = |g| marked.store(g);
                        let guid = group_player(&group, self_guid, &names, &players, held, m);
                        if guid == 0 {
                            ui_errors.line(benilla_ui::frames::action::errors::UiError::s(
                                "ERR_TARGET_NOT_IN_GROUP_S",
                                m.name.clone(),
                            ));
                            continue;
                        }
                        guid
                    }
                    None => 0,
                };
                // Only with our object (`0x52de19`), sending the stored threshold (`0x52de1d`).
                if marked.me.is_empty() {
                    continue;
                }
                let _ = commands.0.send(ClientCommand::LootMethod {
                    method,
                    master: looter,
                    threshold: stored_loot(&group).threshold.into(),
                });
            }
            // `SetRaidTarget` (`0x574ab0`): icon `index` on the token's unit, 0 or past 8 clears
            // the unit's own icon.
            // The binding resolved the token at the call (`0x574aee`) and returned on none
            // (`0x574afe`).
            PartyRequest::SetRaidTarget { mut guid, index } => {
                let mut icon = usize::from(index).wrapping_sub(1) & 0xff;
                if icon < 8 {
                    // A unit outside the group must be held and, a player, one we cooperate with
                    // (`0x574bc9`-`0x574c6d`).
                    let member =
                        group.in_party_or_raid(self_guid, guid) || group.is_member_or_pet(guid);
                    if !member {
                        let Some(store) = marked.store(guid) else {
                            ui_errors.line(benilla_ui::frames::action::errors::UiError::key(
                                "ERR_GENERIC_NO_TARGET",
                            ));
                            continue;
                        };
                        let own = marked.me.iter().next();
                        let player = store.0.object_type()
                            == Some(benilla_protocol::messages::ObjectType::Player);
                        let empty = benilla_session::net::Reputations::default();
                        if own.is_some()
                            && Some(guid) != self_guid
                            && player
                            && !crate::target::ring::cooperates_with_player(
                                marked.factions.as_deref(),
                                marked.reputations.as_deref().unwrap_or(&empty),
                                &*group,
                                Some(store),
                                own,
                                true,
                            )
                        {
                            ui_errors.line(benilla_ui::frames::action::errors::UiError::key(
                                "ERR_INVALID_RAID_TARGET",
                            ));
                            continue;
                        }
                    }
                } else {
                    // The clear: the unit's own icon, with no unit (`0x574b41`-`0x574b54`).
                    icon = board_index(&group.raid_targets, guid);
                    guid = 0;
                    if icon >= 8 {
                        continue;
                    }
                }
                // Grouped, the request alone (`0x574b5a`, `0x574c7e`).
                if group.in_raid() || group.in_party() {
                    let _ = commands.0.send(ClientCommand::SetRaidTarget {
                        icon: icon as u8,
                        guid,
                    });
                    continue;
                }
                // Solo, the board in place, then `RAID_TARGET_UPDATE` (`0x574b7b`-`0x574bb8`).
                let old = board_index(&group.raid_targets, guid);
                if old == icon || old < 8 {
                    group.apply_raid_target(old as u8, 0);
                }
                if old != icon {
                    group.apply_raid_target(icon as u8, guid);
                }
                ui_errors.fire("RAID_TARGET_UPDATE", Vec::new());
            }
            PartyRequest::LootThreshold(threshold) => {
                // Only with our object (`0x52def1`), sending the stored method and looter
                // (`0x52defa`-`0x52df08`).
                if marked.me.is_empty() {
                    continue;
                }
                let stored = stored_loot(&group);
                let _ = commands.0.send(ClientCommand::LootMethod {
                    method: stored.method.into(),
                    master: stored.master,
                    threshold,
                });
            }
            // ── The raid-management verbs ────────────────────────────────────
            //
            // The RaidFrame names rows by index, UnitPopup by name. A row that is not there sends
            // nothing, as in the reference's bindings (`UninviteFromRaid`).
            PartyRequest::ConvertToRaid => {
                let _ = commands.0.send(ClientCommand::GroupRaidConvert);
            }
            PartyRequest::SetSubgroup { index, group: sub } => {
                // Lua subgroups 1..8 are wire 0..7, the flags' bits 0-2
                // (`Server/Packets/Group.cpp:158`); out-of-range ones are dropped, never wrapped.
                let Some(sub) = (1..=8).contains(&sub).then(|| (sub - 1) as u8) else {
                    continue;
                };
                let Some(name) = raid_guid_at(&group, self_guid, index)
                    .and_then(|g| raid_name_of(&group, self_guid, &names, g))
                else {
                    continue;
                };
                let _ = commands
                    .0
                    .send(ClientCommand::GroupChangeSubGroup { name, group: sub });
            }
            PartyRequest::SwapSubgroup { index, other } => {
                let pair = raid_guid_at(&group, self_guid, index)
                    .zip(raid_guid_at(&group, self_guid, other))
                    .and_then(|(a, b)| {
                        Some((
                            raid_name_of(&group, self_guid, &names, a)?,
                            raid_name_of(&group, self_guid, &names, b)?,
                        ))
                    });
                if let Some((name, other)) = pair {
                    let _ = commands
                        .0
                        .send(ClientCommand::GroupSwapSubGroup { name, other });
                }
            }
            PartyRequest::AssistantLeader { member, grant } => {
                // `0x573f4b`, `0x57402b`: a miss sends nothing.
                let held = |g| marked.store(g);
                let guid = group_player(&group, self_guid, &names, &players, held, &member);
                if guid != 0 {
                    let _ = commands
                        .0
                        .send(ClientCommand::GroupAssistantLeader { guid, grant });
                }
            }
            PartyRequest::PartyAssignment {
                assignment,
                set,
                guid,
            } => {
                let _ = commands.0.send(ClientCommand::PartyAssignment {
                    assignment,
                    set,
                    guid,
                });
            }
            PartyRequest::SavedInstanceExtend {
                map,
                difficulty,
                extend,
            } => {
                let _ = commands.0.send(ClientCommand::SavedInstanceExtend {
                    map,
                    difficulty,
                    extend,
                });
            }
            // `0x50dc10`'s store, ahead of its line and its send.
            PartyRequest::MarkSavedInstance { index, extend } => {
                if let Some(row) = group.saved_instances.get_mut(index) {
                    row.extended = extend;
                }
            }
            PartyRequest::ReadyCheckStart => {
                let _ = commands.0.send(ClientCommand::ReadyCheckStart);
            }
            PartyRequest::ReadyCheckAnswer(ready) => {
                let _ = commands.0.send(ClientCommand::ReadyCheckAnswer { ready });
            }
            PartyRequest::ReadyCheckFinish => {
                let _ = commands.0.send(ClientCommand::ReadyCheckFinish);
            }
            PartyRequest::RequestRaidInfo => {
                let _ = commands.0.send(ClientCommand::RequestRaidInfo);
            }
            // `0x526050`: both difficulties stored, the line when the current one moved, then
            // the send.
            PartyRequest::SetDungeonDifficulty(difficulty) => {
                let set = benilla_protocol::messages::DifficultySet {
                    difficulty,
                    set_player: true,
                    set_group: true,
                };
                for line in group.apply_dungeon_difficulty(set) {
                    ui_errors.line(line);
                }
                let _ = commands
                    .0
                    .send(ClientCommand::SetDungeonDifficulty { difficulty });
            }
            // `0x5261a0`: the raid setter with both flags (`0x5255a0`), then the send.
            PartyRequest::SetRaidDifficulty(difficulty) => {
                let set = benilla_protocol::messages::DifficultySet {
                    difficulty,
                    set_player: true,
                    set_group: true,
                };
                let me = active.as_ref().and_then(|g| g.0).unwrap_or(0);
                let (request, lines) = group.apply_raid_difficulty(set, &raid_map.kind(), me);
                for line in lines {
                    ui_errors.line(line);
                }
                // A dynamic map's request goes ahead of the set (`0x525611`, `0x526254`).
                if let Some(request) = request {
                    let _ = commands.0.send(request);
                }
                let _ = commands
                    .0
                    .send(ClientCommand::SetRaidDifficulty { difficulty });
            }
        }
    }
}

/// The sandbox half of [`apply_party_request`]: apply one group-changing intent to the mirror as
/// the server's echo would. False for the intents that stay real (invites, accept and decline).
fn test_apply_local(
    group: &mut GroupState,
    ui: &mut crate::ui_host::script::live::UiEvents,
    signals: &mut Option<NonSendMut<crate::ui_host::script::live::UniqueSignals>>,
    req: &PartyRequest,
    self_guid: Option<u64>,
    (self_name, name_waits): (Option<&str>, Option<&mut crate::units::names::NameWaits>),
    target_guid: Option<u64>,
) -> bool {
    let was_raid = group.group_type == GROUPTYPE_RAID;
    let handled = apply_test_intent(group, req, self_guid, target_guid);
    if handled {
        group.reseat_party();
    }
    match req {
        PartyRequest::ReadyCheckStart => {
            let initiator = self_guid.unwrap_or(0);
            // The echo's two steps: the arm (`0x574d50`), then the initiator-name step
            // (`0x5747d0`), whose `READY_CHECK` (`0x574808`) is followed by the 30 s timer
            // (`0x57486b`); it waits on the name as the packet's does (`0x574edb`).
            let name = self_name.map(str::to_string);
            if name.is_none() && initiator != 0 {
                if let Some(waits) = name_waits {
                    waits.wait(
                        crate::units::names::NameKey::Player(initiator),
                        crate::units::names::NameWait::Party(super::NameWait::ReadyCheck),
                    );
                }
            }
            ui.write(move |s| {
                s.ready_check_armed(initiator);
                if let Some(name) = name {
                    s.ready_check_initiated(&name);
                }
            });
        }
        PartyRequest::RequestRaidInfo => ui.fire("UPDATE_INSTANCE_INFO", Vec::new()),
        _ => {}
    }
    // The server answers each of these with a fresh `SMSG_GROUP_LIST`, which the reference signals
    // `PARTY_MEMBERS_CHANGED` for whether or not it changed anything. A raid's list also signals
    // `RAID_ROSTER_UPDATE`, and the one that ends a raid for the roster it drops.
    if matches!(
        req,
        PartyRequest::Leave
            | PartyRequest::UninviteUnit { .. }
            | PartyRequest::PromoteToLeader(_)
            | PartyRequest::LootMethod { .. }
            | PartyRequest::LootThreshold(_)
            | PartyRequest::ConvertToRaid
            | PartyRequest::SetSubgroup { .. }
            | PartyRequest::SwapSubgroup { .. }
            | PartyRequest::AssistantLeader { .. }
    ) {
        if let Some(signals) = signals.as_mut() {
            signals.unique_signal("PARTY_MEMBERS_CHANGED");
        }
        if was_raid || group.group_type == GROUPTYPE_RAID {
            ui.fire("RAID_ROSTER_UPDATE", Vec::new());
        }
    }
    handled
}

/// [`test_apply_local`]'s mirror edit: the intent's effect on the group, whatever list answers it.
fn apply_test_intent(
    group: &mut GroupState,
    req: &PartyRequest,
    self_guid: Option<u64>,
    target_guid: Option<u64>,
) -> bool {
    match req {
        PartyRequest::Leave => {
            // The all-zero list's reset: the group facts and sandbox flag, not the session state.
            group.leave_group();
            true
        }
        PartyRequest::UninviteUnit { unit, .. } => {
            if let Some(guid) = unit_guid(group, self_guid, target_guid, None, unit)
                .filter(|g| Some(*g) != self_guid)
            {
                group.members.retain(|m| m.guid != guid);
                group.stats.remove(&guid);
            }
            true
        }
        PartyRequest::PromoteToLeader(member) => {
            if let Some(guid) = sandbox_guid(group, member) {
                let _ = group.set_party_leader(guid);
            }
            true
        }
        PartyRequest::LootMethod { method, master } => {
            // The looter by name among the mirror's members, else ourselves.
            let looter = master
                .as_ref()
                .map_or(0, |m| sandbox_guid(group, m).or(self_guid).unwrap_or(0));
            let stored = stored_loot(group);
            group.loot = Some(GroupLootInfo {
                method: *method as u8,
                master: looter,
                threshold: stored.threshold,
            });
            true
        }
        PartyRequest::LootThreshold(threshold) => {
            let stored = stored_loot(group);
            group.loot = Some(GroupLootInfo {
                threshold: *threshold as u8,
                ..stored
            });
            true
        }
        &PartyRequest::SetRaidTarget { guid, index } => {
            if index >= 1 {
                // The server clears the unit's old icon first (`SetTargetIcon`): one mark per unit.
                for slot in group.raid_targets.iter_mut() {
                    if *slot == guid {
                        *slot = 0;
                    }
                }
                group.apply_raid_target(index - 1, guid);
            } else {
                let current = group.raid_target_index(guid);
                if current >= 1 {
                    group.apply_raid_target(current - 1, 0);
                }
            }
            true
        }
        // ── The raid verbs, sandboxed ─────────────────────────────────────────
        //
        // So `/partytest raid` exercises the drag, the ready check and the kick without a raid.
        PartyRequest::ConvertToRaid => {
            group.group_type = 1;
            true
        }
        PartyRequest::SetSubgroup { index, group: sub } => {
            if (1..=8).contains(sub) {
                set_test_subgroup(group, self_guid, *index, (*sub - 1) as u8);
            }
            true
        }
        PartyRequest::SwapSubgroup { index, other } => {
            let a = test_subgroup_of(group, self_guid, *index);
            let b = test_subgroup_of(group, self_guid, *other);
            if let (Some(a), Some(b)) = (a, b) {
                set_test_subgroup(group, self_guid, *index, b);
                set_test_subgroup(group, self_guid, *other, a);
            }
            true
        }
        PartyRequest::AssistantLeader { member, grant } => {
            let guid = sandbox_guid(group, member);
            if let Some(m) = group.members.iter_mut().find(|m| Some(m.guid) == guid) {
                if *grant {
                    m.flags |= GROUP_MEMBER_ASSISTANT;
                } else {
                    m.flags &= !GROUP_MEMBER_ASSISTANT;
                }
            }
            true
        }
        // The server's echo to the whole group, us included, naming us as the initiator.
        PartyRequest::ReadyCheckStart => true,
        // Answered at once with the seeded list, as the server answers a second ask.
        PartyRequest::RequestRaidInfo => true,
        _ => false,
    }
}

/// The sandbox's subgroup read: raid row `index`'s 0-based subgroup, ours from `own_flags` and
/// everyone else's from their roster entry, as the wire splits them.
fn test_subgroup_of(group: &GroupState, self_guid: Option<u64>, index: u32) -> Option<u8> {
    let guid = raid_guid_at(group, self_guid, index)?;
    if Some(guid) == self_guid {
        return Some(group.own_flags & GROUP_MEMBER_SUBGROUP);
    }
    group
        .members
        .iter()
        .find(|m| m.guid == guid)
        .map(|m| m.flags & GROUP_MEMBER_SUBGROUP)
}

/// The sandbox's subgroup write: bits 0-2 only, so the assistant bit in that byte survives.
fn set_test_subgroup(group: &mut GroupState, self_guid: Option<u64>, index: u32, sub: u8) {
    let Some(guid) = raid_guid_at(group, self_guid, index) else {
        return;
    };
    let put =
        |flags: &mut u8| *flags = (*flags & !GROUP_MEMBER_SUBGROUP) | (sub & GROUP_MEMBER_SUBGROUP);
    if Some(guid) == self_guid {
        put(&mut group.own_flags);
    } else if let Some(m) = group.members.iter_mut().find(|m| m.guid == guid) {
        put(&mut m.flags);
    }
}

/// The `/partytest` roster: four unstreamed synthetic members with mixed statuses and records,
/// through the real apply path, so every party frame state shows with no server. `player_xy` (our
/// live WoW position) places their minimap blips: Alice 30 yd out (dot), Bob 80 yd (dot, a rim
/// arrow one zoom in), Carol 300 yd (rim arrow), Dave offline (none).
pub(crate) fn synthetic_roster(
    group: &mut GroupState,
    player_xy: Option<(f32, f32)>,
) -> Vec<benilla_ui::frames::action::errors::UiError> {
    let members = vec![
        GroupMemberEntry {
            name: "Alice".into(),
            guid: 0xF001,
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        },
        GroupMemberEntry {
            name: "Bob".into(),
            guid: 0xF002,
            status: member_status::ONLINE | member_status::AFK,
            flags: 0,
            roles: 0,
        },
        GroupMemberEntry {
            name: "Carol".into(),
            guid: 0xF003,
            status: member_status::ONLINE | member_status::DEAD,
            flags: 0,
            roles: 0,
        },
        GroupMemberEntry {
            name: "Dave".into(),
            guid: 0xF004,
            status: member_status::OFFLINE,
            flags: 0,
            roles: 0,
        },
    ];
    let lines = group
        .apply_list(
            0,
            0,
            members,
            0xF001,
            Some(GroupLootInfo {
                method: 2,
                master: 0xF003,
                threshold: 3,
            }),
            None,
        )
        .lines;
    // Blip offsets from us on WoW axes (+x north, +y west), truncated to `i16` as on the wire.
    let seat = |dx: f32, dy: f32| player_xy.map(|(px, py)| ((px + dx) as i16, (py + dy) as i16));
    for (guid, hp, max, level, power_type, pos) in [
        (0xF001u64, 820u32, 1240u32, 32u16, 0u8, seat(30.0, 0.0)),
        (0xF002, 455, 980, 30, 3, seat(0.0, 80.0)),
        (0xF003, 0, 1105, 31, 0, seat(-300.0, 0.0)),
        (0xF004, 0, 0, 0, 0, None),
    ] {
        // A server's full stats carry the status, which the record's online bit is read from.
        let status = group
            .members
            .iter()
            .find(|m| m.guid == guid)
            .map(|m| u16::from(m.status));
        group.apply_stats(
            guid,
            true,
            PartyMemberStatsInfo {
                status,
                cur_hp: Some(hp),
                max_hp: Some(max),
                level: Some(level),
                power_type: Some(power_type),
                cur_power: Some(300),
                max_power: Some(410),
                position: pos,
                ..Default::default()
            },
        );
    }
    // Sandbox on, after `apply_list` cleared it: the drain now applies menu intents locally.
    group.test = true;
    lines
}

/// The `/partytest raid` roster: 24 synthetic members in subgroups 1 to 5 plus us, a raid we lead
/// with every class colour and a dead, an offline and an AFK member. Their classes go into the
/// name cache, where [`raid_roster`] reads them; six lockouts fill the Raid Info panel.
pub(crate) fn synthetic_raid(
    group: &mut GroupState,
    names: &mut NameCache,
    self_guid: Option<u64>,
) -> Vec<benilla_ui::frames::action::errors::UiError> {
    // (name, class id, race id) as `ChrClasses`/`ChrRaces` ids: eight classes, so every
    // `RAID_CLASS_COLORS` colour shows; the races are cosmetic.
    const ROSTER: [(&str, u8, u8); 24] = [
        ("Alaric", 1, 1),  // Warrior
        ("Brienne", 2, 1), // Paladin
        ("Cassian", 3, 3), // Hunter
        ("Dara", 4, 4),    // Rogue
        ("Elowen", 5, 1),  // Priest
        ("Fenwick", 7, 3), // Shaman, Horde-only in 1.12, here for its colour
        ("Gwendal", 8, 7), // Mage
        ("Halvard", 9, 1), // Warlock
        ("Isolde", 11, 4), // Druid
        ("Jorund", 1, 3),
        ("Kestrel", 4, 4),
        ("Lysa", 5, 4),
        ("Mordred", 9, 1),
        ("Nessa", 8, 7),
        ("Oswin", 2, 1),
        ("Perrin", 3, 4),
        ("Quilla", 11, 4),
        ("Roderick", 1, 1),
        ("Sable", 4, 4),
        ("Tarrin", 5, 3),
        ("Ulric", 2, 1),
        ("Vesper", 8, 7),
        ("Wystan", 9, 1),
        ("Yorick", 3, 3),
    ];
    let mut members = Vec::with_capacity(ROSTER.len());
    for (i, (name, class, race)) in ROSTER.iter().enumerate() {
        let guid = 0xF100 + i as u64;
        // Subgroups 1 to 5, five apiece, with our seat in group 1: `(i + 1) / 5` lands 4/5/5/5/5.
        let subgroup = ((i + 1) / 5) as u8 & GROUP_MEMBER_SUBGROUP;
        let mut status = member_status::ONLINE;
        let mut flags = subgroup;
        match i {
            // One assistant (the `(A)` token), one dead (red), one offline (grey), one AFK.
            0 => flags |= GROUP_MEMBER_ASSISTANT,
            3 => status |= member_status::DEAD,
            7 => status = member_status::OFFLINE,
            12 => status |= member_status::AFK,
            _ => {}
        }
        names.insert_player(guid, (*name).to_string(), Some((*race, *class, 0)));
        members.push(GroupMemberEntry {
            name: (*name).to_string(),
            guid,
            status,
            flags,
            roles: 0,
        });
    }
    // A raid we lead, so `IsRaidLeader()` is true and the leader-only controls are live.
    let leader = self_guid.unwrap_or(0);
    let lines = group
        .apply_list(
            1,
            0, // our flags: subgroup 1 (0-based 0), no assistant bit
            members,
            leader,
            Some(GroupLootInfo {
                method: 2,
                master: leader,
                threshold: 3,
            }),
            self_guid,
        )
        .lines;
    // Records for every member: fake guids never stream, so the merged view shows these.
    for (i, _) in ROSTER.iter().enumerate() {
        let guid = 0xF100 + i as u64;
        let dead = i == 3;
        let status = group
            .members
            .iter()
            .find(|m| m.guid == guid)
            .map(|m| u16::from(m.status));
        group.apply_stats(
            guid,
            true,
            PartyMemberStatsInfo {
                status,
                cur_hp: Some(if dead {
                    0
                } else {
                    2100 + (i as u32 * 37) % 900
                }),
                max_hp: Some(3000),
                level: Some(58 + (i as u16 % 3)),
                power_type: Some(0),
                cur_power: Some(1200),
                max_power: Some(2400),
                ..Default::default()
            },
        );
    }
    // Six lockouts: the Raid Info panel shows four rows and scrolls from five
    // (`RaidFrame.lua:108`). Real map ids, so the rows carry `Map.dbc` names.
    group.apply_raid_instance_info(
        [
            (409, 3 * 86_400 + 7_200, 1234), // Molten Core
            (249, 14_400, 77),               // Onyxia's Lair
            (469, 5 * 86_400, 812),          // Blackwing Lair
            (309, 2_700, 3),                 // Zul'Gurub
            (509, 2 * 86_400 + 60, 640),     // Ruins of Ahn'Qiraj
            (533, 6 * 86_400, 91),           // Naxxramas
        ]
        .into_iter()
        .map(
            |(map, reset, instance)| benilla_protocol::messages::RaidInstanceEntry {
                map,
                difficulty: 0,
                instance,
                locked: true,
                extended: false,
                reset,
            },
        )
        .collect(),
    );
    // Sandbox on, after `apply_list` cleared it.
    group.test = true;
    lines
}

#[cfg(test)]
mod tests {
    use super::super::pets::tests::{app, app_with, flag, frame, member, party, stream, ME};
    use super::*;

    /// A member or pet selected by guid alone snapshots as `"target"` off the records: the member
    /// as `partyN`'s unstreamed leg, the pet off its owner's pet block; a stranger has none.
    #[test]
    fn an_unheld_group_target_reads_the_member_and_pet_records() {
        const MEMBER: u64 = 0x1234;
        const PET: u64 = 0xF140_0000_0000_0077;
        let mut group = GroupState::default();
        group.apply_list(
            0,
            0,
            vec![GroupMemberEntry {
                name: "Brisca".into(),
                guid: MEMBER,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            }],
            MEMBER,
            None,
            None,
        );
        group.stats.insert(
            MEMBER,
            PartyMemberStatsInfo {
                status: Some(member_status::ONLINE.into()),
                cur_hp: Some(2400),
                max_hp: Some(3000),
                level: Some(41),
                pet_guid: Some(PET),
                pet_name: Some("Grimjaw".into()),
                pet_cur_hp: Some(70),
                pet_max_hp: Some(90),
                ..PartyMemberStatsInfo::default()
            },
        );
        let types = CreatureTypeSources::default();
        let mut names = NameCache::default();
        let m =
            unheld_group_state(&group, MEMBER, None, None, types, None, &names).expect("a member");
        assert_eq!((m.race, m.class), (None, None), "no name record yet");
        assert!(!m.unheld_member.expect("a record").name_record);
        names.insert_player(MEMBER, "Brisca".into(), Some((1, 2, 1)));
        let m = unheld_group_state(
            &group,
            MEMBER,
            Some("Alliance".into()),
            None,
            types,
            None,
            &names,
        )
        .expect("a member");
        assert!(m.exists && m.is_player && m.is_connected);
        assert_eq!((m.guid, m.name.as_deref()), (MEMBER, Some("Brisca")));
        assert_eq!((m.health, m.max_health, m.level), (2400, 3000, 41));
        assert_eq!(m.faction_group.as_deref(), Some("Alliance"));
        assert_eq!(
            (m.race.as_deref(), m.class_file.as_deref()),
            (Some("Human"), Some("PALADIN"))
        );
        assert!(m.unheld_member.as_ref().expect("a record").name_record);
        let p = unheld_group_state(&group, PET, None, None, types, None, &names).expect("a pet");
        assert!(p.exists);
        assert_eq!((p.owner, p.name.as_deref()), (MEMBER, Some("Grimjaw")));
        assert_eq!((p.health, p.max_health), (70, 90));
        assert!(unheld_group_state(&group, 0x5555, None, None, types, None, &names).is_none());

        // `UnitSelectionColor` off the record's PvP bit (`0x521fda`): blue, then green flagged.
        assert_eq!(m.selection_color, 0xFF00_00FF);
        group.stats.get_mut(&MEMBER).unwrap().status =
            Some((member_status::ONLINE | member_status::PVP).into());
        let flagged =
            unheld_group_state(&group, MEMBER, None, None, types, None, &names).expect("a member");
        assert_eq!(flagged.selection_color, 0xFF00_FF00);
    }

    /// An unheld member's zone for the tooltip comes off their record, in a raid as in a party,
    /// and a zone id with no `AreaTable.dbc` row names none.
    #[test]
    fn an_unheld_members_zone_is_the_records_area_name() {
        const MEMBER: u64 = 0x1234;
        let darnassus = benilla_formats::AreaTableRow {
            map_id: 1,
            zone_id: 0,
            explore_flag: 0,
            flags: 0,
            faction_group_mask: 0,
            exploration_level: 0,
            name: "Darnassus".into(),
            ambient_multiplier: 0.0,
        };
        let areas = benilla_formats::AreaTableCatalog::from_rows(vec![(1657, darnassus)]);
        // A party, then a raid.
        for group_type in [0, 1] {
            let mut group = GroupState::default();
            let member = GroupMemberEntry {
                name: "Brisca".into(),
                guid: MEMBER,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            };
            group.apply_list(group_type, 0, vec![member], MEMBER, None, None);
            for (zone, name) in [(1657, Some("Darnassus")), (0, None)] {
                group.stats.insert(
                    MEMBER,
                    PartyMemberStatsInfo {
                        zone: Some(zone),
                        ..PartyMemberStatsInfo::default()
                    },
                );
                let types = CreatureTypeSources::default();
                let s = unheld_group_state(
                    &group,
                    MEMBER,
                    None,
                    None,
                    types,
                    Some(&areas),
                    &NameCache::default(),
                )
                .expect("a member");
                assert_eq!(s.unheld_member.and_then(|m| m.zone).as_deref(), name);
            }
        }
    }

    #[test]
    fn an_out_of_range_member_reads_the_record_and_divides_its_rage() {
        let m = GroupMemberEntry {
            name: "Brisca".into(),
            guid: 0x1234,
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        };
        let record = PartyMemberStatsInfo {
            status: Some(member_status::ONLINE.into()),
            cur_hp: Some(2400),
            max_hp: Some(3000),
            level: Some(41),
            power_type: Some(1), // POWER_RAGE
            cur_power: Some(570),
            max_power: Some(1000),
            ..PartyMemberStatsInfo::default()
        };
        let s = member_unit_state(&m, Some(&record), None, None, None, Default::default());
        assert_eq!(
            (s.health, s.max_health),
            (2400, 3000),
            "the bars keep their numbers"
        );
        assert_eq!(s.level, 41);
        assert_eq!(
            (s.power_type, s.power, s.max_power),
            (1, 57, 100),
            "rage reads 57/100, not 570/1000 — `UnitMana`'s record leg divides too"
        );
        assert!(s.exists && s.is_player && s.is_connected);

        // No record at all (a real roster always seats one): an existing player with empty bars.
        let bare = member_unit_state(&m, None, None, None, None, Default::default());
        assert_eq!((bare.health, bare.max_health, bare.power), (0, 0, 0));
        assert!(bare.exists);
    }

    /// vmangos re-sends a member's status on join, login and the AFK, DND, PvP, FFA and ghost
    /// toggles, never on a death, so the roster byte can say alive while the record says dead.
    #[test]
    fn an_out_of_range_members_dead_and_ghost_come_off_the_record() {
        let m = GroupMemberEntry {
            name: "Brisca".into(),
            guid: 0x1234,
            // The stale roster echo: online, alive.
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        };
        let dead = PartyMemberStatsInfo {
            status: Some((member_status::ONLINE | member_status::DEAD).into()),
            ..PartyMemberStatsInfo::default()
        };
        let s = member_unit_state(&m, Some(&dead), None, None, None, Default::default());
        assert!(
            s.dead,
            "the record says dead even though the roster echo does not"
        );
        assert!(!s.ghost);

        let ghost = PartyMemberStatsInfo {
            status: Some((member_status::ONLINE | member_status::GHOST).into()),
            ..PartyMemberStatsInfo::default()
        };
        let s = member_unit_state(&m, Some(&ghost), None, None, None, Default::default());
        assert!(s.ghost);
        assert!(!s.dead, "a released ghost is not `dead` — only a ghost");

        // The roster byte is not read: a record without the bit reads alive whatever the list
        // said (`0x60f55b` tests the record's `+0x08` alone).
        let stale = GroupMemberEntry {
            status: member_status::ONLINE | member_status::DEAD,
            ..m.clone()
        };
        let s = member_unit_state(
            &stale,
            Some(&PartyMemberStatsInfo::placeholder(true)),
            None,
            None,
            None,
            Default::default(),
        );
        assert!(!s.dead);
    }

    /// Send member 1 alone as the party or raid roster with `status`, as a server's list does: the
    /// member's record, which [`party`] seated, takes its online bit from the list.
    fn seat(app: &mut App, group_type: u8, status: u8) {
        let mut group = app.world_mut().resource_mut::<GroupState>();
        group.apply_list(
            group_type,
            0,
            vec![GroupMemberEntry {
                name: "M1".into(),
                guid: member(1),
                status,
                flags: 0,
                roles: 0,
            }],
            ME,
            None,
            Some(ME),
        );
    }

    /// `UnitIsConnected` answers 1 for any unit the object manager holds, whatever the roster's
    /// status byte says; the record is not read.
    #[test]
    fn a_held_member_reads_connected_whatever_the_roster_status_says() {
        let mut app = app();
        party(&mut app, 1, false);
        stream(&mut app, member(1), &[]);
        frame(&mut app);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('party1')"),
            Some(1.0),
            "held, roster and record without the online bit"
        );

        seat(&mut app, GROUPTYPE_RAID, member_status::OFFLINE);
        frame(&mut app);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('raid1')"),
            Some(1.0),
            "the raid token reads the same view"
        );
    }

    /// The reported shape: a member goes link-dead while still in view. The roster marks them
    /// offline and the reference keeps them connected until the object leaves, then reads the
    /// record's online bit.
    #[test]
    fn a_held_member_going_offline_reads_disconnected_only_once_the_object_leaves() {
        let mut app = app();
        party(&mut app, 1, true);
        let held = stream(&mut app, member(1), &[]);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), Some(1.0));

        seat(&mut app, 0, member_status::OFFLINE);
        frame(&mut app);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('party1')"),
            Some(1.0),
            "link-dead, still in view"
        );

        app.world_mut().despawn(held);
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .remove(&member(1));
        frame(&mut app);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('party1')"),
            None,
            "out of view, the record's clear online bit decides"
        );
    }

    /// With no object, the record's online bit (`+0x08 & 1`) is the answer: clear is nil.
    #[test]
    fn an_unheld_member_with_the_online_bit_clear_reads_nil() {
        let mut app = app();
        party(&mut app, 1, false);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), None);

        seat(&mut app, GROUPTYPE_RAID, member_status::OFFLINE);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('raid1')"), None);
    }

    /// Set, it is 1.
    #[test]
    fn an_unheld_member_with_the_online_bit_set_reads_connected() {
        let mut app = app();
        party(&mut app, 1, true);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), Some(1.0));

        seat(&mut app, GROUPTYPE_RAID, member_status::ONLINE);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('raid1')"), Some(1.0));
    }

    /// The answer is the record's bit, not the roster byte the list also carries: a stats packet's
    /// status moves the record alone, and `UnitIsConnected` reads the record, so the two can
    /// disagree between lists.
    #[test]
    fn an_unheld_members_connected_follows_the_record_when_only_a_stats_packet_moves_it() {
        let mut app = app();
        party(&mut app, 1, true);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), Some(1.0));

        let status = |app: &mut App, status: u8| {
            app.world_mut().resource_mut::<GroupState>().apply_stats(
                member(1),
                false,
                PartyMemberStatsInfo {
                    status: Some(status.into()),
                    ..Default::default()
                },
            );
            frame(app);
        };
        status(&mut app, member_status::OFFLINE);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('party1')"),
            None,
            "the record went offline, the roster byte still says online"
        );
        status(&mut app, member_status::ONLINE);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), Some(1.0));

        // The list writes the same bit, so the next one agrees with the byte it carries.
        seat(&mut app, 0, member_status::OFFLINE);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), None);
        status(&mut app, member_status::ONLINE);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('party1')"),
            Some(1.0),
            "the record online again, the roster byte still offline"
        );

        seat(&mut app, GROUPTYPE_RAID, member_status::ONLINE);
        frame(&mut app);
        status(&mut app, member_status::OFFLINE);
        assert_eq!(
            flag(&mut app, "UnitIsConnected('raid1')"),
            None,
            "the raid row"
        );
    }

    /// `SMSG_GROUP_LIST` as the server re-sends it: party members `1..` with their status byte,
    /// under `leader` and `loot`, and nothing else told to the client.
    fn resend(app: &mut App, statuses: &[u8], leader: u64, loot: Option<GroupLootInfo>) {
        let list = statuses
            .iter()
            .enumerate()
            .map(|(i, &status)| GroupMemberEntry {
                name: format!("M{}", i + 1),
                guid: member(i as u64 + 1),
                status,
                flags: 0,
                roles: 0,
            })
            .collect();
        app.world_mut()
            .resource_mut::<GroupState>()
            .apply_list(0, 0, list, leader, loot, Some(ME));
    }

    const ON: u8 = member_status::ONLINE;
    const OFF: u8 = member_status::OFFLINE;

    /// The stock party frame, loaded whole off the player's own chain: a member out of view logs
    /// off, and the server sends the list again with their status alone moved. The stock frame
    /// repaints on the event that list signals: `UnitFrameManaBar_Update` greys the bar for a
    /// member who is not connected, and `PartyMemberFrame_UpdatePet` hides their pet frame
    /// (`PartyMemberFrame.lua:73`).
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn the_stock_party_frame_greys_a_member_who_logs_off_out_of_view() {
        benilla_formats::wow_data_or_skip!();
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let failures = crate::ui_host::script::load_default_ui(&script);
        assert!(failures.is_empty(), "load failures: {failures:?}");
        let mut app = app_with(script);
        let bar = |app: &mut App| {
            app.world_mut()
                .non_send_resource::<UiScript>()
                .eval::<(f64, f64, f64)>("return PartyMemberFrame1ManaBar:GetStatusBarColor()")
                .unwrap()
        };

        party(&mut app, 1, true);
        frame(&mut app);
        assert_eq!(bar(&mut app), (0.0, 0.0, 1.0), "the mana colour");
        assert_eq!(
            flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"),
            Some(1.0)
        );

        // The list alone, as the server sends it: the member's record is not touched.
        resend(&mut app, &[OFF], ME, None);
        frame(&mut app);
        assert_eq!(flag(&mut app, "UnitIsConnected('party1')"), None);
        assert_eq!(bar(&mut app), (0.5, 0.5, 0.5), "the disconnected grey");
        assert_eq!(flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"), None);

        resend(&mut app, &[ON], ME, None);
        frame(&mut app);
        assert_eq!(bar(&mut app), (0.0, 0.0, 1.0), "back online");
        assert_eq!(
            flag(&mut app, "PartyMemberFrame1PetFrame:IsShown()"),
            Some(1.0)
        );
        let errors = app.world().non_send_resource::<UiScript>().errors();
        assert!(errors.is_empty(), "script errors: {errors:?}");
    }

    #[test]
    fn the_raid_roster_maps_the_wire_to_get_raid_roster_info() {
        let mut names = NameCache::default();
        // Our own name has no traits, as live: the login seeds it without them.
        names.insert_player(0x5E1F, "Me".into(), None);
        names.insert_player(0xA11CE, "Alice".into(), Some((1, 1, 1))); // Human WARRIOR
        names.insert_player(0xB0B, "Bob".into(), None); // no traits yet

        let member = |guid: u64, name: &str, status: u8, flags: u8| GroupMemberEntry {
            name: name.into(),
            guid,
            status,
            flags,
            roles: 0,
        };
        let mut group = GroupState {
            group_type: GROUPTYPE_RAID,
            own_flags: 0,
            leader: 0x5E1F,
            members: vec![
                // Alice: subgroup 2 (stored), an assistant, online and dead.
                member(
                    0xA11CE,
                    "Alice",
                    member_status::ONLINE | member_status::DEAD,
                    2 | GROUP_MEMBER_ASSISTANT,
                ),
                // Bob: subgroup 0, offline and dead, which must not set return 9.
                member(0xB0B, "Bob", member_status::DEAD, 0),
            ],
            ..Default::default()
        }
        .reseated();
        group.stats.insert(
            0xA11CE,
            PartyMemberStatsInfo {
                level: Some(58),
                zone: Some(1537),
                ..Default::default()
            },
        );
        let zone = |id: u32| (id == 1537).then(|| "Ironforge".to_string());
        let me = RaidSelf {
            guid: 0x5E1F,
            flags: 0,
            held: true,
            level: 60,
            area: Some(1537),
            dead: false,
            // Off our descriptor, the only source of it for us. 11 is Druid.
            class: Some(11),
        };

        let roster = raid_roster(&group, Some(&me), &names, &zone, &|_| None);
        assert_eq!(roster.len(), 3, "the player is spliced back in");

        // Rows 1 and 2 are the wire's in list order; row 3, us, is appended after them
        // (`0x6d8be5`, `0x6d900a`): leader (rank 2), subgroup stored 0, class off the descriptor.
        assert_eq!(roster[2].name, "Me");
        assert_eq!(roster[2].rank, 2);
        assert_eq!(
            roster[2].subgroup, 0,
            "stored 0-based; the BINDING adds one"
        );
        assert_eq!(roster[2].level, 60);
        assert_eq!(roster[2].class_file.as_deref(), Some("DRUID"));
        assert_eq!(roster[2].zone.as_deref(), Some("Ironforge"));
        assert!(roster[2].online && !roster[2].ninth);

        // Row 1: an assistant, online and dead, the pair the reference's cached arm tests.
        assert_eq!((roster[0].rank, roster[0].subgroup), (1, 2));
        assert_eq!(roster[0].level, 58);
        assert_eq!(roster[0].class_file.as_deref(), Some("WARRIOR"));
        assert!(roster[0].online && roster[0].ninth, "online AND dead");

        // Row 2: offline, so return 9 is nil though dead, and an unresolved class is nil.
        assert!(!roster[1].online, "offline");
        assert!(!roster[1].ninth, "0x4 without 0x1 is not the arm");
        assert_eq!(roster[1].class, None);
        assert_eq!(roster[1].zone, None, "no stats packet, no zone");

        // Held, the same member answers off the object: online, its level and death, our area.
        let offline = roster[1].guid;
        let held = move |guid: u64| (guid == offline).then_some((71, false));
        let roster = raid_roster(&group, Some(&me), &names, &zone, &held);
        assert!(roster[1].online && !roster[1].ninth);
        assert_eq!(roster[1].level, 71);
        assert_eq!(roster[1].zone.as_deref(), Some("Ironforge"), "our own area");

        // Each row's name is the cache's, with its realm (`0x57373f`), never the list's; an
        // uncached member's row is empty for the binding's miss arm (`0x57372b`).
        names.set_player_realm(0xB0B, "Lordaeron".into());
        group
            .members
            .push(member(0xC1A, "Cyra", member_status::ONLINE, 0));
        group.members[0].name = "Stale".into();
        let roster = raid_roster(&group, Some(&me), &names, &zone, &|_| None);
        let shown: Vec<&str> = roster.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(shown, ["Alice", "Bob-Lordaeron", "", "Me"]);

        // A party is not a raid: the list is empty, so `GetNumRaidMembers()` answers 0, while
        // `IsRaidLeader()` still answers 1.
        group.group_type = 0;
        assert!(raid_roster(&group, Some(&me), &names, &zone, &|_| None).is_empty());
    }

    #[test]
    fn a_raid_row_index_names_the_same_player_the_roster_array_does() {
        let mut group = GroupState {
            group_type: GROUPTYPE_RAID,
            ..Default::default()
        };
        let wire = |name: &str, guid: u64| GroupMemberEntry {
            name: name.into(),
            guid,
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        };
        group.members = vec![wire("Alice", 0xA11CE), wire("Bob", 0xB0B)];
        group.reseat_party();
        let me = Some(0x5E1Fu64);

        // The wire's rows in list order, then ours at the count (`0x6d8be5`, `0x6d900a`).
        assert_eq!(raid_row_guids(&group, me), vec![0xA11CE, 0xB0B, 0x5E1F]);
        assert_eq!(raid_guid_at(&group, me, 1), Some(0xA11CE));
        assert_eq!(raid_guid_at(&group, me, 3), Some(0x5E1F), "row 3 is us");
        assert_eq!(
            raid_guid_at(&group, None, 3),
            None,
            "no active player, no row of ours"
        );
        for miss in [0, 4, 500] {
            assert_eq!(
                raid_guid_at(&group, me, miss),
                None,
                "index {miss} names nobody"
            );
        }

        let mut names = NameCache::default();
        names.insert_player(0x5E1F, "Kel".into(), None);
        assert_eq!(
            raid_name_of(&group, me, &names, 0x5E1F).as_deref(),
            Some("Kel")
        );
        assert_eq!(
            raid_name_of(&group, me, &names, 0xA11CE).as_deref(),
            Some("Alice")
        );
        assert_eq!(raid_name_of(&group, me, &names, 0xDEAD), None);

        // Outside a raid all are empty, so a raid verb in a party sends nothing.
        group.group_type = 0;
        assert!(raid_row_guids(&group, me).is_empty());
        assert_eq!(raid_guid_at(&group, me, 1), None);
    }

    /// The 12340 party verbs' sends inside their calls, with the `World` lent: `InviteUnit` of our
    /// own name shows `ERR_INVITE_SELF` before the call returns and sends nothing (`0x6d4300`),
    /// `UninviteUnit` sends `CMSG_GROUP_UNINVITE_GUID` with the reason by name or token
    /// (`0x51a7a0`), and `PromoteToLeader` of a name naming nobody sends nothing (`0x573e10`).
    #[test]
    fn the_party_verbs_send_what_12340_sends_inside_their_calls() {
        let mut world = World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<NameCache>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        let me = world
            .spawn((
                Guid(ME),
                SelfPlayer,
                GlobalTransform::default(),
                player_object(),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(ME, me);
        world.insert_resource(index);
        {
            let mut names = world.resource_mut::<NameCache>();
            names.insert_player(ME, "Me".into(), None);
            names.insert_player(member(1), "Alice".into(), None);
            names.insert_player(member(2), "Bob".into(), None);
        }
        let list = ["Alice", "Bob"]
            .iter()
            .enumerate()
            .map(|(i, name)| GroupMemberEntry {
                name: (*name).into(),
                guid: member(i as u64 + 1),
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            })
            .collect();
        {
            let mut group = world.resource_mut::<GroupState>();
            group.apply_list(0, 0, list, ME, None, Some(ME));
            group.reseat_party();
        }
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"ERR_INVITE_SELF = "self" Lines = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("UI_ERROR_MESSAGE")
                   f:SetScript("OnEvent", function(_, _, text) Lines[#Lines + 1] = text end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        let shown_in_call = crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.eval::<i64>(
                "InviteUnit('me') local n = #Lines InviteUnit('Carol', 1)                  UninviteUnit('bob', 'afk') UninviteUnit('party1') PromoteToLeader('Bob')                  PromoteToLeader('Nobody') return n",
            )
            .unwrap()
        })
        .unwrap();
        assert_eq!(
            shown_in_call, 1,
            "our own name is refused inside the call (`0x5216f0`)"
        );
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let want = [
            ClientCommand::GroupInvite {
                name: "Carol".into(),
                flags: 2,
            },
            ClientCommand::GroupUninviteGuid {
                guid: member(2),
                reason: "afk".into(),
            },
            ClientCommand::GroupUninviteGuid {
                guid: member(1),
                reason: String::new(),
            },
            ClientCommand::GroupSetLeader { guid: member(2) },
        ]
        .map(|c| format!("{c:?}"));
        assert_eq!(sent, want);
        let shown = world
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Lines, '|')")
            .unwrap();
        assert_eq!(shown, "self");
    }

    /// `InviteUnit` flags the Grouping tutorial before anything else (`0x6d4308` push 0x11,
    /// `0x6d430c` -> `0x530450`, sent at `0x5304d3`), so `CMSG_TUTORIAL_FLAG` leads
    /// `CMSG_GROUP_INVITE` on the wire, and leads our own name's refusal too.
    #[test]
    fn invite_unit_sends_the_grouping_flag_ahead_of_its_invite() {
        let mut world = World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<NameCache>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        world.insert_resource(crate::frames::tutorial::Tutorials::banked_for_test());
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.spawn((Guid(ME), SelfPlayer));
        world
            .resource_mut::<NameCache>()
            .insert_player(ME, "Me".into(), None);
        let script = UiScript::new().unwrap();
        world.insert_non_send_resource(script);
        crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.run("InviteUnit('Carol')").unwrap()
        })
        .unwrap();
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let want = [
            ClientCommand::TutorialFlag {
                id: crate::frames::tutorial::id::GROUPING,
            },
            ClientCommand::GroupInvite {
                name: "Carol".into(),
                flags: 0,
            },
        ]
        .map(|c| format!("{c:?}"));
        assert_eq!(sent, want, "the flag's packet leads the invite's");

        // A fresh bank: our own name sends the flag inside the call, then refuses.
        world.insert_resource(crate::frames::tutorial::Tutorials::banked_for_test());
        crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.run("InviteUnit('me')").unwrap()
        })
        .unwrap();
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let want = [ClientCommand::TutorialFlag {
            id: crate::frames::tutorial::id::GROUPING,
        }]
        .map(|c| format!("{c:?}"));
        assert_eq!(sent, want);
        assert!(world
            .resource::<crate::frames::tutorial::Tutorials>()
            .is_flagged(crate::frames::tutorial::id::GROUPING));
    }

    /// A player's object, as the object manager holds it.
    fn player_object() -> ObjectStore {
        ObjectStore(
            benilla_protocol::messages::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_TYPE,
                0x19,
            )])
            .into_created(benilla_protocol::messages::ObjectType::Player),
        )
    }

    /// `0x520190` for the group verbs: every unit token, a name's start unless the exact flag is
    /// set, the group alone; and the assignment verbs' three lines on a miss (`0x52e30f`).
    #[test]
    fn the_group_verbs_resolve_their_player_as_the_resolver_does() {
        const ALICE: u64 = 0xA1;
        const BOBBY: u64 = 0xB2;
        const CAROL: u64 = 0xCA401;
        const HOGGER: u64 = 0xF130_0000_6400_0001;
        let mut world = World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<NameCache>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        // Alice is held and in the party; Bobby is a member out of view; Carol and the creature
        // Hogger are held and outside it.
        let creature = ObjectStore(
            benilla_protocol::messages::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_OBJECT_ENTRY, 100),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        );
        let mut index = GuidIndex::default();
        for (guid, x, store) in [
            (ME, 0.0, player_object()),
            (ALICE, 10.0, player_object()),
            (CAROL, 5.0, player_object()),
            (HOGGER, 8.0, creature),
        ] {
            let mut unit = world.spawn((Guid(guid), GlobalTransform::from_xyz(x, 0.0, 0.0), store));
            if guid == ME {
                unit.insert(SelfPlayer);
            }
            index.0.insert(guid, unit.id());
        }
        world.insert_resource(index);
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        {
            let mut names = world.resource_mut::<NameCache>();
            for (guid, name) in [
                (ME, "Me"),
                (ALICE, "Alice"),
                (BOBBY, "Bobby"),
                (CAROL, "Carol"),
            ] {
                names.insert_player(guid, name.into(), None);
            }
            names.insert_creature(
                100,
                Some(crate::units::names::CreatureRecord {
                    name: "Hogger".into(),
                    ..Default::default()
                }),
            );
        }
        let list = [(ALICE, "Alice"), (BOBBY, "Bobby")]
            .map(|(guid, name)| GroupMemberEntry {
                name: name.into(),
                guid,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            })
            .to_vec();
        {
            let mut group = world.resource_mut::<GroupState>();
            group.apply_list(0, 0, list, ME, None, Some(ME));
            group.reseat_party();
        }
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"ERR_TARGET_NOT_IN_GROUP_S = "%s is not in your party."
                   ERR_MEETING_STONE_TARGET_NOT_IN_PARTY = "outsider"
                   ERR_GENERIC_NO_TARGET = "no target" ERR_UNIT_NOT_FOUND = "unknown"
                   Lines = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("UI_ERROR_MESSAGE")
                   f:SetScript("OnEvent", function(_, _, text) Lines[#Lines + 1] = text end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        let run = |world: &mut World, code: &str| {
            crate::ui_host::script::safe_world::lend(world, |s| {
                s.run(code).unwrap();
                s.eval::<String>("local l = table.concat(Lines, '|') Lines = {} return l")
                    .unwrap()
            })
            .unwrap()
        };
        let sent = || rx.try_iter().map(|c| format!("{c:?}")).collect::<Vec<_>>();
        let leader = |guid| format!("{:?}", ClientCommand::GroupSetLeader { guid });
        let assistant =
            |guid, grant| format!("{:?}", ClientCommand::GroupAssistantLeader { guid, grant });
        let assign = |assignment, set, guid| {
            format!(
                "{:?}",
                ClientCommand::PartyAssignment {
                    assignment,
                    set,
                    guid
                }
            )
        };

        // A name's start, in any case; with the exact flag the whole name.
        run(
            &mut world,
            "PromoteToLeader('bob') PromoteToLeader('bob', 1) PromoteToLeader('BOBBY', 1) \
             PromoteToAssistant('al') PromoteToAssistant('al', true) \
             DemoteAssistant('BOB') DemoteAssistant('bob', 1) \
             SetPartyAssignment('MAINTANK', 'bob') ClearPartyAssignment('MAINASSIST', 'al')",
        );
        assert_eq!(
            sent(),
            [
                leader(BOBBY),
                leader(BOBBY),
                assistant(ALICE, true),
                assistant(BOBBY, false),
                assign(0, true, BOBBY),
                assign(1, false, ALICE),
            ]
        );
        assert_eq!(
            run(&mut world, "SetPartyAssignment('MAINTANK', 'bob', 1)"),
            "unknown"
        );
        assert_eq!(sent(), Vec::<String>::new());

        // A token for each verb, the exact flag on or off.
        world.resource_mut::<Selection>().guid = Some(ALICE);
        let lines = run(
            &mut world,
            "PromoteToLeader('party2') PromoteToAssistant('target', 1) DemoteAssistant('party1') \
             SetPartyAssignment('MAINASSIST', 'party2', 1) ClearPartyAssignment('MAINTANK', 'target') \
             assert(GetPartyAssignment('MAINTANK', 'party1') == nil)",
        );
        assert_eq!(lines, "");
        assert_eq!(
            sent(),
            [
                leader(BOBBY),
                assistant(ALICE, true),
                assistant(ALICE, false),
                assign(1, true, BOBBY),
                assign(0, false, ALICE),
            ]
        );
        let lines = run(
            &mut world,
            "assert(select('#', GetPartyAssignment('MAINTANK', 'bob')) == 1) \
             assert(select('#', GetPartyAssignment('MAINTANK', 'bob', 1)) == 0)",
        );
        assert_eq!(lines, "");
        // 0x51, a chat line naming what was asked (`0x52ca92`).
        let chat = |world: &World| {
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines()
                .to_vec()
        };
        assert_eq!(chat(&world), ["bob is not in your party."]);

        // An outsider: every verb misses, the assignment verbs saying the unit is not in the party.
        world.resource_mut::<Selection>().guid = Some(CAROL);
        let lines = run(
            &mut world,
            "PromoteToLeader('target') PromoteToAssistant('Carol') DemoteAssistant('') \
             PromoteToLeader('car') \
             SetPartyAssignment('MAINTANK', 'target') ClearPartyAssignment('MAINTANK', '') \
             SetPartyAssignment('MAINTANK', 'car') SetPartyAssignment('MAINTANK', 'hog') \
             SetPartyAssignment('MAINTANK', 'hog', 1) \
             assert(GetPartyAssignment('MAINTANK', 'target') == nil)",
        );
        assert_eq!(lines, "outsider|outsider|outsider|outsider|unknown");
        assert_eq!(chat(&world)[1..], ["target is not in your party."]);
        world.resource_mut::<Selection>().guid = None;
        let lines = run(
            &mut world,
            "PromoteToLeader('') PromoteToLeader('target') \
             SetPartyAssignment('MAINTANK', 'target') ClearPartyAssignment('MAINTANK', '') \
             SetPartyAssignment('MAINTANK', 'nobody')",
        );
        assert_eq!(lines, "no target|no target|unknown");
        assert_eq!(sent(), Vec::<String>::new());
        // A non-string name raises each verb's usage.
        run(
            &mut world,
            "assert(not pcall(PromoteToAssistant)) assert(not pcall(DemoteAssistant, {}))",
        );
    }

    /// `0x52dc20` and `0x52de60` inside their calls, leading a party: master loot resolves its
    /// looter through the group-only resolver (`0x520190`, filter mode 5) and refuses a miss with
    /// 0x51 and the name (`0x52ddd5`); every send carries the stored threshold (`0x52de1d`) or the
    /// stored method and looter (`0x52defa`); without our object nothing goes out (`0x52de19`,
    /// `0x52def1`) and no looter resolves (`0x5201b9`).
    #[test]
    fn the_loot_setters_resolve_the_looter_in_the_group_and_send_the_stored_cells() {
        let mut world = World::new();
        world.init_resource::<GroupState>();
        world.init_resource::<NameCache>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        let me = world
            .spawn((
                Guid(ME),
                SelfPlayer,
                GlobalTransform::default(),
                player_object(),
            ))
            .id();
        // Alice is held 10 yd off; Bob is out of view; Carol is held and outside the group.
        let alice = world
            .spawn((
                Guid(member(1)),
                GlobalTransform::from_xyz(10.0, 0.0, 0.0),
                player_object(),
            ))
            .id();
        let carol = world
            .spawn((
                Guid(0xCA401),
                GlobalTransform::from_xyz(5.0, 0.0, 0.0),
                player_object(),
            ))
            .id();
        let mut index = GuidIndex::default();
        index.0.insert(ME, me);
        index.0.insert(member(1), alice);
        index.0.insert(0xCA401, carol);
        world.insert_resource(index);
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        {
            let mut names = world.resource_mut::<NameCache>();
            names.insert_player(ME, "Me".into(), None);
            names.insert_player(member(1), "Alice".into(), None);
            names.insert_player(member(2), "Bob".into(), None);
            names.insert_player(0xCA401, "Carol".into(), None);
        }
        let list = ["Alice", "Bob"]
            .iter()
            .enumerate()
            .map(|(i, name)| GroupMemberEntry {
                name: (*name).into(),
                guid: member(i as u64 + 1),
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            })
            .collect();
        {
            let mut group = world.resource_mut::<GroupState>();
            group.apply_list(0, 0, list, ME, None, Some(ME));
            group.reseat_party();
        }
        let mut script = UiScript::new().unwrap();
        script
            .run(r#"ERR_TARGET_NOT_IN_GROUP_S = "%s is not in your party.""#)
            .unwrap();
        script.set_unit_guids(&benilla_ui::script::UnitGuids {
            player: ME,
            party: [member(1), member(2), 0, 0],
            ..Default::default()
        });
        world.insert_non_send_resource(script);
        let run = |world: &mut World, code: &str| {
            crate::ui_host::script::safe_world::lend(world, |s| s.run(code).unwrap()).unwrap();
        };
        run(
            &mut world,
            "SetLootMethod('master', 'party2') SetLootMethod('master', 'al') \
             SetLootMethod('master', 'Me') SetLootMethod('master', 'Bo', 1) \
             SetLootMethod('master', 'Carol') SetLootMethod('group') SetLootThreshold(4)",
        );
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let loot = |method, master| ClientCommand::LootMethod {
            method,
            master,
            threshold: 2,
        };
        let want = [
            // A token's unheld member (`0x52025d`), a held member by prefix, ourselves.
            loot(2, member(2)),
            loot(2, member(1)),
            loot(2, ME),
            loot(3, 0),
            // No list stored the loot yet: the reset's cells (`0x52d8a0`).
            ClientCommand::LootMethod {
                method: 3,
                master: 0,
                threshold: 4,
            },
        ]
        .map(|c| format!("{c:?}"));
        assert_eq!(sent, want);
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines(),
            ["Bo is not in your party.", "Carol is not in your party."],
            "the exact flag refuses a prefix, an outsider is no member"
        );
        // Our object gone: nothing sent, and the looter resolves to no one.
        world.entity_mut(me).remove::<ObjectStore>();
        run(
            &mut world,
            "SetLootMethod('group') SetLootThreshold(3) SetLootMethod('master', 'Alice')",
        );
        assert_eq!(rx.try_iter().count(), 0);
        assert_eq!(
            world
                .resource::<crate::frames::chat::ChatLog>()
                .pending_lines()[2..],
            ["Alice is not in your party."]
        );
        // In a raid, filter mode 6 also keeps the raid rows (`0x52dd94`, `0x52035d`): DBM's
        // `"raid"..index` token and an unheld row's name both name that row.
        world.entity_mut(me).insert(player_object());
        world
            .resource_mut::<NameCache>()
            .insert_player(member(3), "Dave".into(), None);
        let raid_list = [("Alice", 0), ("Bob", 0), ("Dave", 1)]
            .iter()
            .enumerate()
            .map(|(i, (name, flags))| GroupMemberEntry {
                name: (*name).into(),
                guid: member(i as u64 + 1),
                status: member_status::ONLINE,
                flags: *flags,
                roles: 0,
            })
            .collect();
        {
            let mut group = world.resource_mut::<GroupState>();
            group.apply_list(1, 0, raid_list, ME, None, Some(ME));
            group.reseat_party();
        }
        world
            .non_send_resource_mut::<UiScript>()
            .set_unit_guids(&benilla_ui::script::UnitGuids {
                player: ME,
                party: [member(1), member(2), 0, 0],
                raid: vec![ME, member(1), member(2), member(3)],
                ..Default::default()
            });
        run(
            &mut world,
            "SetLootMethod('master', 'raid4') SetLootMethod('master', 'Dav')",
        );
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(
            sent,
            [loot(2, member(3)), loot(2, member(3))].map(|c| format!("{c:?}"))
        );
    }

    /// `0x574aee` -> `0x60c1c0` -> `0x574afe`: the mark resolves its token with the general
    /// resolver at the call, so a token naming no unit (`"target"` with nothing targeted, `""`)
    /// returns before the clear, the send and the event, grouped or solo, and `"focus"` on a held
    /// member marks it: grouped, the request alone (`0x574c7e`).
    #[test]
    fn a_mark_resolves_its_token_at_the_call_and_a_token_naming_no_unit_does_nothing() {
        let mut world = World::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<GroupState>();
        world.init_resource::<crate::target::Selection>();
        world.init_resource::<NameCache>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        world.spawn((Guid(ME), SelfPlayer));
        let marked = member(1);
        let board = |grouped: bool| {
            let mut state = GroupState::default();
            if grouped {
                let seat = GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: marked,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                };
                state.apply_list(0, 0, vec![seat], ME, None, Some(ME));
                state.reseat_party();
                assert!(state.in_party());
            }
            state.raid_targets[0] = marked;
            state
        };
        world.insert_non_send_resource(UiScript::new().unwrap());
        for (grouped, index) in [(false, 1), (true, 1), (false, 0), (true, 0)] {
            world.insert_resource(board(grouped));
            crate::ui_host::script::safe_world::lend(&mut world, |s| {
                s.run(&format!(
                    r#"SetRaidTarget("target", {index}) SetRaidTarget("", {index})"#
                ))
                .unwrap()
            })
            .unwrap();
            assert!(rx.try_iter().next().is_none(), "nothing sent");
            assert_eq!(world.resource::<GroupState>().raid_targets[0], marked);
            assert!(world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .is_empty());
        }
        world
            .non_send_resource_mut::<UiScript>()
            .set_focus_guid(marked);
        crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.run(r#"SetRaidTarget("focus", 8)"#).unwrap()
        })
        .unwrap();
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let want = format!(
            "{:?}",
            ClientCommand::SetRaidTarget {
                icon: 7,
                guid: marked
            }
        );
        assert_eq!(sent, [want], "the focus is marked by its guid");
    }

    /// Our raid row is stored by guid at list time (`0x6d9002`) and the count moves only at a
    /// rebuild or a clear, so through a worldport, our object gone, `GetNumRaidMembers` still
    /// counts us, row 1 is still ours with no unit read (level 0, offline: `0x573690`), and an
    /// index verb still names the row after ours.
    #[test]
    fn our_raid_row_stands_while_our_object_is_gone() {
        let mut world = World::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<GroupState>();
        world.init_resource::<Selection>();
        world.init_resource::<NameCache>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::chat::ChatLog>();
        // Logged in, but no player entity: the loading screen after `SMSG_NEW_WORLD`.
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world
            .resource_mut::<NameCache>()
            .insert_player(ME, "Me".into(), None);
        let list = ["Alice", "Bob"]
            .iter()
            .enumerate()
            .map(|(i, name)| GroupMemberEntry {
                name: (*name).into(),
                guid: member(i as u64 + 1),
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            })
            .collect();
        world
            .resource_mut::<GroupState>()
            .apply_list(GROUPTYPE_RAID, 0, list, ME, None, Some(ME));
        world.insert_non_send_resource(UiScript::new().unwrap());
        let read = crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.eval::<String>(
                r#"PLAYER_OFFLINE = "Offline"
                   local name, rank, sub, level, _, _, zone, online = GetRaidRosterInfo(3)
                   SetRaidSubgroup(2, 3)
                   return table.concat({GetNumRaidMembers(), name, rank, sub, level,
                       tostring(zone), tostring(online)}, "|")"#,
            )
            .unwrap()
        })
        .unwrap();
        assert_eq!(
            read, "3|Me|2|1|0|Offline|nil",
            "us, the leader, unheld, the last row"
        );
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        let want = format!(
            "{:?}",
            ClientCommand::GroupChangeSubGroup {
                name: "Bob".into(),
                group: 2
            }
        );
        assert_eq!(
            sent,
            [want],
            "row 2 is the second listed member, ours the last"
        );
    }

    /// 12340's leave-world (`0x528c30`) clears no group cell: the party's (`0x528d32` ->
    /// `0x52d1e0`) only declines, so a grouped logout reads the group at `PLAYER_LEAVING_WORLD`
    /// and `PLAYER_LOGOUT`, our raid row on the guid the rebuild stored (`0x6d9002`); the cells
    /// reset at the next world entry's game init (`0x52d0e0`, `[0xacc6c4]` -1 at `0x52d13e`;
    /// `0x5756c0`, `[0xbeb608]` at `0x57573f`), so another character logs in solo.
    #[test]
    fn a_grouped_logout_reads_the_group_until_the_next_game_init() {
        use crate::game_destroy::tests::{hermetic, in_world, ME};
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (tmp, _home) = hermetic("grouped");
        let (mut app, _rx) = in_world();
        let world = app.world_mut();
        {
            let mut names = world.resource_mut::<NameCache>();
            names.insert_player(ME, "Me".into(), None);
            names.insert_player(member(1), "Alice".into(), None);
        }
        let list = vec![GroupMemberEntry {
            name: "Alice".into(),
            guid: member(1),
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        }];
        world
            .resource_mut::<GroupState>()
            .apply_list(GROUPTYPE_RAID, 0, list, ME, None, Some(ME));
        // A CVar carries what the listeners read past the VM's end.
        crate::ui_host::script::live::with_live_world(world, |s| {
            s.run(
                r#"RegisterCVar("groupSeen", "")
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("PLAYER_LEAVING_WORLD")
                   f:RegisterEvent("PLAYER_LOGOUT")
                   f:SetScript("OnEvent", function(_, e)
                       SetCVar("groupSeen", GetCVar("groupSeen") .. e .. ":" .. GetNumPartyMembers()
                           .. "," .. GetNumRaidMembers() .. "," .. tostring((GetRaidRosterInfo(2)))
                           .. "," .. GetLootMethod() .. "," .. GetPartyLeaderIndex() .. " ")
                   end)"#,
            )
        })
        .expect("a VM")
        .unwrap();
        // The logout's destroy, our player's guid among what it clears.
        crate::net::handlers::dispatch(world, vec![benilla_protocol::SessionEvent::LoggedOut]);
        assert_eq!(world.resource::<benilla_session::net::SelfGuid>().0, None);
        assert_eq!(
            world
                .resource::<crate::runtime::cvars::Cvars>()
                .get("groupSeen"),
            Some("PLAYER_LEAVING_WORLD:1,2,Me,group,0 PLAYER_LOGOUT:1,2,Me,group,0 ")
        );
        // The next world entry, this character or another, runs the game init ahead of the UI
        // init and the login.
        crate::game_start::initialize_game_ui(world);
        let group = world.resource::<GroupState>();
        assert!(!group.in_group && group.members.is_empty() && group.party.is_empty());
        assert_eq!(
            (group.raid_self, group.leader, group.leader_index),
            (None, 0, 0)
        );
        assert_eq!(
            group.loot, None,
            "group loot at 2, the init's cells (`0x52d178`)"
        );

        // Logging in grouped: the login's `SMSG_GROUP_LIST`, behind `Connected`, keeps the group.
        crate::net::handlers::dispatch(
            world,
            vec![
                benilla_protocol::SessionEvent::Connected {
                    self_guid: ME,
                    name: "Me".into(),
                    billing_time_rested: 0,
                    expansion: 2,
                    tutorial_flags: None,
                    addon_info: None,
                },
                benilla_protocol::SessionEvent::GroupList {
                    group_type: 0,
                    own_flags: 0,
                    own_assignments: 0,
                    own_roles: 0,
                    members: vec![GroupMemberEntry {
                        name: "Alice".into(),
                        guid: member(1),
                        status: member_status::ONLINE,
                        flags: 0,
                        roles: 0,
                    }],
                    leader: ME,
                    loot: None,
                    difficulties: None,
                    lfg_restricted: false,
                    lfg_status: 0,
                    lfg_slot: 0,
                    battleground: false,
                    group_guid: 0,
                    counter: 1,
                },
            ],
        );
        crate::ui_host::script::live::UiEvents::run_steps(world);
        world.run_schedule(OnEnter(benilla_session::char_select::ClientState::InWorld));
        let group = world.resource::<GroupState>();
        assert!(group.in_group, "login-burst group list survives entry");
        assert_eq!(group.party.len(), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The world leave's party part (`0x528d32` -> `0x52d1e0` -> `0x6d44d0`): `CMSG_GROUP_DECLINE` with our object held, pending invite or not; none without it; the group stays.
    #[test]
    fn the_leave_world_sweep_declines_with_our_object_held() {
        for held in [true, false] {
            let mut world = World::new();
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            world.init_resource::<crate::frames::lifecycle::LeavingWorldArmed>();
            world.init_resource::<Messages<crate::frames::lifecycle::WorldLeaveSweepMessage>>();
            world
                .resource_mut::<crate::frames::lifecycle::LeavingWorldArmed>()
                .arm();
            if held {
                world.spawn((SelfPlayer, Guid(ME)));
            }
            assert!(crate::frames::lifecycle::run_leave_world_sweep(&mut world));
            // The trade part's cancels (`0x528d05`) go out ahead of the party's.
            let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
            let mut want = vec![format!("{:?}", ClientCommand::CancelTrade); 2];
            if held {
                want.push(format!("{:?}", ClientCommand::GroupDecline));
            }
            assert_eq!(sent, want, "held: {held}");
        }
    }
}
