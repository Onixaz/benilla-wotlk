//! Group session state: the `SMSG_GROUP_LIST` mirror and the party system lines. vmangos sends no
//! text for party events, so, as the reference does through its error display, each opcode composes
//! its own line and `SMSG_GROUP_LIST` composes joins and leaves from what the list finds held: the
//! party slots and the raid roster.

use std::collections::HashMap;

use benilla_protocol::messages::{
    party_operation, party_result, patch_auras, GroupLootInfo, GroupMemberEntry,
    PartyMemberStatsInfo,
};
use benilla_ui::frames::action::errors::{FillArg, UiError};
use bevy::prelude::*;

use crate::ui_host::script::UiFeed;

pub(crate) mod difficulty;
mod feed;
pub(crate) mod live;
pub(crate) use feed::{
    member_assignments, overlay_roles, run_request, unheld_arena_opponent_state,
    unheld_arena_pet_state, unheld_group_state, unheld_pet_state,
};
pub(crate) mod net;
mod pets;
mod records;
#[cfg(test)]
#[cfg(test)]
pub(crate) use feed::PARTY_PET_TOKENS;
#[cfg(test)]
pub(crate) use feed::RAID_ROW_BUILDS;
pub(crate) use feed::{
    raid_row_guid, raid_row_guids, synthetic_raid, synthetic_roster, GROUPTYPE_RAID,
    GROUP_MEMBER_SUBGROUP,
};

pub(crate) struct UiPartyPlugin;

impl Plugin for UiPartyPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        // A UI-only harness has no sound stack; the list handler queues the join chime.
        app.init_resource::<GroupState>()
            // The leave paths owe `CANCEL_SUMMON`, which the summon feed fires.
            .init_resource::<crate::windows::summon::SummonState>()
            .add_systems(Update, difficulty::feed_instance_difficulty.in_set(UiFeed));
    }
}

/// The party's leave-world in the sweep (`0x528d32` -> `0x52d1e0`): with our object held, a
/// decline goes out (`0x6d44d0`), whether or not an invite is pending; the group stays.
pub(crate) fn decline_at_leave_world(held: bool, net: Option<&benilla_session::net::NetCommands>) {
    if let Some(net) = net.filter(|_| held) {
        let _ = net
            .0
            .send(benilla_session::net::ClientCommand::GroupDecline);
    }
}

/// The ready check's 30 s client timer, armed for the initiator as `READY_CHECK` fires
/// (`0x57486b`) and run by the event timers ([`crate::game_loop::run_timers`]): its callback
/// (`0x573670`) runs the time check (`0x573390`), which closes the check with its line and its
/// finish send.
pub(crate) fn ready_check_timer(world: &mut World) {
    crate::ui_host::script::safe_world::lend(world, |s| s.ready_check_tick());
}

/// One name callback a missed lookup registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameWait {
    /// A party slot's (`0x52c3c0`), never cancelled (`0x52d667`): queues `PARTY_MEMBERS_CHANGED`.
    Party,
    /// A raid row's (`0x572d60`): counts the rebuild's pending names down; only the next rebuild
    /// cancels it (`0x574f7a`), and only while a count is pending.
    Raid,
    /// The master looter's (`0x52bbc0`, registered at `0x52be2f`): shows `ERR_NEW_LOOT_MASTER_S`.
    Master,
    /// A ready check initiator's (`0x574d00`), one per start: raises `READY_CHECK` through
    /// `0x5747d0`, unguarded.
    ReadyCheck,
    /// A roster arrival's or departure's line (`0x572d90`, `0x572490`), with its key.
    Line(&'static str),
}

/// The group session mirror: `SMSG_GROUP_LIST` as sent plus its side state, kept through logout
/// and reset at the next world entry's game init (`0x52d0e0`, `0x5756c0`).
#[derive(Resource, Default)]
pub struct GroupState {
    /// True from any `SMSG_GROUP_LIST` naming a leader until the all-zero "you left" list.
    pub in_group: bool,
    /// 0 party, 1 raid (vmangos `GroupType`, `Group/Group.h:116-120`).
    pub group_type: u8,
    /// Our folded roster flags, including subgroup and assistant rank (`0x5752dc`, `0x57531c`).
    pub own_flags: u8,
    /// Our party assignment byte (`0xbd1988`), independent of our raid row.
    pub own_assignments: u8,
    /// Our LFG role bits, the list header's (`0x6d8870`), as [`GroupMemberEntry::roles`].
    pub own_roles: u8,
    /// The other members in wire order; the list never contains the recipient.
    pub members: Vec<GroupMemberEntry>,
    /// The rebuild's pending name count (`[0xbeb618]`): each raid answer counts it down and the one
    /// that finds it zero or empties it signals (`0x572d60`); the roster clear leaves it.
    pub raid_names_pending: u32,
    /// The battleground bit of the list the roster was last rebuilt from (`[0xace788]`), `None`
    /// for game init's 0xff (`0x57575d`); the rebuild walks the old rows for departures only when
    /// it matches the list's (`0x575113`-`0x57511e`), then stores the list's (`0x5751df`).
    pub roster_battleground: Option<bool>,
    /// The four party slots (`0x52d410` seats them in list order): our own subgroup's members.
    /// The party clear-all empties them and keeps the raid roster (`0x52d6e0`).
    pub party: Vec<GroupMemberEntry>,
    /// The party leader (`[0xbd1968]`), set by the list's leader setter (`0x52bc80`) and zeroed by
    /// the clear-all (`0x52d834`).
    pub leader: u64,
    /// `GetPartyLeaderIndex`'s answer, the stored index plus one (`[0xacc6c4]`, `0x52c274`): game
    /// init's -1 reads 0 (`0x52d13e`), the clear-all's 0 reads 1 (`0x52d840`), and the leader
    /// setter writes -1 or the leader's slot only when the leader moves (`0x52bca9`, `0x52bcf3`).
    pub leader_index: u32,
    /// The raid roster's rank-2 row, written by the rebuild off the party leader (`0x574f10`).
    pub raid_leader: u64,
    /// Our raid row's guid, the rebuild's last row, stored off the active player at list time
    /// (`0x6d9002`, `0x6d900a`): it stands until the roster clear or the next game init, so a
    /// logout's `PLAYER_LEAVING_WORLD` still reads it after the active player is gone.
    pub raid_self: Option<u64>,
    /// The opt-out flag (`[0xbd19a0]`), set by `SetOptOutOfLoot` and the loot reset (`0x52cb40`).
    pub opt_out_of_loot: bool,
    /// The loot tail, present whenever the list has members.
    pub loot: Option<GroupLootInfo>,
    /// The inviter's name while the invite popup is up.
    pub pending_invite: Option<String>,
    /// Each member's record by guid, seated at 1/1, patched by `SMSG_PARTY_MEMBER_STATS`, and given
    /// its online bit again by each `SMSG_GROUP_LIST` that lists the member.
    pub stats: HashMap<u64, PartyMemberStatsInfo>,
    /// The marked guid per raid-target icon 0-7 (star to skull), 0 when unset.
    pub raid_targets: [u64; 8],
    /// `/partytest` sandbox: the drain applies group intents to this mirror; a real list clears it.
    pub test: bool,
    /// Our raid lockouts, the character's rather than the group's: leaving the group keeps them.
    pub saved_instances: Vec<benilla_protocol::messages::RaidInstanceEntry>,
    /// The player's own instance difficulties: the character's, kept across groups.
    pub player_difficulty: difficulty::PlayerDifficulty,
    /// The group's difficulties from its last list with members.
    pub difficulties: benilla_protocol::messages::GroupDifficulties,
    /// The list's LFG-restricted bit `[0xbd19a8]`, `HasLFGRestrictions`.
    pub lfg_restricted: bool,
    /// The list's dungeon finder slot `[0xbd19a4]`, which `IsPartyLFG` and the finder read.
    pub lfg_slot: u32,
    /// The list's dungeon finder status byte `[0xbd1989]`; `0x2` the dungeon finished.
    pub lfg_flags: u8,
    /// The party's and the raid's real member counts: the group outside a battleground
    /// (`0x52bd60`, `0x572530`), kept across groups like the difficulties.
    pub real_party_members: u32,
    pub real_raid_members: u32,
    /// The real group's leader, beside its counts (`0x52bd60`, `0x572530`); cleared only at game
    /// init (`0x52d0e0`).
    pub real_leader: u64,
    /// The last list taken per group kind, the real group's and the battleground's
    /// (`0x6d8991`, `0x6d891e`): its group, counter and arrival, which a stale list repeats.
    pub list_stamps: [Option<ListStamp>; 2],
    /// Unix seconds until the next dynamic raid difficulty switch is allowed (`[0xbd1984]`).
    pub difficulty_cooldown_until: Option<i64>,
}

impl GroupState {
    /// Whole seconds left on `[0xbd1984]` against `now_unix`, `None` when clear.
    pub(crate) fn difficulty_cooldown_remaining_at(&self, now_unix: i64) -> Option<u32> {
        let until = self.difficulty_cooldown_until?;
        let rem = until.saturating_sub(now_unix);
        (rem > 0).then_some(rem as u32)
    }
}

/// One list's identity and arrival, in [`Time<Real>`] seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListStamp {
    pub group: u64,
    pub counter: u32,
    pub at: f64,
}

/// What one `SMSG_GROUP_LIST` shows: the member loop's joins, the party lines after the signals, the
/// raid roster's, whether it plays
/// `igPlayerInviteAccept` (the join's only sound, since `ERR_JOINED_GROUP_S`'s row has none) and
/// which roster step ran.
#[derive(Debug, Default, PartialEq)]
pub struct ListOutcome {
    /// The member loop's lines for a slot new to a party we held (`0x6d8c64`).
    pub joined: Vec<UiError>,
    /// The new-group line and the leaves, after the list's signals (`0x6d8e08`, `0x6d8e87`).
    pub lines: Vec<UiError>,
    pub raid_lines: Vec<UiError>,
    pub invite_accept: bool,
    pub roster: RosterStep,
}

/// The raid roster's step in a list (`0x6d9072`, `0x6d908c`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum RosterStep {
    /// A party list that seats slots onto no roster: neither ran.
    #[default]
    None,
    /// The rebuild (`0x574f10`), which signals `RAID_ROSTER_UPDATE` when no name is pending.
    Rebuilt { signals: bool },
    /// The clear (`0x572f90`), which signals `RAID_ROSTER_UPDATE` for a roster it dropped.
    Cleared { dropped: bool },
}

impl GroupState {
    /// Whether a list repeats the last one of its kind (`0x6d8907`-`0x6d8958`): the same nonzero
    /// group with a counter not above the stored one, within 60 seconds of it. Such a list is
    /// skipped whole; any other list with a group and a counter is stored as the last.
    pub fn list_is_stale(
        &mut self,
        battleground: bool,
        group: u64,
        counter: u32,
        now: f64,
    ) -> bool {
        if group == 0 || counter == 0 {
            return false;
        }
        let stamp = &mut self.list_stamps[usize::from(battleground)];
        if let Some(last) = stamp {
            if last.group == group && last.counter >= counter && now - last.at < 60.0 {
                return true;
            }
        }
        *stamp = Some(ListStamp {
            group,
            counter,
            at: now,
        });
        false
    }

    /// Apply one `SMSG_GROUP_LIST` whole and return what it shows, in the reference's order: the
    /// party slots' joins, the new-group line, the party slots' leaves, then the raid roster's
    /// lines. The handler runs the same writes at their steps between its raises; this composes
    /// them for a caller that raises nothing. Every name is taken as held:
    /// [`Self::apply_list_awaiting`] is the one that says otherwise.
    pub fn apply_list(
        &mut self,
        group_type: u8,
        own_flags: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
        self_guid: Option<u64>,
    ) -> ListOutcome {
        self.apply_list_awaiting(
            group_type, own_flags, members, leader, loot, self_guid, false,
        )
    }

    /// [`Self::apply_list`] told what the name cache holds: `names_pending` when a row of a raid
    /// list has no cached name yet, the reference's pending count (raised for each row whose name
    /// lookup misses), which holds `RAID_ROSTER_UPDATE` back.
    #[allow(clippy::too_many_arguments)] // the list's fields
    pub fn apply_list_awaiting(
        &mut self,
        group_type: u8,
        own_flags: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
        self_guid: Option<u64>,
        names_pending: bool,
    ) -> ListOutcome {
        let (out, seats, _) = self.plan_list(
            group_type,
            own_flags,
            &members,
            leader,
            self_guid,
            names_pending,
            false,
            None,
        );
        let _ = self.clear_all();
        for (m, _) in seats {
            self.seat(&m);
        }
        let _ = self.set_party_leader(leader);
        if !members.is_empty() {
            self.own_assignments = feed::member_assignments(own_flags)
                | u8::from(own_flags & benilla_protocol::messages::GROUP_MEMBER_ASSISTANT != 0);
        }
        self.loot = loot.filter(|_| !members.is_empty());
        if group_type == GROUPTYPE_RAID {
            // The rebuild stores the list's battleground bit (`0x5751df`).
            self.roster_battleground = Some(false);
        }
        self.write_roster(group_type, own_flags, members);
        if group_type == GROUPTYPE_RAID {
            self.raid_self = self_guid.or(self.raid_self);
        }
        out
    }

    /// What one list shows, read off the state it finds before any write: the member loop's seats
    /// (our subgroup, at most four) with whether each is a join line (`0x6d8c64`), the new-group
    /// and leave lines, the raid roster's lines and which roster step runs (`0x6d9072`,
    /// `0x6d908c`). With `names`, a leave line needs the leaver's cached name (`0x6d8e7b`), and a
    /// roster arrival or departure line too, whose miss is returned as a name registration that
    /// shows the line when the name lands (`0x575062` -> `0x572d90`, `0x575169` -> `0x572490`);
    /// without, the rows' own names stand in.
    #[allow(clippy::too_many_arguments)] // the list's fields
    #[allow(clippy::type_complexity)] // the plan's three parts
    pub(crate) fn plan_list(
        &self,
        group_type: u8,
        own_flags: u8,
        members: &[GroupMemberEntry],
        leader: u64,
        self_guid: Option<u64>,
        names_pending: bool,
        battleground: bool,
        names: Option<&crate::units::names::NameCache>,
    ) -> (
        ListOutcome,
        Vec<(GroupMemberEntry, bool)>,
        Vec<(u64, &'static str)>,
    ) {
        let mut out = ListOutcome::default();
        let mut waits = Vec::new();
        let cached = |guid: u64, own: &str| match names {
            Some(names) => names.peek(guid).map(str::to_string),
            None => Some(own.to_string()),
        };
        let raid = group_type == GROUPTYPE_RAID;
        // The two stores as this list finds them: the party slots and the raid roster.
        let held_slots: Vec<(u64, String)> = self
            .party
            .iter()
            .map(|m| (m.guid, m.name.clone()))
            .collect();
        let raid_held = self.in_raid();
        // "Held a group": an occupied slot or a raid roster.
        let held = !held_slots.is_empty() || raid_held;

        let own = own_flags & GROUP_MEMBER_SUBGROUP;
        let seats: Vec<(GroupMemberEntry, bool)> = members
            .iter()
            .filter(|m| m.flags & GROUP_MEMBER_SUBGROUP == own)
            .take(4)
            .map(|m| {
                let joined = held && !raid && !held_slots.iter().any(|(g, _)| *g == m.guid);
                (m.clone(), joined)
            })
            .collect();
        for (m, joined) in &seats {
            if !held {
                // Seated into no group: no line, but the chime.
                out.invite_accept = true;
            } else if *joined {
                out.joined.push(UiError::s("ERR_JOINED_GROUP_S", &m.name));
                out.invite_accept = true;
            }
        }
        // A new group we lead: one line after the chime, for the last member listed (`0x6d8e08`).
        if !held && out.invite_accept && self_guid.is_some_and(|me| me == leader) {
            if let Some(last) = members.last().filter(|m| !m.name.is_empty()) {
                out.lines.push(UiError::s("ERR_JOINED_GROUP_S", &last.name));
            }
        }
        // A party list's leaves: the held slots it no longer seats.
        if !raid {
            for (guid, name) in &held_slots {
                if !seats.iter().any(|(m, _)| m.guid == *guid) {
                    if let Some(name) = cached(*guid, name) {
                        out.lines.push(UiError::s("ERR_LEFT_GROUP_S", &name));
                    }
                }
            }
        }
        if raid {
            // Arrivals only onto a held roster, departures, and the joined line when none was held.
            if raid_held {
                // Departures only from a roster rebuilt off a list of the same battleground bit
                // (`0x575113`-`0x57511e`).
                let departures = self.roster_battleground == Some(battleground);
                for (rows, other, key) in [
                    (members, &self.members[..], "ERR_RAID_MEMBER_ADDED_S"),
                    (&self.members[..], members, "ERR_RAID_MEMBER_REMOVED_S"),
                ] {
                    if key == "ERR_RAID_MEMBER_REMOVED_S" && !departures {
                        continue;
                    }
                    for m in rows {
                        if other.iter().any(|o| o.guid == m.guid) {
                            continue;
                        }
                        match cached(m.guid, &m.name) {
                            Some(name) => out.raid_lines.push(UiError::s(key, &name)),
                            None => waits.push((m.guid, key)),
                        }
                    }
                }
            } else {
                out.raid_lines.push(UiError::key("ERR_RAID_YOU_JOINED"));
            }
            // The rebuild ends in the signal unless a name is pending.
            out.roster = RosterStep::Rebuilt {
                signals: !names_pending,
            };
        } else if raid_held || seats.is_empty() {
            // A list that is not a raid clears a held roster, or runs the clear with no party slot
            // seated (`0x6d907f`-`0x6d908c`); only a dropped roster says so and signals.
            if raid_held {
                out.raid_lines.push(UiError::key("ERR_RAID_YOU_LEFT"));
            }
            out.roster = RosterStep::Cleared { dropped: raid_held };
        }
        (out, seats, waits)
    }

    /// The party clear-all's writes (`0x52d6e0`): the slots emptied, the leader zeroed
    /// (`0x52d834`) and its stored index set to slot 0 (`0x52d840`), our role byte (`0x52d852`)
    /// and the LFG bit (`0x52d85e`) cleared; the raid roster is kept. Returns the slots it
    /// emptied, in slot order.
    #[must_use]
    pub(crate) fn clear_all(&mut self) -> Vec<u64> {
        self.leader = 0;
        // The stored index's 0, read as 1 (`0x52d840`).
        self.leader_index = 1;
        // The party byte clears even while our raid row stands (`0x52d846`).
        self.own_assignments = 0;
        self.own_roles = 0;
        self.lfg_restricted = false;
        // The dungeon finder's slot and status byte (`0x52d858`, `0x52d84c`).
        self.lfg_slot = 0;
        self.lfg_flags = 0;
        std::mem::take(&mut self.party)
            .into_iter()
            .map(|m| m.guid)
            .collect()
    }

    /// Seat one member in the next free slot (`0x52d410`): a known member's record keeps all but
    /// its online bit; a new one gets none here, `net::seat_new_records` places it.
    pub(crate) fn seat(&mut self, m: &GroupMemberEntry) {
        if m.guid == 0 || self.party.len() >= 4 {
            return;
        }
        self.party.push(m.clone());
        if let Some(record) = self.stats.get_mut(&m.guid) {
            record.set_online(m.listed_online());
        }
    }

    /// The leader setter (`0x52bc80`): true when the leader moved, which signals.
    pub(crate) fn set_party_leader(&mut self, leader: u64) -> bool {
        let moved = self.leader != leader;
        self.leader = leader;
        if moved {
            // -1, then the slot holding a nonzero leader (`0x52bca9`, `0x52bcc0`-`0x52bcf3`).
            self.leader_index = match leader {
                0 => 0,
                _ => self
                    .party
                    .iter()
                    .position(|m| m.guid == leader)
                    .map_or(0, |i| i as u32 + 1),
            };
        }
        moved
    }

    /// The LFG-restricted setter (`0x52c0d0`): true when the bit flipped, which signals.
    pub(crate) fn set_lfg_restricted(&mut self, on: bool) -> bool {
        let flipped = self.lfg_restricted != on;
        self.lfg_restricted = on;
        flipped
    }

    /// The raid roster's write, the rebuild's (`0x574f10`) for a raid and the clear's (`0x572f90`)
    /// otherwise, with the wire list beside it; a list that named no leader leaves the group.
    pub(crate) fn write_roster(
        &mut self,
        group_type: u8,
        own_flags: u8,
        members: Vec<GroupMemberEntry>,
    ) {
        if self.leader == 0 {
            self.leave_group();
            return;
        }
        self.stats
            .retain(|guid, _| members.iter().any(|m| m.guid == *guid));
        // Each listed member's record takes its online bit from the row's status byte and keeps the
        // rest; a member new to the roster has no record yet, and `net::seat_new_records` seats it.
        for m in &members {
            if let Some(record) = self.stats.get_mut(&m.guid) {
                record.set_online(m.listed_online());
            }
        }
        self.in_group = true;
        self.group_type = group_type;
        self.own_flags = own_flags;
        // Rank 2 is the row holding the party leader as the rebuild runs (`0x574f10`).
        self.raid_leader = if group_type == GROUPTYPE_RAID {
            self.leader
        } else {
            0
        };
        // The roster clear drops our row with the rest (`0x572fb0`).
        if group_type != GROUPTYPE_RAID {
            self.raid_self = None;
        }
        self.members = members;
        // A real list ends the sandbox; `synthetic_roster` re-raises the flag after its own call.
        self.test = false;
    }

    /// [`Self::reseat_party`] on a fixture built field by field.
    #[cfg(test)]
    pub(crate) fn reseated(mut self) -> Self {
        self.reseat_party();
        self
    }

    /// The sandbox's seating: the slots and the roster's leader rederived from the mirror it edits,
    /// as the list it stands in for would seat them.
    pub(crate) fn reseat_party(&mut self) {
        let own = self.own_flags & GROUP_MEMBER_SUBGROUP;
        self.party = self
            .members
            .iter()
            .filter(|m| m.flags & GROUP_MEMBER_SUBGROUP == own)
            .take(4)
            .cloned()
            .collect();
        self.raid_leader = if self.in_raid() { self.leader } else { 0 };
        // The list's clear-all then its leader setter (`0x52d840`, `0x52bc80`).
        let leader = std::mem::take(&mut self.leader);
        self.leader_index = 1;
        let _ = self.set_party_leader(leader);
    }

    /// A list outside a battleground sets the real counts (`0x6d8d42`-`0x6d8d84`): the raid's
    /// rows and the player, or none, and the party slots seated.
    pub(crate) fn set_real_counts(&mut self, raid: bool, rows: usize, leader: u64) {
        self.real_leader = leader;
        self.real_raid_members = if raid && rows != 0 {
            (rows as u32 + 1).min(40)
        } else {
            0
        };
        self.real_party_members = self.party_slots().count().min(4) as u32;
    }

    /// `SMSG_REAL_GROUP_UPDATE` (`0x6cc300`): a raid's count and the player, or a party's count
    /// with the raid's cleared; `PARTY_MEMBERS_CHANGED` follows.
    pub(crate) fn apply_real_group_update(&mut self, flags: u8, count: u32, leader: u64) {
        self.real_leader = leader;
        if flags & 0x2 != 0 {
            let raid = if count != 0 { count + 1 } else { 0 };
            if raid <= 40 {
                self.real_raid_members = raid;
            }
        } else {
            self.real_raid_members = 0;
            if count <= 4 {
                self.real_party_members = count;
            }
        }
    }

    /// The `party1..party4` slots, as the list's member loop seated them (`0x52d410`). A slot's
    /// member can change on any resync.
    pub fn party_slots(&self) -> impl Iterator<Item = &GroupMemberEntry> {
        self.party.iter()
    }

    /// Whether `guid` is listed in the group, party or raid.
    pub(crate) fn is_member(&self, guid: u64) -> bool {
        self.party.iter().any(|m| m.guid == guid) || self.members.iter().any(|m| m.guid == guid)
    }

    /// A nonzero `guid` that is ours, in a party slot (`0x52c680`) or in the raid (`0x5726f0`).
    pub(crate) fn in_party_or_raid(&self, me: Option<u64>, guid: u64) -> bool {
        guid != 0
            && (me == Some(guid)
                || self.party_slots().any(|m| m.guid == guid)
                || self.in_raid_roster(me, guid))
    }

    /// A nonzero `guid` in the raid roster, us included (`0x5726f0`).
    pub(crate) fn in_raid_roster(&self, me: Option<u64>, guid: u64) -> bool {
        guid != 0 && feed::raid_rows(self, me).any(|g| g == guid)
    }

    /// `SMSG_GROUP_INVITE` (`0x6df1a0`): the inviter line, and the popup only when we can accept.
    pub fn apply_invited(&mut self, can_accept: bool, inviter: &str) -> Vec<UiError> {
        if !can_accept {
            return vec![UiError::strings(
                "ERR_INVITED_ALREADY_IN_GROUP_SS",
                &[inviter, inviter],
            )];
        }
        self.pending_invite = Some(inviter.to_string());
        vec![UiError::strings(
            "ERR_INVITED_TO_GROUP_SS",
            &[inviter, inviter],
        )]
    }

    /// `SMSG_GROUP_DECLINE` (`0x6cbd40`): our invitee said no; only the inviter gets it.
    pub fn apply_declined(&mut self, name: &str) -> Vec<UiError> {
        vec![UiError::s("ERR_DECLINE_GROUP_S", name)]
    }

    /// `SMSG_GROUP_UNINVITE`: we were kicked; its line prints unconditionally after the handler's
    /// clear-all.
    pub fn apply_uninvited(&self) -> Vec<UiError> {
        vec![UiError::key("ERR_UNINVITE_YOU")]
    }

    /// `SMSG_GROUP_DESTROYED`'s line, shown only while a party slot is held (`0x6cbe40`), so not in
    /// a raid whose subgroup holds nobody else; its clear-all empties the slots after it.
    pub fn destroyed_line(&self) -> Option<UiError> {
        self.in_party().then(|| UiError::key("ERR_GROUP_DISBANDED"))
    }

    /// `SMSG_GROUP_SET_LEADER` (`0x6cbd70`): our own name, compared without case (`0x6cbd93`),
    /// takes the `_YOU` line, and a dungeon finder group (`[0xbd19a8]`) names a guide.
    pub fn apply_leader_changed(&mut self, name: &str, own_name: Option<&str>) -> Vec<UiError> {
        let ours = own_name.is_some_and(|own| own.to_lowercase() == name.to_lowercase());
        match (ours, self.lfg_restricted) {
            (true, true) => vec![UiError::key("ERR_NEW_GUIDE_YOU")],
            (true, false) => vec![UiError::key("ERR_NEW_LEADER_YOU")],
            (false, true) => vec![UiError::s("ERR_NEW_GUIDE_S", name)],
            (false, false) => vec![UiError::s("ERR_NEW_LEADER_S", name)],
        }
    }

    /// `SMSG_PARTY_COMMAND_RESULT` through 12340's switch (`0x6cbec0`): one message per result,
    /// its catalog row giving text, surface and sound. Silent, as in the reference: 10, 11, 27
    /// (`VOTE_KICK_REASON_NEEDED`, the dungeon finder's event) and past 30, `OK` for an operation
    /// other than invite or leave, and an invite ack with no name. The leave ack also empties the
    /// slots, and a failed swap signals `RAID_ROSTER_UPDATE` after its line (`0x6cc255`).
    pub fn apply_command_result(
        &self,
        operation: u32,
        member: &str,
        result: u32,
        value: i32,
    ) -> Option<UiError> {
        let named = |key: &'static str| UiError::s(key, member);
        // 21 and 24 name the value as a duration, a negative one as 1 s (`0x6cc107`, `0x6cc158`).
        let lasting = |key: &'static str| {
            let secs = if value < 0 { 1 } else { value };
            // The product is an `i32`, widened with its sign (`0x6cc111`, `cdq`).
            let ms = i64::from(secs.wrapping_mul(1000)) as u64;
            UiError::args(key, vec![FillArg::Duration(ms)])
        };
        match result {
            party_result::OK => match operation {
                // The reference's guard: an invite ack with no name prints nothing.
                party_operation::INVITE if !member.is_empty() => Some(named("ERR_INVITE_PLAYER_S")),
                party_operation::LEAVE => Some(UiError::key("ERR_LEFT_GROUP_YOU")),
                _ => None,
            },
            party_result::BAD_PLAYER_NAME => Some(named("ERR_BAD_PLAYER_NAME_S")),
            party_result::TARGET_NOT_IN_GROUP => Some(named("ERR_TARGET_NOT_IN_GROUP_S")),
            party_result::TARGET_NOT_IN_INSTANCE => Some(named("ERR_TARGET_NOT_IN_INSTANCE_S")),
            party_result::GROUP_FULL => Some(UiError::key("ERR_GROUP_FULL")),
            party_result::ALREADY_IN_GROUP => Some(named("ERR_ALREADY_IN_GROUP_S")),
            party_result::NOT_IN_GROUP => Some(UiError::key("ERR_NOT_IN_GROUP")),
            party_result::NOT_LEADER => Some(UiError::key("ERR_NOT_LEADER")),
            party_result::WRONG_FACTION => Some(UiError::key("ERR_PLAYER_WRONG_FACTION")),
            party_result::IGNORING_YOU => Some(named("ERR_IGNORING_YOU_S")),
            party_result::LFG_PENDING => Some(UiError::key("ERR_LFG_PENDING")),
            party_result::INVITE_RESTRICTED => Some(UiError::key("ERR_INVITE_RESTRICTED")),
            party_result::IN_COMBAT_OR_SWAP_FAILED if operation == party_operation::SWAP => {
                Some(UiError::key("ERR_GROUP_SWAP_FAILED"))
            }
            party_result::IN_COMBAT_OR_SWAP_FAILED => Some(UiError::key("ERR_INVITE_IN_COMBAT")),
            party_result::INVITE_UNKNOWN_REALM => Some(UiError::key("ERR_INVITE_UNKNOWN_REALM")),
            party_result::INVITE_NO_PARTY_SERVER => {
                Some(UiError::key("ERR_INVITE_NO_PARTY_SERVER"))
            }
            party_result::INVITE_PARTY_BUSY => Some(UiError::key("ERR_INVITE_PARTY_BUSY")),
            party_result::TARGET_AMBIGUOUS => Some(UiError::key("ERR_PARTY_TARGET_AMBIGUOUS")),
            party_result::LFG_INVITE_RAID_LOCKED => Some(named("ERR_PARTY_LFG_INVITE_RAID_LOCKED")),
            party_result::LFG_BOOT_LIMIT => Some(UiError::key("ERR_PARTY_LFG_BOOT_LIMIT")),
            party_result::LFG_BOOT_COOLDOWN => Some(lasting("ERR_PARTY_LFG_BOOT_COOLDOWN_S")),
            party_result::LFG_BOOT_IN_PROGRESS => {
                Some(UiError::key("ERR_PARTY_LFG_BOOT_IN_PROGRESS"))
            }
            party_result::LFG_BOOT_TOO_FEW_PLAYERS => {
                Some(UiError::key("ERR_PARTY_LFG_BOOT_TOO_FEW_PLAYERS"))
            }
            party_result::LFG_BOOT_NOT_ELIGIBLE => {
                Some(lasting("ERR_PARTY_LFG_BOOT_NOT_ELIGIBLE_S"))
            }
            party_result::RAID_DISALLOWED_BY_LEVEL => {
                Some(UiError::key("ERR_RAID_DISALLOWED_BY_LEVEL"))
            }
            party_result::LFG_BOOT_IN_COMBAT => Some(UiError::key("ERR_PARTY_LFG_BOOT_IN_COMBAT")),
            party_result::LFG_BOOT_DUNGEON_COMPLETE => {
                Some(UiError::key("ERR_PARTY_LFG_BOOT_DUNGEON_COMPLETE"))
            }
            party_result::LFG_BOOT_LOOT_ROLLS => {
                Some(UiError::key("ERR_PARTY_LFG_BOOT_LOOT_ROLLS"))
            }
            party_result::LFG_TELEPORT_IN_COMBAT => {
                Some(UiError::key("ERR_PARTY_LFG_TELEPORT_IN_COMBAT"))
            }
            _ => None,
        }
    }

    /// `SMSG_PARTY_MEMBER_STATS`: a delta patches the record field by field (`0x6cfa6e`, seeded from
    /// the stored record), `_FULL` patches an emptied one (`0x6cfa5f`). An aura block is patched
    /// slot by slot ([`patch_auras`]).
    pub fn apply_stats(&mut self, guid: u64, full: bool, info: PartyMemberStatsInfo) {
        merge_stats(self.stats.entry(guid).or_default(), full, info);
    }
}

/// One stats record patched by an `SMSG_PARTY_MEMBER_STATS`: a delta field by field
/// (`0x6cfa6e`), `_FULL` over an emptied record (`0x6cfa5f`), an aura block slot by slot
/// ([`patch_auras`]). The party's records and the arena opponents' (`0x5497c0`) share it.
pub(crate) fn merge_stats(
    entry: &mut PartyMemberStatsInfo,
    full: bool,
    info: PartyMemberStatsInfo,
) {
    if full {
        *entry = PartyMemberStatsInfo::default();
    }
    macro_rules! merge {
        ($($field:ident),* $(,)?) => {
            $(if info.$field.is_some() { entry.$field = info.$field; })*
        };
    }
    merge!(
        status,
        cur_hp,
        max_hp,
        power_type,
        cur_power,
        max_power,
        level,
        zone,
        position,
        pet_guid,
        pet_model_id,
        pet_cur_hp,
        pet_max_hp,
        pet_power_type,
        pet_cur_power,
        pet_max_power,
        vehicle_seat,
    );
    // The mask's high bit sets or clears status bit `0x20` on the record (`0x6cfad2`).
    if let Some(set) = info.status_bit_20 {
        let status = entry.status.unwrap_or(0);
        entry.status = Some(if set { status | 0x20 } else { status & !0x20 });
    }
    if info.pet_name.is_some() {
        entry.pet_name = info.pet_name;
    }
    for (record, patch) in [
        (&mut entry.auras, info.auras),
        (&mut entry.pet_auras, info.pet_auras),
    ] {
        if let Some(patch) = patch {
            patch_auras(record, &patch);
        }
    }
}

impl GroupState {
    /// `MSG_RAID_TARGET_UPDATE` mode 0: each named icon below 8 (`0x574485`), cleared by guid 0.
    pub fn apply_raid_targets(&mut self, marks: &[(u8, u64)]) {
        for (icon, guid) in marks {
            self.apply_raid_target(*icon, *guid);
        }
    }

    /// One icon of a mark, cleared by guid 0; an icon past 7 is ignored.
    pub fn apply_raid_target(&mut self, icon: u8, guid: u64) {
        if let Some(slot) = self.raid_targets.get_mut(icon as usize) {
            *slot = guid;
        }
    }

    /// `MSG_RAID_TARGET_UPDATE` mode 1: the whole board; an absent icon is unset.
    pub fn apply_raid_target_list(&mut self, entries: &[(u8, u64)]) {
        self.raid_targets = [0; 8];
        self.apply_raid_targets(entries);
    }

    /// The party-or-raid member test (`0x512a30`) past the player's own pet: a member, or a
    /// member's pet by its stats block.
    pub fn is_member_or_pet(&self, guid: u64) -> bool {
        guid != 0
            && (self.members.iter().any(|m| m.guid == guid)
                || self.stats.values().any(|s| s.pet_guid == Some(guid)))
    }

    /// A unit's mark on the Lua `GetRaidTargetIndex` scale, 1 to 8, or 0 when unmarked.
    pub fn raid_target_index(&self, guid: u64) -> u8 {
        if guid == 0 {
            return 0;
        }
        self.raid_targets
            .iter()
            .position(|g| *g == guid)
            .map_or(0, |i| i as u8 + 1)
    }

    /// The all-zero `SMSG_GROUP_LIST`: resets the group facts only, since the feed fires events on
    /// the ready-check and lockout state's edges. The destructure has no `..`, so a new field does
    /// not compile until it is sorted onto one side.
    pub(crate) fn leave_group(&mut self) {
        let GroupState {
            // Group facts.
            in_group,
            group_type,
            own_flags,
            own_assignments,
            own_roles,
            members,
            party,
            leader,
            raid_leader,
            raid_self,
            loot,
            stats,
            test,
            // Written only by the clear-all and the leader setter, which the list runs at its steps.
            leader_index: _,
            // Cleared with the group. The reference's side is untraced; vmangos tells an invitee
            // nothing on a disband (`Group::RemoveAllInvites`).
            pending_invite,
            // Session state: kept until the next game init (`initialize_game`).
            raid_names_pending: _,
            roster_battleground: _,
            // The loot reset's (`0x52d8a0`), which the list runs at its own step.
            opt_out_of_loot: _,
            saved_instances: _,
            // The character's own pair, and the list tail's: only a list with members writes the
            // group's difficulties (`0x6d8fc3`), and every list sets the LFG bit itself.
            player_difficulty: _,
            difficulties: _,
            lfg_restricted: _,
            lfg_slot: _,
            lfg_flags: _,
            real_party_members: _,
            real_raid_members: _,
            real_leader: _,
            // The client's statics, which outlive a group (`[0xc9eae4]`..`[0xc9eb00]`).
            list_stamps: _,
            // The board is the roster clear's (`0x572f90`), which the list runs at its step.
            raid_targets: _,
            // `[0xbd1984]` outlives a group.
            difficulty_cooldown_until: _,
        } = self;
        *in_group = false;
        *group_type = 0;
        *own_flags = 0;
        *own_assignments = 0;
        *own_roles = 0;
        members.clear();
        party.clear();
        *leader = 0;
        *raid_leader = 0;
        *raid_self = None;
        *loot = None;
        stats.clear();
        *test = false;
        *pending_invite = None;
    }

    /// The game init's reset (`0x52d0e0`, `0x5756c0`): the default is its cells.
    pub fn initialize_game(&mut self) {
        *self = GroupState::default();
    }

    /// `SMSG_RAID_INSTANCE_INFO` (`0x501030`): replaces the lockouts, an empty answer included.
    pub fn apply_raid_instance_info(
        &mut self,
        entries: Vec<benilla_protocol::messages::RaidInstanceEntry>,
    ) {
        self.saved_instances = entries;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str, guid: u64) -> GroupMemberEntry {
        GroupMemberEntry {
            name: name.into(),
            guid,
            status: 1,
            flags: 0,
            roles: 0,
        }
    }

    /// Our own guid, for the lists that ask whether we lead.
    const ME: u64 = 0x5E1F;

    fn sub(name: &str, guid: u64, subgroup: u8) -> GroupMemberEntry {
        GroupMemberEntry {
            flags: subgroup,
            ..member(name, guid)
        }
    }

    /// A list's outcome with its party lines; the raid lines and the roster step are its tests' own.
    fn lines(lines: Vec<UiError>, invite_accept: bool) -> ListOutcome {
        ListOutcome {
            lines,
            invite_accept,
            ..Default::default()
        }
    }

    /// `SMSG_GROUP_DESTROYED`'s line, then its clear-all (`0x6cbe4b`, `0x6cbe55`).
    fn destroyed(g: &mut GroupState) -> Vec<UiError> {
        let line = g.destroyed_line().into_iter().collect();
        let _ = g.clear_all();
        line
    }

    /// A list's raid lines and the roster step it ran.
    fn raid(raid_lines: Vec<UiError>, invite_accept: bool, roster: RosterStep) -> ListOutcome {
        ListOutcome {
            raid_lines,
            invite_accept,
            roster,
            ..Default::default()
        }
    }

    /// The roster clear a party list runs with no slot seated, or over a roster it drops.
    const CLEARED: RosterStep = RosterStep::Cleared { dropped: false };
    const DROPPED: RosterStep = RosterStep::Cleared { dropped: true };
    const REBUILT: RosterStep = RosterStep::Rebuilt { signals: true };

    #[test]
    fn joining_a_party_names_nobody_already_in_it() {
        let mut g = GroupState::default();
        let party = vec![member("Alice", 1), member("Bob", 2)];
        assert_eq!(
            g.apply_list(0, 0, party.clone(), 1, None, Some(ME)),
            lines(vec![], true),
            "seated into no group: the chime alone"
        );
        assert!(g.in_group);

        let grown = [party.clone(), vec![member("Carol", 3)]].concat();
        assert_eq!(
            g.apply_list(0, 0, grown.clone(), 1, None, Some(ME)),
            ListOutcome {
                joined: vec![UiError::s("ERR_JOINED_GROUP_S", "Carol")],
                invite_accept: true,
                ..Default::default()
            },
            "a member new to a party we held, in the member loop (`0x6d8c64`)"
        );
        assert_eq!(
            g.apply_list(0, 0, party.clone(), 1, None, Some(ME)),
            lines(vec![UiError::s("ERR_LEFT_GROUP_S", "Carol")], false)
        );
        // An unchanged resync (loot/status churn re-sends the list) shows nothing.
        assert_eq!(
            g.apply_list(0, 0, party, 1, None, Some(ME)),
            ListOutcome::default()
        );
    }

    #[test]
    fn a_group_we_form_names_the_member_the_list_names_last() {
        let mut g = GroupState::default();
        // A solo leader's list names nobody, and holds no group: no slot seated runs the roster
        // clear (`0x6d9083`).
        assert_eq!(
            g.apply_list(0, 0, vec![], ME, None, Some(ME)),
            ListOutcome {
                roster: CLEARED,
                ..Default::default()
            }
        );
        assert_eq!(
            g.apply_list(0, 0, vec![member("Alice", 1)], ME, None, Some(ME)),
            lines(vec![UiError::s("ERR_JOINED_GROUP_S", "Alice")], true)
        );

        let mut g = GroupState::default();
        assert_eq!(
            g.apply_list(
                0,
                0,
                vec![member("Alice", 1), member("Bob", 2)],
                ME,
                None,
                Some(ME)
            ),
            lines(vec![UiError::s("ERR_JOINED_GROUP_S", "Bob")], true),
            "one line, for the last member"
        );
        // Not ours: nobody is named.
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, Some(ME)),
            lines(vec![], true)
        );
    }

    #[test]
    fn an_opcode_that_ends_the_group_leaves_the_empty_list_nobody_to_name() {
        type Ending = fn(&mut GroupState) -> Vec<UiError>;
        let endings: [(Ending, &str); 3] = [
            (
                |g| {
                    let _ = g.clear_all();
                    g.apply_command_result(party_operation::LEAVE, "Us", party_result::OK, 0)
                        .into_iter()
                        .collect()
                },
                "ERR_LEFT_GROUP_YOU",
            ),
            (
                |g| {
                    let _ = g.clear_all();
                    g.apply_uninvited()
                },
                "ERR_UNINVITE_YOU",
            ),
            // The disband's clear-all, after its line (`0x6cbe55`).
            (destroyed, "ERR_GROUP_DISBANDED"),
        ];
        for (end, key) in endings {
            let mut g = GroupState::default();
            g.apply_list(
                0,
                0,
                vec![member("Alice", 1), member("Bob", 2)],
                1,
                None,
                None,
            );
            assert_eq!(end(&mut g), vec![UiError::key(key)]);
            assert_eq!(
                g.apply_list(0, 0, Vec::new(), 0, None, None),
                ListOutcome {
                    roster: CLEARED,
                    ..Default::default()
                },
                "{key} emptied the slots"
            );
            assert!(!g.in_group);
        }

        // vmangos's two-member collapse sends nothing first: the survivor sees the leaver go.
        let mut g = GroupState::default();
        g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, None);
        assert_eq!(
            g.apply_list(0, 0, Vec::new(), 0, None, None),
            ListOutcome {
                lines: vec![UiError::s("ERR_LEFT_GROUP_S", "Alice")],
                roster: CLEARED,
                ..Default::default()
            }
        );
    }

    #[test]
    fn joining_a_raid_prints_the_joined_line_alone() {
        let raid = vec![sub("Alice", 1, 0), sub("Bob", 2, 1), sub("Carol", 3, 1)];
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_list(1, 0, raid.clone(), 1, None, Some(ME)),
            self::raid(vec![UiError::key("ERR_RAID_YOU_JOINED")], true, REBUILT),
            "Alice shares our subgroup, so the chime plays"
        );
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_list(1, 2, raid, 1, None, Some(ME)),
            self::raid(vec![UiError::key("ERR_RAID_YOU_JOINED")], false, REBUILT),
            "nobody in our subgroup, no chime"
        );
    }

    #[test]
    fn a_raid_list_names_arrivals_and_departures_in_raid_words_alone() {
        let mut g = GroupState::default();
        g.apply_list(
            1,
            0,
            vec![sub("Alice", 1, 0), sub("Bob", 2, 1)],
            1,
            None,
            None,
        );
        // Dave lands in our subgroup: the raid line, no party line and no chime.
        assert_eq!(
            g.apply_list(
                1,
                0,
                vec![sub("Alice", 1, 0), sub("Bob", 2, 1), sub("Dave", 4, 0)],
                1,
                None,
                None
            ),
            raid(
                vec![UiError::s("ERR_RAID_MEMBER_ADDED_S", "Dave")],
                false,
                REBUILT
            )
        );
        assert_eq!(
            g.apply_list(
                1,
                0,
                vec![sub("Alice", 1, 0), sub("Dave", 4, 0)],
                1,
                None,
                None
            ),
            raid(
                vec![UiError::s("ERR_RAID_MEMBER_REMOVED_S", "Bob")],
                false,
                REBUILT
            )
        );
    }

    #[test]
    fn leaving_a_raid_prints_the_left_line_alone() {
        let raid = vec![sub("Alice", 1, 0), sub("Bob", 2, 1), sub("Carol", 3, 0)];
        let mut g = GroupState::default();
        g.apply_list(1, 0, raid.clone(), 1, None, None);
        let _ = g.clear_all();
        assert_eq!(
            g.apply_command_result(party_operation::LEAVE, "Us", party_result::OK, 0),
            Some(UiError::key("ERR_LEFT_GROUP_YOU"))
        );
        assert_eq!(
            g.apply_list(0, 0, Vec::new(), 0, None, None),
            self::raid(vec![UiError::key("ERR_RAID_YOU_LEFT")], false, DROPPED)
        );

        // Removed with no opcode first: our subgroup's slots go in party words, then the raid.
        let mut g = GroupState::default();
        g.apply_list(1, 0, raid, 1, None, None);
        assert_eq!(
            g.apply_list(0, 0, Vec::new(), 0, None, None),
            ListOutcome {
                lines: vec![
                    UiError::s("ERR_LEFT_GROUP_S", "Alice"),
                    UiError::s("ERR_LEFT_GROUP_S", "Carol"),
                ],
                raid_lines: vec![UiError::key("ERR_RAID_YOU_LEFT")],
                roster: DROPPED,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_party_becoming_a_raid_and_back_prints_only_the_raid_edges() {
        let mut g = GroupState::default();
        g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, None);
        assert_eq!(
            g.apply_list(1, 0, vec![member("Alice", 1)], 1, None, None),
            raid(vec![UiError::key("ERR_RAID_YOU_JOINED")], false, REBUILT)
        );
        assert_eq!(
            g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, None),
            raid(vec![UiError::key("ERR_RAID_YOU_LEFT")], false, DROPPED)
        );
    }

    #[test]
    fn party_slots_filter_to_own_subgroup() {
        let mut g = GroupState::default();
        let mut m2 = member("Bob", 2);
        m2.flags = 0x01; // subgroup 1
        let mut m3 = member("Carol", 3);
        m3.flags = 0x80; // subgroup 0, assistant: the filter ignores 0x80
        g.apply_list(1, 0x00, vec![member("Alice", 1), m2, m3], 1, None, None);
        let slots: Vec<&str> = g.party_slots().map(|m| m.name.as_str()).collect();
        assert_eq!(slots, vec!["Alice", "Carol"]);
        // A main tank or main assist mark is no subgroup either.
        let mut m4 = member("Dave", 4);
        m4.flags = benilla_protocol::messages::GROUP_MEMBER_MAIN_TANK;
        let mut m5 = member("Erin", 5);
        m5.flags = benilla_protocol::messages::GROUP_MEMBER_MAIN_ASSIST | 0x01;
        g.apply_list(1, 0x00, vec![member("Alice", 1), m4, m5], 1, None, None);
        let slots: Vec<&str> = g.party_slots().map(|m| m.name.as_str()).collect();
        assert_eq!(slots, vec!["Alice", "Dave"]);
    }

    #[test]
    fn invite_lines() {
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_invited(false, "Bob"),
            vec![UiError::strings(
                "ERR_INVITED_ALREADY_IN_GROUP_SS",
                &["Bob", "Bob"]
            )]
        );
        assert_eq!(g.pending_invite, None, "already grouped: no popup");
        assert_eq!(
            g.apply_invited(true, "Bob"),
            vec![UiError::strings("ERR_INVITED_TO_GROUP_SS", &["Bob", "Bob"])]
        );
        assert_eq!(g.pending_invite.as_deref(), Some("Bob"));
        assert_eq!(
            g.apply_command_result(party_operation::INVITE, "Carol", party_result::OK, 0),
            Some(UiError::s("ERR_INVITE_PLAYER_S", "Carol"))
        );
        assert_eq!(
            g.apply_command_result(
                party_operation::INVITE,
                "Carol",
                party_result::ALREADY_IN_GROUP,
                0
            ),
            Some(UiError::s("ERR_ALREADY_IN_GROUP_S", "Carol"))
        );
        assert_eq!(
            g.apply_command_result(
                party_operation::INVITE,
                "Xz",
                party_result::BAD_PLAYER_NAME,
                0
            ),
            Some(UiError::s("ERR_BAD_PLAYER_NAME_S", "Xz"))
        );
        assert_eq!(
            g.apply_declined("Carol"),
            vec![UiError::s("ERR_DECLINE_GROUP_S", "Carol")]
        );
    }

    #[test]
    fn leader_lines() {
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_leader_changed("Alice", Some("Benilla")),
            vec![UiError::s("ERR_NEW_LEADER_S", "Alice")]
        );
        assert_eq!(
            g.apply_leader_changed("Benilla", Some("Benilla")),
            vec![UiError::key("ERR_NEW_LEADER_YOU")]
        );
    }

    #[test]
    fn stats_merge_and_retention() {
        let mut g = GroupState::default();
        g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, None);
        g.apply_stats(
            1,
            false,
            PartyMemberStatsInfo {
                cur_hp: Some(50),
                max_hp: Some(100),
                ..Default::default()
            },
        );
        g.apply_stats(
            1,
            false,
            PartyMemberStatsInfo {
                cur_hp: Some(60),
                ..Default::default()
            },
        );
        let s = g.stats.get(&1).unwrap();
        assert_eq!(s.cur_hp, Some(60));
        assert_eq!(s.max_hp, Some(100), "delta merge keeps unmentioned fields");

        g.apply_stats(
            1,
            true,
            PartyMemberStatsInfo {
                cur_hp: Some(70),
                ..Default::default()
            },
        );
        let s = g.stats.get(&1).unwrap();
        assert_eq!(s.cur_hp, Some(70));
        assert_eq!(s.max_hp, None, "FULL replaces the snapshot outright");

        // The mask's high bit sets status bit 0x20 (`0x6cfad2`), a delta's clear clears it.
        g.apply_stats(
            1,
            true,
            PartyMemberStatsInfo {
                status: Some(benilla_protocol::messages::member_status::ONLINE.into()),
                status_bit_20: Some(true),
                ..Default::default()
            },
        );
        assert_eq!(g.stats.get(&1).unwrap().status, Some(0x21));
        g.apply_stats(
            1,
            false,
            PartyMemberStatsInfo {
                status_bit_20: Some(false),
                ..Default::default()
            },
        );
        assert_eq!(g.stats.get(&1).unwrap().status, Some(0x01));

        g.apply_list(0, 0, Vec::new(), 0, None, None);
        assert!(g.stats.is_empty());
    }

    #[test]
    fn raid_target_board() {
        let mut g = GroupState::default();
        g.apply_raid_target(7, 0x99); // skull
        assert_eq!(g.raid_targets[7], 0x99);
        g.apply_raid_target(7, 0); // clear
        assert_eq!(g.raid_targets[7], 0);
        g.apply_raid_target(3, 0x11);
        g.apply_raid_target_list(&[(0, 0x22), (5, 0x33)]);
        assert_eq!(g.raid_targets[0], 0x22);
        assert_eq!(g.raid_targets[5], 0x33);
        assert_eq!(g.raid_targets[3], 0, "the list form resets absent icons");
    }

    /// The board is the roster clear's (`0x573007`), which the handler runs at its step: the list's
    /// writes keep it and name the clear.
    #[test]
    fn a_raid_to_party_conversion_runs_the_roster_clear_that_empties_the_board() {
        let mut g = GroupState::default();
        g.apply_list(1, 0, vec![member("Ally", 0x22)], 0x22, None, None);
        g.apply_raid_target(7, 0x22);
        assert_eq!(g.raid_targets[7], 0x22, "marked while a raid");

        g.apply_list(
            1,
            0,
            vec![member("Ally", 0x22), member("Bee", 0x33)],
            0x22,
            None,
            None,
        );
        assert_eq!(
            g.raid_targets[7], 0x22,
            "a roster change inside a raid keeps the marks"
        );

        let out = g.apply_list(0, 0, vec![member("Ally", 0x22)], 0x22, None, None);
        assert_eq!(
            out.roster, DROPPED,
            "the raid flag clearing drops the roster"
        );
        assert_eq!(
            g.raid_targets[7], 0x22,
            "the board waits for the clear's step"
        );
    }

    /// Asserted by message id, since the English cannot tell a right key from a wrong one.
    #[test]
    fn every_party_result_names_the_message_key_the_reference_pushes() {
        // 12340's arms (`0x6cbec0`), by key; `true` where the arm passes the name.
        const TABLE: &[(u32, &str, bool)] = &[
            (party_result::BAD_PLAYER_NAME, "ERR_BAD_PLAYER_NAME_S", true),
            (
                party_result::TARGET_NOT_IN_GROUP,
                "ERR_TARGET_NOT_IN_GROUP_S",
                true,
            ),
            (
                party_result::TARGET_NOT_IN_INSTANCE,
                "ERR_TARGET_NOT_IN_INSTANCE_S",
                true,
            ),
            (party_result::GROUP_FULL, "ERR_GROUP_FULL", false),
            (
                party_result::ALREADY_IN_GROUP,
                "ERR_ALREADY_IN_GROUP_S",
                true,
            ),
            (party_result::NOT_IN_GROUP, "ERR_NOT_IN_GROUP", false),
            (party_result::NOT_LEADER, "ERR_NOT_LEADER", false),
            (
                party_result::WRONG_FACTION,
                "ERR_PLAYER_WRONG_FACTION",
                false,
            ),
            (party_result::IGNORING_YOU, "ERR_IGNORING_YOU_S", true),
            (party_result::LFG_PENDING, "ERR_LFG_PENDING", false),
            (
                party_result::INVITE_RESTRICTED,
                "ERR_INVITE_RESTRICTED",
                false,
            ),
            (
                party_result::IN_COMBAT_OR_SWAP_FAILED,
                "ERR_INVITE_IN_COMBAT",
                false,
            ),
            (
                party_result::INVITE_UNKNOWN_REALM,
                "ERR_INVITE_UNKNOWN_REALM",
                false,
            ),
            (
                party_result::INVITE_NO_PARTY_SERVER,
                "ERR_INVITE_NO_PARTY_SERVER",
                false,
            ),
            (
                party_result::INVITE_PARTY_BUSY,
                "ERR_INVITE_PARTY_BUSY",
                false,
            ),
            (
                party_result::TARGET_AMBIGUOUS,
                "ERR_PARTY_TARGET_AMBIGUOUS",
                false,
            ),
            (
                party_result::LFG_INVITE_RAID_LOCKED,
                "ERR_PARTY_LFG_INVITE_RAID_LOCKED",
                true,
            ),
            (
                party_result::LFG_BOOT_LIMIT,
                "ERR_PARTY_LFG_BOOT_LIMIT",
                false,
            ),
            (
                party_result::LFG_BOOT_IN_PROGRESS,
                "ERR_PARTY_LFG_BOOT_IN_PROGRESS",
                false,
            ),
            (
                party_result::LFG_BOOT_TOO_FEW_PLAYERS,
                "ERR_PARTY_LFG_BOOT_TOO_FEW_PLAYERS",
                false,
            ),
            (
                party_result::RAID_DISALLOWED_BY_LEVEL,
                "ERR_RAID_DISALLOWED_BY_LEVEL",
                false,
            ),
            (
                party_result::LFG_BOOT_IN_COMBAT,
                "ERR_PARTY_LFG_BOOT_IN_COMBAT",
                false,
            ),
            (
                party_result::LFG_BOOT_DUNGEON_COMPLETE,
                "ERR_PARTY_LFG_BOOT_DUNGEON_COMPLETE",
                false,
            ),
            (
                party_result::LFG_BOOT_LOOT_ROLLS,
                "ERR_PARTY_LFG_BOOT_LOOT_ROLLS",
                false,
            ),
            (
                party_result::LFG_TELEPORT_IN_COMBAT,
                "ERR_PARTY_LFG_TELEPORT_IN_COMBAT",
                false,
            ),
        ];
        let g = GroupState::default();
        for &(result, id, takes_name) in TABLE {
            let msg = g
                .apply_command_result(party_operation::INVITE, "Zed", result, 0)
                .unwrap_or_else(|| panic!("result {result} showed nothing"));
            let row = benilla_ui::messages::by_key(msg.key)
                .unwrap_or_else(|| panic!("result {result} named {}, not a catalog row", msg.key));
            assert_eq!(row.key, id, "result {result}");
            assert_eq!(
                msg.arg_s().is_some(),
                takes_name,
                "result {result} name fill"
            );
        }
        // 14 under a subgroup swap is the swap's own refusal (`0x6cc228`).
        assert_eq!(
            g.apply_command_result(
                party_operation::SWAP,
                "Zed",
                party_result::IN_COMBAT_OR_SWAP_FAILED,
                0
            )
            .map(|m| m.key),
            Some("ERR_GROUP_SWAP_FAILED")
        );

        // The two `OK` arms, where the operation decides.
        let ok = |op| g.apply_command_result(op, "Zed", party_result::OK, 0);
        assert_eq!(
            benilla_ui::messages::by_key(ok(party_operation::INVITE).unwrap().key)
                .unwrap()
                .key,
            "ERR_INVITE_PLAYER_S"
        );
        assert_eq!(
            benilla_ui::messages::by_key(ok(party_operation::LEAVE).unwrap().key)
                .unwrap()
                .key,
            "ERR_LEFT_GROUP_YOU"
        );
    }

    #[test]
    fn the_wrong_faction_refusal_is_the_red_line_and_the_rest_are_chat() {
        use benilla_ui::messages::MsgKind;
        let g = GroupState::default();
        let kind = |r| {
            benilla_ui::messages::kind_of(
                g.apply_command_result(party_operation::INVITE, "Zed", r, 0)
                    .unwrap()
                    .key,
            )
        };
        assert_eq!(kind(party_result::WRONG_FACTION), MsgKind::Error);
        for r in [
            party_result::BAD_PLAYER_NAME,
            party_result::TARGET_NOT_IN_GROUP,
            party_result::GROUP_FULL,
            party_result::ALREADY_IN_GROUP,
            party_result::NOT_IN_GROUP,
            party_result::NOT_LEADER,
            party_result::IGNORING_YOU,
        ] {
            assert_eq!(kind(r), MsgKind::Chat, "result {r} should be a chat line");
        }
    }

    /// Three inputs show nothing: the switch's default returns with no call (`0x6cbec0`).
    #[test]
    fn the_silent_inputs_show_nothing() {
        let g = GroupState::default();
        // 1: the gaps and every result past the switch.
        for r in [10u32, 11, 27, 31, 42, u32::MAX] {
            assert!(
                g.apply_command_result(party_operation::INVITE, "Zed", r, 0)
                    .is_none(),
                "result {r} must be silent"
            );
        }
        // 2: `OK` for an operation other than invite or leave.
        for op in [1u32, 3, 99] {
            assert!(g
                .apply_command_result(op, "Zed", party_result::OK, 0)
                .is_none());
        }
        // 3: an invite ack with no name.
        assert!(g
            .apply_command_result(party_operation::INVITE, "", party_result::OK, 0)
            .is_none());
        // A named one still prints: the guard is the name.
        assert!(g
            .apply_command_result(party_operation::INVITE, "Zed", party_result::OK, 0)
            .is_some());
    }

    #[test]
    fn party_result_keys_resolve_to_the_real_1_12_sentences() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");

        let g = GroupState::default();
        for r in [
            party_result::BAD_PLAYER_NAME,
            party_result::TARGET_NOT_IN_GROUP,
            party_result::GROUP_FULL,
            party_result::ALREADY_IN_GROUP,
            party_result::NOT_IN_GROUP,
            party_result::NOT_LEADER,
            party_result::WRONG_FACTION,
            party_result::IGNORING_YOU,
        ] {
            let msg = g
                .apply_command_result(party_operation::INVITE, "Zed", r, 0)
                .unwrap();
            let text: String = s.lua().globals().get(msg.key).expect(msg.key);
            assert!(!text.is_empty(), "{} resolves empty", msg.key);
            assert_eq!(
                text.contains("%s"),
                msg.arg_s().is_some(),
                "{} vs its fill",
                msg.key
            );
        }
    }

    #[test]
    fn the_roster_lines_resolve_and_carry_their_catalog_row() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");

        let mut g = GroupState::default();
        let mut lines = Vec::new();
        // Driven through every producer, so a new line cannot skip the checks below.
        let mut list =
            |g: &mut GroupState, group_type: u8, members: &[(&str, u64)], leader: u64| {
                let members = members.iter().map(|(n, guid)| member(n, *guid)).collect();
                let out = g.apply_list(group_type, 0, members, leader, None, None);
                lines.extend(
                    out.joined
                        .into_iter()
                        .chain(out.lines)
                        .chain(out.raid_lines),
                );
            };
        list(&mut g, 0, &[("Alice", 1)], 1);
        list(&mut g, 0, &[("Alice", 1), ("Bob", 2)], 1);
        list(&mut g, 0, &[("Alice", 1)], 1);
        list(&mut g, 1, &[("Alice", 1)], 1);
        list(&mut g, 1, &[("Alice", 1), ("Dave", 4)], 1);
        list(&mut g, 1, &[("Alice", 1)], 1);
        list(&mut g, 0, &[("Alice", 1)], 1);
        lines.extend(g.apply_invited(true, "Bob"));
        lines.extend(g.apply_declined("Carol"));
        lines.extend(g.apply_leader_changed("Alice", Some("Us")));
        lines.extend(g.apply_leader_changed("Us", Some("Us")));
        g.lfg_restricted = true;
        lines.extend(g.apply_leader_changed("Alice", Some("Us")));
        lines.extend(g.apply_leader_changed("Us", Some("Us")));
        lines.extend(destroyed(&mut g));
        lines.extend(g.apply_uninvited());
        g.leader = 1;
        lines.extend(g.apply_list(0, 0, Vec::new(), 0, None, None).lines);

        let mut keys: Vec<&str> = lines.iter().map(|m| m.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(
            keys,
            [
                "ERR_DECLINE_GROUP_S",
                "ERR_GROUP_DISBANDED",
                "ERR_INVITED_TO_GROUP_SS",
                "ERR_JOINED_GROUP_S",
                "ERR_LEFT_GROUP_S",
                "ERR_NEW_GUIDE_S",
                "ERR_NEW_GUIDE_YOU",
                "ERR_NEW_LEADER_S",
                "ERR_NEW_LEADER_YOU",
                "ERR_RAID_MEMBER_ADDED_S",
                "ERR_RAID_MEMBER_REMOVED_S",
                "ERR_RAID_YOU_JOINED",
                "ERR_RAID_YOU_LEFT",
                "ERR_UNINVITE_YOU",
            ],
            "all fourteen keys this window can raise are exercised below"
        );

        for msg in &lines {
            let text: String = s.lua().globals().get(msg.key).expect(msg.key);
            assert!(!text.is_empty(), "{} resolves empty", msg.key);
            assert!(
                benilla_ui::messages::by_key(msg.key).is_some(),
                "{} is not a catalog row, so its surface and sound would be a guess",
                msg.key
            );
            assert_eq!(
                text.contains("%s"),
                msg.arg_s().is_some(),
                "{} vs its fill",
                msg.key
            );
        }
        assert_eq!(
            benilla_ui::messages::by_key("ERR_DECLINE_GROUP_S").and_then(|r| r.sound),
            Some("igPlayerInviteDecline"),
            "the cue the chat-log path was dropping"
        );
    }

    /// `0x6d8907`-`0x6d8958`: a list repeating its group's counter within 60 s is stale; a newer
    /// counter, another group, a late list, or one with no group or counter is not, and the
    /// battleground's lists keep their own stamp.
    #[test]
    fn a_list_that_repeats_its_counter_within_a_minute_is_stale() {
        let mut g = GroupState::default();
        assert!(!g.list_is_stale(false, 0x1f, 5, 100.0), "the first list");
        assert!(g.list_is_stale(false, 0x1f, 5, 110.0), "the same counter");
        assert!(g.list_is_stale(false, 0x1f, 4, 110.0), "an older counter");
        assert!(!g.list_is_stale(false, 0x1f, 6, 110.0), "a newer counter");
        assert!(
            !g.list_is_stale(false, 0x1f, 6, 170.0),
            "a minute after the last"
        );
        assert!(!g.list_is_stale(false, 0x2f, 1, 171.0), "another group");
        assert!(
            !g.list_is_stale(true, 0x2f, 1, 172.0),
            "the battleground's own stamp"
        );
        assert!(g.list_is_stale(true, 0x2f, 1, 173.0));
        assert!(!g.list_is_stale(false, 0, 0, 174.0), "no group, no check");
        assert!(
            !g.list_is_stale(false, 0x2f, 0, 174.0),
            "no counter, no check"
        );
        g.leave_group();
        assert!(
            g.list_is_stale(false, 0x2f, 1, 175.0),
            "the stamp outlives the group"
        );
    }

    /// `0x6cbd93`: our own name matches in any case; a dungeon finder group (`[0xbd19a8]`) names a
    /// guide.
    #[test]
    fn a_dungeon_finder_group_names_a_guide_and_our_name_matches_in_any_case() {
        let mut g = GroupState::default();
        assert_eq!(
            g.apply_leader_changed("BENILLA", Some("Benilla")),
            vec![UiError::key("ERR_NEW_LEADER_YOU")]
        );
        g.lfg_restricted = true;
        assert_eq!(
            g.apply_leader_changed("benilla", Some("Benilla")),
            vec![UiError::key("ERR_NEW_GUIDE_YOU")]
        );
        assert_eq!(
            g.apply_leader_changed("Alice", Some("Benilla")),
            vec![UiError::s("ERR_NEW_GUIDE_S", "Alice")]
        );
        assert_eq!(
            g.apply_leader_changed("Alice", None),
            vec![UiError::s("ERR_NEW_GUIDE_S", "Alice")]
        );
    }

    /// `0x52c274`, `0x52d13e`, `0x52d840`, `0x52bca9`/`0x52bcf3`: `GetPartyLeaderIndex` reads the
    /// stored index plus one: 0 at game init, the leader's slot + 1 or 0 for us once the leader
    /// moves, and 1 after any clear-all, which an all-zero list's unmoved setter keeps.
    #[test]
    fn the_leader_index_is_stored_by_the_clear_all_and_a_moving_setter() {
        let mut g = GroupState::default();
        assert_eq!(g.leader_index, 0);
        let rows = || vec![member("Alice", 1), member("Bob", 2)];
        let _ = g.apply_list(0, 0, rows(), 2, None, Some(9));
        assert_eq!(g.leader_index, 2);
        let _ = g.apply_list(0, 0, rows(), 9, None, Some(9));
        assert_eq!(g.leader_index, 0, "we lead");
        let _ = g.clear_all();
        assert_eq!(g.leader_index, 1);
        let _ = g.apply_list(0, 0, Vec::new(), 0, None, Some(9));
        assert_eq!(
            g.leader_index, 1,
            "the all-zero list's setter does not move"
        );
        g.initialize_game();
        assert_eq!(g.leader_index, 0);
    }

    /// `0x6cbe40`: the disband line needs a held party slot, which a raid whose subgroup holds
    /// nobody else lacks.
    #[test]
    fn the_disband_line_needs_a_held_party_slot() {
        let mut g = GroupState::default();
        g.apply_list(
            1,
            0,
            vec![sub("Alice", 1, 1), sub("Bob", 2, 2)],
            1,
            None,
            None,
        );
        assert!(destroyed(&mut g).is_empty(), "alone in our subgroup");

        let mut g = GroupState::default();
        g.apply_list(1, 0, vec![sub("Alice", 1, 0)], 1, None, None);
        assert_eq!(destroyed(&mut g), vec![UiError::key("ERR_GROUP_DISBANDED")]);
    }

    /// Results 21 and 24 (`0x6cc131`, `0x6cc182`): the value's seconds as the rounded-up duration,
    /// a negative one as one second.
    #[test]
    fn the_boot_refusals_name_their_duration() {
        let get = |k: &str| {
            let text = match k {
                "ERR_PARTY_LFG_BOOT_COOLDOWN_S" => "wait %s",
                "ERR_PARTY_LFG_BOOT_NOT_ELIGIBLE_S" => "another %s",
                "INT_SPELL_DURATION_SEC" => "%d sec",
                "INT_SPELL_DURATION_MIN" => "%d min",
                "INT_SPELL_DURATION_HOURS" => "%d |4hour:hrs;",
                _ => return None,
            };
            Some(text.to_string())
        };
        let g = GroupState::default();
        let text = |result, value| {
            let line = g
                .apply_command_result(party_operation::INVITE, "Zed", result, value)
                .expect("a line");
            crate::windows::action::ui_error_text(&line, &get)
        };
        let cooldown = party_result::LFG_BOOT_COOLDOWN;
        assert_eq!(text(cooldown, 90), Some("wait 2 min".into()));
        assert_eq!(
            text(party_result::LFG_BOOT_NOT_ELIGIBLE, 3599),
            Some("another 1 |4hour:hrs;".into()),
            "sixty rounded-up minutes read as one hour"
        );
        assert_eq!(text(cooldown, 0), Some("wait 0 sec".into()));
        assert_eq!(text(cooldown, -7), Some("wait 1 sec".into()));
    }
}
