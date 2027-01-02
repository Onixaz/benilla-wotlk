//! The party and raid bindings. Each getter reads the group at the call through the lent view, one
//! narrow read as 12340's verbs read their cells: the scalar cells ([`GroupCells`]), the loot cells
//! ([`PartyLoot`]), a membership test ([`GroupMembership`]), one party slot or one raid row by
//! index; with no view lent, a fixture's [`PartyState`] ([`UiScript::set_party`]). The verbs send
//! inside their calls through a [`PartyRequest`]. Per-member game state is the unit snapshot under
//! `party1`..`party4` ([`super::unit::UnitState`]).
//!
//! The raid roster is one array, the player included, because the reference's count bounds the
//! very array `GetRaidRosterInfo` indexes: the wire's members, then ours (`0x6d900a`).

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{bool_or_default, chop_arg, ftol_arg, optional_string};
use super::{Model, ScriptValue};

/// One party member; everything else about them is the unit snapshot under their `partyN` token.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartyMemberInfo {
    pub name: String,
    /// The identity `UnitInParty` matches any token against; `0` never matches.
    pub guid: u64,
    /// The roster's online bit, which holds a ready check open (`0x57463e`, `0x574761`).
    pub online: bool,
}

/// One saved lockout from `SMSG_RAID_INSTANCE_INFO` (`0x501030`), with the `Map.dbc` and
/// `MapDifficulty.dbc` reads `GetSavedInstanceInfo` (`0x4ff2c0`) makes resolved by the app
/// ([`UiScript::set_saved_instances`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedInstanceInfo {
    /// The `Map.dbc` id, which `SetSavedInstanceExtend` sends back.
    pub map: u32,
    /// The `Map.dbc` name; `None` with no row, which answers the miss tuple.
    pub name: Option<String>,
    pub instance: u64,
    /// Seconds until the lockout resets, as the server sent them.
    pub reset: u32,
    /// The difficulty, stored 0-based and exposed 1-based.
    pub difficulty: u32,
    pub locked: bool,
    pub extended: bool,
    /// `Map.dbc` `InstanceType` is 2.
    pub is_raid: bool,
    /// The map's player cap over the difficulty.
    pub max_players: u32,
    /// The `MapDifficulty` row's difficulty string through `GetText`; empty with no row.
    pub difficulty_name: String,
}

/// One raid roster row, `GetRaidRosterInfo`'s fourteen returns in push order (`0x573690`). The
/// binding, not the row, applies the subgroup's +1, the offline zone and the master-looter test.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RaidMemberInfo {
    /// Return 1, from the name cache. Empty means not cached, which the reference answers with the
    /// miss tuple, as for an empty slot (`0x573690`).
    pub name: String,
    /// The identity `UnitInRaid` matches a token against; `0` never matches, as the reference's
    /// membership test rejects a zero guid (`0x60ca20`).
    pub guid: u64,
    /// Return 2, exposed as stored: 0 member, 1 assistant, 2 leader,
    /// the convention addons read (`ChatLog.lua:351-353`).
    pub rank: u32,
    /// Return 3, stored 0-based as the wire's `GroupMemberEntry::flags` bits 0-2 carry it; the
    /// binding exposes it 1-based.
    pub subgroup: u32,
    /// Return 4, `0` until an object or a stats packet carries it, as in the reference's third arm.
    pub level: u32,
    /// Return 5, the localized class name.
    pub class: Option<String>,
    /// Return 6, the class token (`"WARRIOR"`), the one unlocalized string.
    pub class_file: Option<String>,
    /// Return 7 while [`Self::online`]; offline, the binding pushes the `PLAYER_OFFLINE` global
    /// instead and never reads this.
    pub zone: Option<String>,
    /// Return 8, which also picks return 7's offline arm.
    pub online: bool,
    /// Return 9, unnamed: `1` for a streamed member whose health (`[obj+0x110 +0x40]`) is 0 or
    /// below, or an unstreamed one whose roster status (`[+0x18]`) has both `0x1` and `0x4`,
    /// vmangos's `ONLINE` and `DEAD`, from which the app fills it. Addons read it as `isDead`.
    pub ninth: bool,
    /// The member's assignment bits, main tank 0x2 and main assist 0x4: return 10's role and
    /// `GetPartyAssignment`'s source.
    pub assignments: u8,
    /// The LFG role bits, tank 0x2, healer 0x4, damage 0x8: returns 12 to 14.
    pub roles: u8,
}

/// A fixture's party and raid roster ([`UiScript::set_party`]), read where no view is lent; the
/// default is ungrouped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartyState {
    /// The other party members in `party1`..`party4` order, empty when ungrouped. The player is
    /// never in it, as in `SMSG_GROUP_LIST`; in a raid it is our own subgroup's slice.
    pub members: Vec<PartyMemberInfo>,
    /// `GetPartyLeaderIndex`: `0` the player, `1..=4` that `members` slot.
    pub leader_index: u32,
    /// The cached group-leader guid, `0` when ungrouped, fed from the wire rather than derived from
    /// [`Self::leader_index`]. `UnitIsPartyLeader` compares a resolved token's guid with it and,
    /// unlike `IsPartyLeader`, has no zero guard, so an unresolvable token answers `1` while solo.
    pub leader_guid: u64,
    /// The player's own guid, `0` out of world. With [`Self::leader_guid`] it is the ready-check
    /// timeout's leader gate, a bare guid compare, so a solo player never matches.
    pub own_guid: u64,
    /// The whole raid roster, 1-based for `GetRaidRosterInfo`, empty outside a raid. It includes
    /// the player, as the reference's array does, so `UnitInRaid("player")` answers `1`;
    /// `GetNumRaidMembers()` is its length.
    pub raid: Vec<RaidMemberInfo>,
    /// `GetLootMethod`'s method: `"freeforall"`, `"roundrobin"`, `"master"`, `"group"` or
    /// `"needbeforegreed"`. Empty, the default, reads as `"freeforall"`, the reference's answer
    /// before any group.
    pub loot_method: String,
    /// The master looter as a party index (`0` the player, `1..=4` a `members` slot),
    /// `GetLootMethod`'s second return.
    pub master_looter: Option<u32>,
    /// `GetLootThreshold`'s item quality, `2..=4` once grouped.
    pub loot_threshold: u32,
    /// The party's and the raid's real member counts: the group outside a battleground, which a
    /// battleground's list leaves as it was (`0x6d8d42`-`0x6d8d84`).
    pub real_party_members: u32,
    pub real_raid_members: u32,
    /// The real group's leader, which `IsRealPartyLeader` and `IsRealRaidLeader` compare with the
    /// player (`0x52cd30`, `0x573ab0`); 0 before any group.
    pub real_leader_guid: u64,
    /// The stored master looter's guid (`[0xbd1970]`), whatever the method: `GetLootMethod` reads
    /// it ungated (`0x52cde0`), `GetRaidRosterInfo`'s eleventh return under master loot alone
    /// (`0x573929`).
    pub loot_master_guid: u64,
    /// The party slots' assignment bits, as [`RaidMemberInfo::assignments`].
    pub member_assignments: [u8; 4],
    /// The loot opt-out flag (`[0xbd19a0]`), which `SetOptOutOfLoot` and the loot reset write
    /// (`0x52cb40`).
    pub opt_out_of_loot: bool,
}

/// The group's scalar cells at the call: the slot and row counts, the leaders and our own guid,
/// the real group's counts, the slots' assignment bits and the opt-out flag. No row is built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupCells {
    /// `GetNumPartyMembers`' seated slots (`0x52bd10`).
    pub party_count: usize,
    /// Party slot 1's guid, 0 when unseated: the ready-check leg's gate (`0x574889`).
    pub first_slot: u64,
    /// The raid roster's count (`[0xbeb608]`), our row included; 0 outside a raid.
    pub raid_count: usize,
    pub leader_index: u32,
    pub leader_guid: u64,
    pub own_guid: u64,
    pub real_party_members: u32,
    pub real_raid_members: u32,
    pub real_leader_guid: u64,
    /// Our own party assignment byte (`0xbd1988`).
    pub own_assignments: u8,
    pub member_assignments: [u8; 4],
    pub opt_out_of_loot: bool,
}

/// The stored loot cells (`[0xacc6c8]` method, `[0xbd1970]` looter, `[0xacc6cc]` threshold), as
/// `GetLootMethod` and `GetLootThreshold` read them (`0x52cd90`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartyLoot {
    /// The wire method id; party init writes 3, group loot (`0x52d178`).
    pub method: u32,
    /// The looter's party index, 0 for us, 1..=4 a slot, `None` for neither (`0x52cde0`).
    pub master_slot: Option<u32>,
    /// The looter's guid, whatever the method.
    pub master_guid: u64,
    /// Party init writes 2 (`0x52d18e`).
    pub threshold: u32,
}

impl Default for PartyLoot {
    fn default() -> Self {
        Self {
            method: 3,
            master_slot: None,
            master_guid: 0,
            threshold: 2,
        }
    }
}

/// `GetLootMethod`'s first return (`0x52cda1`): the five names by id, any other id `"ERROR!"`
/// (`0x52cdcb`).
pub(crate) fn loot_method_name(method: u32) -> &'static str {
    match method {
        0 => "freeforall",
        1 => "roundrobin",
        2 => "master",
        3 => "group",
        4 => "needbeforegreed",
        _ => "ERROR!",
    }
}

/// A guid's place in the group at the call: its party slot (0-based) and its raid row (0-based).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupMembership {
    pub party_slot: Option<usize>,
    pub raid_row: Option<usize>,
}

impl PartyState {
    /// The fixture's cells, as a lent view answers [`GroupCells`].
    pub(crate) fn cells(&self) -> GroupCells {
        GroupCells {
            party_count: self.members.len(),
            first_slot: self.members.first().map_or(0, |m| m.guid),
            raid_count: self.raid.len(),
            leader_index: self.leader_index,
            leader_guid: self.leader_guid,
            own_guid: self.own_guid,
            real_party_members: self.real_party_members,
            real_raid_members: self.real_raid_members,
            real_leader_guid: self.real_leader_guid,
            own_assignments: 0,
            member_assignments: self.member_assignments,
            opt_out_of_loot: self.opt_out_of_loot,
        }
    }

    /// The fixture's loot cells: its method by name, an empty one the init's group loot.
    pub(crate) fn loot(&self) -> PartyLoot {
        let method = match self.loot_method.as_str() {
            "" => 3,
            name => (0..5)
                .find(|&m| loot_method_name(m) == name)
                .unwrap_or(u32::MAX),
        };
        PartyLoot {
            method,
            master_slot: self.master_looter,
            master_guid: self.loot_master_guid,
            threshold: self.loot_threshold,
        }
    }

    /// The fixture's membership test.
    pub(crate) fn membership(&self, guid: u64) -> GroupMembership {
        if guid == 0 {
            return GroupMembership::default();
        }
        GroupMembership {
            party_slot: self.members.iter().position(|m| m.guid == guid),
            raid_row: self.raid.iter().position(|m| m.guid == guid),
        }
    }
}

/// A group verb's player argument, for the resolver (`0x520190`, typemask `0x10`, filter mode 5
/// in a party, 6 in a raid).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupQuery {
    /// The token or name as passed, which a miss line names (`0x52ddd5`).
    pub name: String,
    /// The resolver's exact-only flag (`0x815500`, default 0): the whole name, not its start.
    pub exact: bool,
    /// The token half's guid (`0x60abf0`), `None` when the name goes to the scan: a token that
    /// fails or names nobody.
    pub token: Option<u64>,
}

/// `name` past the resolver's token half: an empty one is the target there (`0x60b029`) and names
/// nobody to the scan.
pub(super) fn group_query(model: &super::Model, name: String, exact: bool) -> GroupQuery {
    let token = if name.is_empty() { "target" } else { &name };
    let token = model
        .resolve_token(token)
        .ok()
        .flatten()
        .filter(|&g| g != super::focus::NOBODY);
    GroupQuery { name, exact, token }
}

/// Outbound party and raid intents, drained by the app ([`UiScript::take_party_requests`]) into
/// the matching send.
#[derive(Clone, Debug, PartialEq)]
pub enum PartyRequest {
    /// `AcceptGroup([tank, healer, dps])` (`0x51ab20`): role bits 2, 4 and 8.
    Accept { roles: u32 },
    /// `DeclineGroup()`.
    Decline,
    /// `SetOptOutOfLoot(on)` (`0x52cf00`): `CMSG_OPT_OUT_OF_LOOT`.
    OptOutOfLoot(bool),
    /// `LeaveParty()`.
    Leave,
    /// `InviteUnit(name [, a, b, c])` (`0x51a6e0`): a name, and flag bits 2, 4, 8 from arguments 2-4.
    InviteUnit { name: String, flags: u32 },
    /// `UninviteUnit(unit [, reason])` (`0x51a7a0`): a token or name, "" the target; the reason.
    UninviteUnit { unit: String, reason: String },
    /// `PromoteToLeader(unit [, exact])` (`0x573e10`).
    PromoteToLeader(GroupQuery),
    /// `SetLootMethod(method [, master [, exact]])` (`0x52dc20`) past its gates: the wire method
    /// id, and for master loot the looter the app resolves and refuses (`0x52dda2`-`0x52ddd5`).
    /// The send carries the stored threshold (`0x52de1d`).
    LootMethod {
        method: u32,
        master: Option<GroupQuery>,
    },
    /// `SetLootThreshold(n)` (`0x52de60`) past its gates, `n` in 2..=6; the send carries the
    /// stored method and looter (`0x52defa`-`0x52df08`).
    LootThreshold(u32),
    /// `SetRaidTarget(unit, index)`: icon 1 to 8, or 0 to clear, on the guid the token named at
    /// the call (`0x574aee` -> `0x60c1c0`), never 0.
    SetRaidTarget { guid: u64, index: u8 },
    // ── The raid-management verbs ───────────────────────────────────────────────────────────
    /// `ConvertToRaid()`, leader only (`CMSG_GROUP_RAID_CONVERT`).
    ConvertToRaid,
    /// `SetRaidSubgroup(index, group)`, both 1-based. The wire (`CMSG_GROUP_CHANGE_SUB_GROUP`)
    /// takes a name and a 0-based subgroup, which the app resolves.
    SetSubgroup { index: u32, group: u32 },
    /// `SwapRaidSubgroup(index, other)`: trade two raid rows' subgroups
    /// (`CMSG_GROUP_SWAP_SUB_GROUP`, two names on the wire).
    SwapSubgroup { index: u32, other: u32 },
    /// `PromoteToAssistant(name [, exact])` / `DemoteAssistant(name [, exact])`
    /// (`CMSG_GROUP_ASSISTANT_LEADER`).
    AssistantLeader { member: GroupQuery, grant: bool },
    /// `SetPartyAssignment`/`ClearPartyAssignment` (`MSG_PARTY_ASSIGNMENT`, `0x6d7200`): 0 main
    /// tank, 1 main assist, set or clear, on the member's guid (0 with no name given).
    PartyAssignment {
        assignment: u8,
        set: bool,
        guid: u64,
    },
    /// `SetSavedInstanceExtend(index, extend)` (`CMSG_SET_SAVED_INSTANCE_EXTEND`, `0x50dc10`).
    SavedInstanceExtend {
        map: u32,
        difficulty: u32,
        extend: bool,
    },
    /// `SetSavedInstanceExtend`'s write to the 0-based lockout's flag (`0x50dc10`), ahead of its line.
    MarkSavedInstance { index: usize, extend: bool },
    /// `DoReadyCheck()`, past its gates (`MSG_RAID_READY_CHECK`, empty body, `0x5732b0`).
    ReadyCheckStart,
    /// `ConfirmReadyCheck(ready)` (`MSG_RAID_READY_CHECK`, one byte, `0x5740c0`).
    ReadyCheckAnswer(bool),
    /// The initiator's check closed (`MSG_RAID_READY_CHECK_FINISHED`, empty body, `0x573390`).
    ReadyCheckFinish,
    /// `RequestRaidInfo()` (`CMSG_REQUEST_RAID_INFO`).
    RequestRaidInfo,
    /// `SetDungeonDifficulty(n)` (`0x526050`), past its gates: the 0-based difficulty, which the
    /// app stores as the player's and the group's, then sends `MSG_SET_DUNGEON_DIFFICULTY`.
    SetDungeonDifficulty(u32),
    /// `SetRaidDifficulty(n)` (`0x5261a0`), past its gates: as the dungeon's, for the raid.
    SetRaidDifficulty(u32),
}

impl super::UiScript {
    /// A fixture's roster, read where no view is lent ([`Model::party`]).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_party(&mut self, state: PartyState) {
        self.model_mut().fixture_party = state;
    }

    /// A fixture's raid-target board, star to skull, read where no view is lent
    /// ([`Model::raid_targets`]).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_raid_targets(&mut self, board: [u64; 8]) {
        self.model_mut().fixture_raid_targets = board;
    }

    /// The roster update's ready-check leg (`0x574880`), run by the raid rebuild (`0x57568f`) with
    /// the rows it removed and the old roster's leader, and by the group list (`0x6d920f`) with the
    /// party slots it lost and the old party leader: no raid roster, no party slot 1 or a leader
    /// other than `old_leader` ends the check, preempted, whatever it held (`0x574889`-`0x5748be`,
    /// so a party's list always ends it, as in 12340); in a raid, an officer's running check that
    /// lost members closes once nobody online is pending (`0x5748da`-`0x57492d`).
    pub fn ready_check_roster_update(&mut self, removed: u32, old_leader: u64) {
        let lua = &self.lua().clone();
        let cells = self.model_ref().group_cells();
        if cells.raid_count == 0 || cells.first_slot == 0 || cells.leader_guid != old_leader {
            {
                let mut model = self.model_mut();
                model.ready_check.deadline = None;
                model.ready_check.initiator = 0;
            }
            // `0x5749bf`: the event fires before the timer is killed (`0x5749e7`).
            self.fire_event("READY_CHECK_FINISHED", vec![ScriptValue::Bool(true)]);
            self.model_mut().ready_check.timer = None;
            return;
        }
        let closed = {
            let mut model = self.model_mut();
            let model: &mut Model = &mut model;
            if model.ready_check.deadline.is_some()
                && removed != 0
                && officer(model, cells.own_guid)
                && !ready_check_pending_online(model)
            {
                ready_check_force_close(lua, model)
            } else {
                None
            }
        };
        if let Some(line) = closed {
            self.add_chat_text(0, line);
            // The close's send after its line (`0x573638`).
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::ReadyCheckFinish),
            );
        }
    }

    /// `MSG_RAID_READY_CHECK` (`0x574d50`): arms the 30 s deadline and stores the initiator. A
    /// raid officer, or a party's leader, flags every member pending but the initiator, who reads
    /// ready; the other members' ready bytes stand. The initiator adds `READY_CHECK_START` between
    /// the arm and the flags (`0x574dc4`). [`Self::ready_check_initiated`] follows once the
    /// initiator's name is known.
    pub fn ready_check_armed(&mut self, initiator: u64) {
        let lua = &self.lua().clone();
        let now = clock(lua);
        let start = {
            let mut model = self.model_mut();
            let own = model.group_cells().own_guid;
            let check = &mut model.ready_check;
            check.deadline = Some(now + READY_CHECK_SECONDS);
            check.initiator = initiator;
            (own != 0 && own == initiator).then(|| global_text(lua, "READY_CHECK_START"))
        };
        if let Some(line) = start {
            self.add_chat_text(0, line);
        }
        let mut model = self.model_mut();
        let model: &mut Model = &mut model;
        let cells = model.group_cells();
        let flags = if cells.raid_count == 0 {
            leads(&cells)
        } else {
            officer(model, cells.own_guid)
        };
        let members: Vec<u64> = roster(model).iter().map(|m| m.0).collect();
        let check = &mut model.ready_check;
        if flags {
            for guid in members.into_iter().filter(|&g| g != 0) {
                if guid == initiator {
                    check.pending.retain(|&g| g != guid);
                    if !check.ready.contains(&guid) {
                        check.ready.push(guid);
                    }
                } else if !check.pending.contains(&guid) {
                    check.pending.push(guid);
                }
            }
        }
    }

    /// The initiator's name landed (`0x5747d0`): `READY_CHECK(name, secondsLeft)` on every client
    /// (`0x574808`); anyone but the initiator then shows `ERR_RAID_LEADER_READY_CHECK_START_S`
    /// through the message display (`0x57482e`), and the initiator's client arms the 30 s timer in
    /// place of any it held (`0x574839`-`0x57486b`).
    pub fn ready_check_initiated(&mut self, name: &str) {
        let lua = &self.lua().clone();
        let now = clock(lua);
        {
            let mut model = self.model_mut();
            let check = &mut model.ready_check;
            let left = check.deadline.map_or(0, |d| (d - now).max(0.0) as i64);
            check.events.push((
                "READY_CHECK",
                vec![ScriptValue::Str(name.to_string()), ScriptValue::Int(left)],
            ));
        }
        self.fire_ready_check_events();
        // The initiator is compared after the event (`0x574810`-`0x574826`).
        let armed_at = clock(lua);
        let shown = {
            let mut model = self.model_mut();
            let own = model.group_cells().own_guid;
            let shown = own == 0 || own != model.ready_check.initiator;
            if !shown {
                model.ready_check.timer = Some(armed_at + READY_CHECK_SECONDS);
            }
            shown
        };
        if shown {
            let key = "ERR_RAID_LEADER_READY_CHECK_START_S";
            let text = global_text(lua, key).replacen("%s", name, 1);
            self.show_text(key, text);
        }
    }

    /// `MSG_RAID_READY_CHECK_CONFIRM` (`0x5744f0`): the member's pending flag clears and their
    /// ready byte is stored. A `0` adds `RAID_MEMBER_NOT_READY`, in a raid on the initiator's
    /// client alone (`0x574618`, `0x57472c`); then `READY_CHECK_CONFIRM(unit, ready)` fires per
    /// token naming the member (`0x574625`, `0x574739`), and the check closes once nobody online
    /// is pending (`0x5747b3`).
    pub fn ready_check_confirmed(&mut self, guid: u64, ready: bool) {
        let lua = &self.lua().clone();
        let not_ready = {
            let mut model = self.model_mut();
            let model: &mut Model = &mut model;
            let cells = model.group_cells();
            let raid = cells.raid_count != 0;
            let own = cells.own_guid;
            let Some((_, name, _)) = roster(model).into_iter().find(|m| m.0 == guid) else {
                return; // an unmatched guid writes nothing and fires nothing
            };
            let check = &mut model.ready_check;
            check.pending.retain(|&g| g != guid);
            check.ready.retain(|&g| g != guid);
            let mut line = None;
            if ready {
                check.ready.push(guid);
            } else if !name.is_empty() && (!raid || (own != 0 && own == check.initiator)) {
                let template = global_text(lua, "RAID_MEMBER_NOT_READY");
                line = Some(template.replacen("%s", &name, 1));
            }
            for token in model.tokens().tokens_naming(guid) {
                model.ready_check.events.push((
                    "READY_CHECK_CONFIRM",
                    vec![ScriptValue::Str(token), ScriptValue::Bool(ready)],
                ));
            }
            line
        };
        if let Some(line) = not_ready {
            self.add_chat_text(0, line);
        }
        self.fire_ready_check_events();
        let closed = {
            let mut model = self.model_mut();
            if ready_check_pending_online(&model) {
                None
            } else {
                ready_check_force_close(lua, &mut model)
            }
        };
        if let Some(line) = closed {
            self.add_chat_text(0, line);
            // The close's send after its line (`0x573638`).
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::ReadyCheckFinish),
            );
        }
    }

    /// `MSG_RAID_READY_CHECK_FINISHED` (`0x572560`): the check is over, not preempted.
    pub fn ready_check_finished(&mut self) {
        {
            let mut model = self.model_mut();
            let check = &mut model.ready_check;
            check.deadline = None;
            check.initiator = 0;
            check
                .events
                .push(("READY_CHECK_FINISHED", vec![ScriptValue::Bool(false)]));
        }
        self.fire_ready_check_events();
    }

    /// When the initiator's 30 s timer comes due on the `GetTime` clock (`[0xbeb628]`'s timer,
    /// armed at `0x57486b`), `None` with no timer.
    pub fn ready_check_timer_due(&self) -> Option<f64> {
        self.model_ref().ready_check.timer
    }

    /// The initiator's 30 s timer's callback (`0x573670`): the timer is gone, then the time check
    /// (`0x573390`) closes the check if its deadline passed.
    pub fn ready_check_tick(&mut self) {
        let lua = &self.lua().clone();
        let now = clock(lua);
        let closed = {
            let mut model = self.model_mut();
            model.ready_check.timer = None;
            ready_check_time(lua, &mut model, now)
        };
        if let Some(line) = closed {
            self.add_chat_text(0, line);
            // The close's send after its line (`0x573638`).
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::ReadyCheckFinish),
            );
        }
    }

    fn fire_ready_check_events(&mut self) {
        let events = std::mem::take(&mut self.model_mut().ready_check.events);
        for (event, args) in events {
            self.fire_event(event, args);
        }
    }

    /// Take the party verbs' requests a fixture recorded where no host state was lent, in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_party_requests(&mut self) -> Vec<PartyRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Party(request) => Some(request.clone()),
            _ => None,
        })
    }

    /// A fixture's saved lockouts, read where no view is lent ([`Model::saved_instances`]).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_saved_instances(&mut self, saved: Vec<SavedInstanceInfo>) {
        self.model_mut().fixture_saved_instances = saved;
    }
}

/// Whether the player leads the group. `IsRaidLeader` (`0x573a60`) and `IsPartyLeader` (`0x52ccd0`)
/// both compare the cached leader guid with the player's own and read no raid flag, so
/// `IsRaidLeader()` is true for a party leader.
fn leads_the_group(model: &Model) -> bool {
    // The nonzero leader guid against ours (`0x52ccd4`, `0x573a68`), whatever subgroup it is in.
    leads(&model.group_cells())
}

/// `GetRaidRosterInfo`'s fourteen values for one row, or the miss tuple for `None`: out of range,
/// an empty slot and a name-cache miss push `nil, 0, 1, 1` and ten `nil`s (`0x573690`). Takes the
/// row by value because every arm re-enters Lua.
fn raid_roster_info(
    lua: &Lua,
    row: Option<RaidMemberInfo>,
    loot_master: u64,
) -> mlua::Result<MultiValue> {
    let Some(m) = row else {
        let mut miss = vec![Value::Nil; 14];
        miss[1] = Value::Integer(0);
        miss[2] = Value::Integer(1);
        miss[3] = Value::Integer(1);
        return Ok(MultiValue::from_vec(miss));
    };
    let opt_str = |s: &Option<String>| match s {
        Some(s) => lua.create_string(s).map(Value::String),
        None => Ok(Value::Nil),
    };
    // Return 7: the zone while online, else the `PLAYER_OFFLINE` text (`0x573690`).
    let zone = if m.online {
        opt_str(&m.zone)?
    } else {
        Value::String(lua.create_string(super::get_text::global_text(lua, "PLAYER_OFFLINE"))?)
    };
    let flag = |b: bool| if b { Value::Integer(1) } else { Value::Nil };
    // Return 10: main tank outranks main assist.
    let role = if m.assignments & ASSIGNMENT_MAIN_TANK != 0 {
        Value::String(lua.create_string("MAINTANK")?)
    } else if m.assignments & ASSIGNMENT_MAIN_ASSIST != 0 {
        Value::String(lua.create_string("MAINASSIST")?)
    } else {
        Value::Nil
    };
    Ok(MultiValue::from_vec(vec![
        lua.create_string(&m.name).map(Value::String)?,
        Value::Integer(i64::from(m.rank)),
        Value::Integer(i64::from(m.subgroup) + 1),
        Value::Integer(i64::from(m.level)),
        opt_str(&m.class)?,
        opt_str(&m.class_file)?,
        zone,
        flag(m.online),
        flag(m.ninth),
        role,
        // Return 11: master loot names this member (`m_lootMethod == 2`).
        flag(loot_master != 0 && loot_master == m.guid),
        flag(m.roles & 0x2 != 0),
        flag(m.roles & 0x4 != 0),
        flag(m.roles & 0x8 != 0),
    ]))
}

/// `SetRaidTarget`'s index: a chopped `fistp` to a dword and its low byte (`0x574b21`-`0x574b24`),
/// so 264 is 8; past the dword the integer-indefinite pattern's low byte, 0.
fn raid_target_byte(n: f64) -> u8 {
    let t = n.trunc();
    if (-2_147_483_648.0..2_147_483_648.0).contains(&t) {
        t as i32 as u8
    } else {
        0
    }
}

/// A party verb's request, applied inside its call with the lent `World` (`0x51ab20`, `0x51a6e0`, `0x573e10`); with none lent it is a lost verb.
fn party_request(lua: &Lua, request: PartyRequest) {
    super::calls::make(lua, super::ScriptCall::Party(request));
}

/// A member's assignment bits: main tank, main assist.
pub(crate) const ASSIGNMENT_MAIN_TANK: u8 = 0x2;
pub(crate) const ASSIGNMENT_MAIN_ASSIST: u8 = 0x4;

/// The loot setters' gates (`0x52dc23`-`0x52dc68`, `0x52de63`-`0x52dea3`): message 0x50 with no
/// first party slot and no raid row, then 0x54 unless the leader is the active player; false
/// when one refused, before any argument is read.
fn loot_gate(lua: &Lua) -> bool {
    let refusal = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let cells = model.group_cells();
        if cells.party_count == 0 && cells.raid_count == 0 {
            Some("ERR_NOT_IN_GROUP")
        } else if cells.leader_guid != cells.own_guid {
            Some("ERR_NOT_LEADER")
        } else {
            None
        }
    };
    if let Some(key) = refusal {
        super::ui_errors::show_now(lua, key);
    }
    refusal.is_none()
}

/// Register the party and raid globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // GetNumPartyMembers() → the other members, never counting the player; 0 when ungrouped.
    g.set(
        "GetNumPartyMembers",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.group_cells().party_count as i64)
        })?,
    )?;

    // GetNumRaidMembers() → the raid roster's length, 0 outside a raid.
    g.set(
        "GetNumRaidMembers",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.group_cells().raid_count as i64)
        })?,
    )?;

    // GetRealNumPartyMembers() (`0x52c190`) and GetRealNumRaidMembers() (`0x572b80`).
    g.set(
        "GetRealNumPartyMembers",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(f64::from(model.group_cells().real_party_members))
        })?,
    )?;
    g.set(
        "GetRealNumRaidMembers",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(f64::from(model.group_cells().real_raid_members))
        })?,
    )?;

    // GetRaidRosterInfo(index) (`0x573690`) → name, rank, subgroup, level, class, fileName, zone,
    // online, isDead, role, isML, tank, healer, damage; its only raise is a non-number argument.
    g.set(
        "GetRaidRosterInfo",
        lua.create_function(|lua, index: Value| {
            let index = chop_arg(lua, index, "Usage: GetRaidRosterInfo(index)")?;
            let (row, loot_master) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                // One unsigned compare after the decrement catches 0 and below and one past the
                // count; a name-cache miss shares the miss arm.
                let row = usize::try_from(index.wrapping_sub(1))
                    .ok()
                    .and_then(|i| model.raid_row(i))
                    .filter(|m| !m.name.is_empty());
                // The master looter only under master loot (`0x573929`).
                let loot = model.party_loot();
                let master = if loot.method == 2 {
                    loot.master_guid
                } else {
                    0
                };
                (row, master)
            };
            raid_roster_info(lua, row, loot_master)
        })?,
    )?;

    // IsRaidLeader() → 1 or nil, true for a party leader too (`leads_the_group`).
    g.set(
        "IsRaidLeader",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if leads_the_group(&model) {
                Value::Integer(1)
            } else {
                Value::Nil
            })
        })?,
    )?;

    // GetPartyMember(id) → 1 for a filled 1-based slot, else nil.
    g.set(
        "GetPartyMember",
        lua.create_function(|lua, id: NumArg| {
            // `is-number` or the usage error, the inline cast's low dword less 1, tested unsigned
            // against 4 (`0x52c206`): past it the same usage error (`0x52c215`).
            const USAGE: &str = "Usage: GetPartyMember(1-4)";
            let id = super::binding_abi::chop_arg(lua, id, USAGE)? as u32;
            if id.wrapping_sub(1) >= 4 {
                return Err(mlua::Error::runtime(USAGE));
            }
            let id = i64::from(id);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let n = model.group_cells().party_count as i64;
            Ok(if id >= 1 && id <= n {
                Value::Integer(1)
            } else {
                Value::Nil
            })
        })?,
    )?;

    // GetPartyLeaderIndex() → 0 (the player leads) or 1..4 (that party slot leads).
    g.set(
        "GetPartyLeaderIndex",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(i64::from(model.group_cells().leader_index))
        })?,
    )?;

    // IsPartyLeader() → 1 when grouped and leading, else nil; the same predicate as IsRaidLeader.
    g.set(
        "IsPartyLeader",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if leads_the_group(&model) {
                Value::Integer(1)
            } else {
                Value::Nil
            })
        })?,
    )?;

    // IsRealPartyLeader() (`0x52cd30`) and IsRealRaidLeader() (`0x573ab0`): 1 when the player leads
    // the real group, the one outside a battleground, else nil. The party verb also refuses a zero
    // leader; the raid verb's bare compare matches nothing then either, as the player is never 0
    // in world.
    for name in ["IsRealPartyLeader", "IsRealRaidLeader"] {
        g.set(
            name,
            lua.create_function(|lua, _: MultiValue| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let p = model.group_cells();
                Ok(crate::script::binding_abi::flag(
                    p.real_leader_guid != 0 && p.real_leader_guid == p.own_guid,
                ))
            })?,
        )?;
    }

    // GetLootMethod() (`0x52cd90`) → the method, the master looter's party index (0 the player,
    // 1-4 a party slot) and its raid index (1-40), each nil when it has none.
    g.set(
        "GetLootMethod",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            // Never grouped, the cells read as party init wrote them: group loot (`0x52d178`).
            let loot = model.party_loot();
            let method = loot_method_name(loot.method);
            let master = match loot.master_slot {
                Some(idx) => Value::Integer(i64::from(idx)),
                None => Value::Nil,
            };
            // The looter's raid row, a membership test (`0x52cde0`).
            let raid_index = (loot.master_guid != 0)
                .then(|| model.group_membership(loot.master_guid).raid_row)
                .flatten()
                .map_or(Value::Nil, |i| Value::Integer(i as i64 + 1));
            Ok((
                Value::String(lua.create_string(method)?),
                master,
                raid_index,
            ))
        })?,
    )?;

    // GetLootThreshold() → the loot quality threshold.
    g.set(
        "GetLootThreshold",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(i64::from(model.party_loot().threshold))
        })?,
    )?;

    // GetOptOutOfLoot() (`0x52c2d0`): 1 while the client's opt-out flag `[0xbd19a0]` is set,
    // else nil.
    g.set(
        "GetOptOutOfLoot",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(super::binding_abi::flag(
                model.group_cells().opt_out_of_loot,
            ))
        })?,
    )?;

    // SetOptOutOfLoot(on) (`0x52cf00`): the send, then its system line.
    g.set(
        "SetOptOutOfLoot",
        lua.create_function(|lua, on: Value| {
            let on = on.as_boolean().unwrap_or(!on.is_nil());
            let key = if on {
                "OPT_OUT_LOOT_TOGGLE_ON"
            } else {
                "OPT_OUT_LOOT_TOGGLE_OFF"
            };
            let line = lua.globals().get::<String>(key).unwrap_or_default();
            {
                let mut model = crate::script::model_mut_of(lua);
                // The flag's write is the request's, at the call (`0x52cb40`); with no view lent, a
                // fixture keeps it.
                if super::read_live(|l| l.group_cells()).flatten().is_none() {
                    model.fixture_party.opt_out_of_loot = on;
                }
                drop(model);
                super::calls::make(
                    lua,
                    super::ScriptCall::Party(PartyRequest::OptOutOfLoot(on)),
                );
            }
            // The system line through the chat add inside the call (`0x52cf54`).
            super::ui_errors::add_chat_text(lua, 0, &line);
            Ok(())
        })?,
    )?;

    // The party verbs queue a `PartyRequest` and return nothing.
    g.set(
        "AcceptGroup",
        lua.create_function(|lua, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let mut roles = 0;
            for (i, bit) in [(0, 2), (1, 4), (2, 8)] {
                if bool_or_default(args.get(i), false) {
                    roles |= bit;
                }
            }
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::Accept { roles }),
            );
            Ok(())
        })?,
    )?;
    g.set(
        "DeclineGroup",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Party(PartyRequest::Decline));
            Ok(())
        })?,
    )?;
    g.set(
        "LeaveParty",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Party(PartyRequest::Leave));
            Ok(())
        })?,
    )?;
    // InviteUnit (`0x51a6e0`): no name sends nothing, past 48 bytes raises.
    g.set(
        "InviteUnit",
        lua.create_function(|lua, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            let Some(name) = args.first().and_then(|v| optional_string(lua, v)) else {
                return Ok(());
            };
            if name.len() > 48 {
                return Err(mlua::Error::runtime("Name too long"));
            }
            let mut flags = 0;
            for (i, bit) in [(1, 2), (2, 4), (3, 8)] {
                if bool_or_default(args.get(i), false) {
                    flags |= bit;
                }
            }
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::InviteUnit { name, flags }),
            );
            Ok(())
        })?,
    )?;
    // UninviteUnit (`0x51a7a0`): the reason cut to 64 characters.
    g.set(
        "UninviteUnit",
        lua.create_function(|lua, (unit, reason): (Value, Value)| {
            // Ahead of the arguments (`0x51a7cf`).
            if !super::taint::hardware_event_allows(lua) {
                return Ok(());
            }
            let unit = optional_string(lua, &unit).unwrap_or_default();
            let reason: String = optional_string(lua, &reason)
                .unwrap_or_default()
                .chars()
                .take(64)
                .collect();
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::UninviteUnit { unit, reason }),
            );
            Ok(())
        })?,
    )?;
    // PromoteToLeader(unit [, exact]) (`0x573e10`): a non-string raises the usage error.
    g.set(
        "PromoteToLeader",
        lua.create_function(|lua, (unit, exact): (Value, Value)| {
            let Some(unit) = optional_string(lua, &unit) else {
                return Err(mlua::Error::runtime("Usage: PromoteToLeader(name)"));
            };
            let exact = bool_or_default(Some(&exact), false);
            let member = group_query(&crate::script::model_mut_of(lua), unit, exact);
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::PromoteToLeader(member)),
            );
            Ok(())
        })?,
    )?;
    // SetLootMethod("method" [, master [, exact]]) (`0x52dc20`).
    g.set(
        "SetLootMethod",
        lua.create_function(|lua, args: MultiValue| {
            if !loot_gate(lua) {
                return Ok(());
            }
            let mut args = args.into_iter();
            let method = args.next().unwrap_or(Value::Nil);
            let Some(method) = optional_string(lua, &method) else {
                return Err(mlua::Error::runtime(
                    "Usage: SetLootMethod(\"method\" [,master])",
                ));
            };
            // The five names without case (`0x52dcbb`-`0x52dd1e`), anything else an error (`0x52de43`).
            let method = [
                "freeforall",
                "roundrobin",
                "master",
                "group",
                "needbeforegreed",
            ]
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&method))
            .ok_or_else(|| mlua::Error::runtime("Invalid loot method"))?
                as u32;
            let mut master = None;
            if method == 2 {
                // An absent or empty name refuses with 0xfc (`0x52dde8`).
                let name = args.next().unwrap_or(Value::Nil);
                let Some(name) = optional_string(lua, &name).filter(|n| !n.is_empty()) else {
                    super::ui_errors::show_now(lua, "ERR_SPECIFY_MASTER_LOOTER");
                    return Ok(());
                };
                let exact = bool_or_default(args.next().as_ref(), false);
                master = Some(group_query(&crate::script::model_mut_of(lua), name, exact));
            }
            party_request(lua, PartyRequest::LootMethod { method, master });
            Ok(())
        })?,
    )?;
    // SetLootThreshold(threshold) (`0x52de60`).
    g.set(
        "SetLootThreshold",
        lua.create_function(|lua, n: Value| {
            if !loot_gate(lua) {
                return Ok(());
            }
            let n = ftol_arg(lua, n, "Usage: SetLooThreshold(threshold)")? as u32;
            // 2..=6, an unsigned compare past 2 (`0x52deec`), else an error (`0x52df27`).
            if n.wrapping_sub(2) > 4 {
                return Err(mlua::Error::runtime(
                    "SetLootThreshold(): threshold must be between 2 and 6",
                ));
            }
            party_request(lua, PartyRequest::LootThreshold(n));
            Ok(())
        })?,
    )?;
    // SetRaidTarget(unit, index) is the engine verb. `SetRaidTargetIcon` is FrameXML's toggle
    // around it (`TargetFrame.lua:486`), and `TargetFrame.lua:488`, `:490` and `Bindings.xml:1160`
    // call it bare.
    g.set(
        "SetRaidTarget",
        lua.create_function(|lua, (unit, index): (Value, Value)| {
            const USAGE: &str = "Usage: SetRaidTarget(unit, index)";
            // A string, then a number, else the usage error (`0x574abd`, `0x574ad0`, `0x574cde`).
            let Some(unit) = optional_string(lua, &unit) else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let Some(index) = lua.coerce_number(index)? else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let index = raid_target_byte(index);
            let model = crate::script::model_mut_of(lua);
            // The general token resolve with no target default (`0x574aee` -> `0x60c1c0`).
            let guid = model.token_guid(&unit).unwrap_or(0);
            // A token naming no unit returns before anything else (`0x574afe`).
            if guid == 0 {
                return Ok(());
            }
            drop(model);
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::SetRaidTarget { guid, index }),
            );
            Ok(())
        })?,
    )?;

    // IsRaidOfficer() (`0x573b00`) → 1 when our own raid row holds a rank, else nil.
    g.set(
        "IsRaidOfficer",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let own = model.group_cells().own_guid;
            let officer = own != 0 && officer(&model, own);
            Ok(if officer {
                Value::Integer(1)
            } else {
                Value::Nil
            })
        })?,
    )?;

    // ── The raid-management verbs ────────────────────────────────────────────
    // Each only marshals its arguments into a client call or a send (`PromoteToAssistant`
    // `0x573ef0`, `RequestRaidInfo` `0x500be0`), so the verbs here queue a request.
    g.set(
        "ConvertToRaid",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Party(PartyRequest::ConvertToRaid));
            Ok(())
        })?,
    )?;
    // SetRaidSubgroup(index, group) / SwapRaidSubgroup(index, other), the drag's two drops: a
    // non-number raises the usage error rather than queueing a zero.
    g.set(
        "SetRaidSubgroup",
        lua.create_function(|lua, (index, group): (Value, Value)| {
            let index = chop_arg(lua, index, "Usage: SetRaidSubgroup(index, group)")?;
            let group = chop_arg(lua, group, "Usage: SetRaidSubgroup(index, group)")?;
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::SetSubgroup {
                    index: index.max(0) as u32,
                    group: group.max(0) as u32,
                }),
            );
            Ok(())
        })?,
    )?;
    g.set(
        "SwapRaidSubgroup",
        lua.create_function(|lua, (index, other): (Value, Value)| {
            let index = chop_arg(lua, index, "Usage: SwapRaidSubgroup(index1, index2)")?;
            let other = chop_arg(lua, other, "Usage: SwapRaidSubgroup(index1, index2)")?;
            super::calls::make(
                lua,
                super::ScriptCall::Party(PartyRequest::SwapSubgroup {
                    index: index.max(0) as u32,
                    other: other.max(0) as u32,
                }),
            );
            Ok(())
        })?,
    )?;
    // PromoteToAssistant / DemoteAssistant(name [, exact]) (`0x573ef0`, `0x573fd0`).
    for (binding, grant, usage) in [
        (
            "PromoteToAssistant",
            true,
            "Usage: PromoteToAssistant(name)",
        ),
        ("DemoteAssistant", false, "Usage: DemoteAssistant(name)"),
    ] {
        g.set(
            binding,
            lua.create_function(move |lua, (name, exact): (Value, Value)| {
                let Some(name) = optional_string(lua, &name) else {
                    return Err(mlua::Error::runtime(usage));
                };
                let exact = bool_or_default(Some(&exact), false);
                let member = group_query(&crate::script::model_mut_of(lua), name, exact);
                super::calls::make(
                    lua,
                    super::ScriptCall::Party(PartyRequest::AssistantLeader { member, grant }),
                );
                Ok(())
            })?,
        )?;
    }
    // DoReadyCheck() (`0x5740b0` -> `0x5732b0`): a party's leader or a raid officer, with no check
    // still running, sends the start; the server's echo arms and flags it.
    g.set(
        "DoReadyCheck",
        lua.create_function(|lua, ()| {
            let now = clock(lua);
            let model = crate::script::model_mut_of(lua);
            let cells = model.group_cells();
            let may = if cells.raid_count == 0 {
                cells.party_count != 0 && leads(&cells)
            } else {
                officer(&model, cells.own_guid) || leads(&cells)
            };
            if !may {
                return Ok(());
            }
            if model.ready_check.deadline.is_some_and(|d| now < d) {
                drop(model);
                crate::script::ui_errors::show_now(lua, "ERR_READY_CHECK_IN_PROGRESS");
                return Ok(());
            }
            drop(model);
            super::calls::make(lua, super::ScriptCall::Party(PartyRequest::ReadyCheckStart));
            Ok(())
        })?,
    )?;
    // GetReadyCheckStatus(unit) (`0x574180`): nil unless a check is armed and unexpired and the
    // player leads the party (`0x57426e`) or holds raid rank (`0x5741d1`); then the initiator reads
    // "ready", a pending member "waiting", one whose answer was ready "ready", the rest "notready".
    // In a party the player, who is no `partyN` slot, reads only as the initiator (`0x5742d1`).
    g.set(
        "GetReadyCheckStatus",
        lua.create_function(|lua, token: Option<String>| {
            let now = clock(lua);
            let model = crate::script::model_mut_of(lua);
            let guid = token
                .as_deref()
                .and_then(|t| model.unit(t))
                .map_or(0, |u| u.guid);
            let cells = model.group_cells();
            let at = model.group_membership(guid);
            let check = &model.ready_check;
            let armed = check.deadline.is_some_and(|d| now < d);
            let status = if cells.raid_count == 0 {
                let member = at.party_slot.is_some();
                match (cells.party_count != 0 && leads(&cells) && armed, member) {
                    (false, _) => None,
                    (true, false) => (guid != 0 && guid == check.initiator).then_some("ready"),
                    (true, true) => Some(ready_check_answer(check, guid)),
                }
            } else {
                let member = at.raid_row.is_some();
                (officer(&model, cells.own_guid) && armed && member)
                    .then(|| ready_check_answer(check, guid))
            };
            Ok(status)
        })?,
    )?;
    // GetReadyCheckTimeLeft() (`0x572c80`): whole seconds to the deadline, 0 ungrouped or idle.
    g.set(
        "GetReadyCheckTimeLeft",
        lua.create_function(|lua, ()| {
            let now = clock(lua);
            let model = crate::script::model_mut_of(lua);
            if roster(&model).is_empty() {
                return Ok(0);
            }
            Ok(model
                .ready_check
                .deadline
                .map_or(0, |d| (d - now).max(0.0) as i64))
        })?,
    )?;
    // ConfirmReadyCheck(ready) (`0x5740c0`): grouped, with a check armed and unexpired, sends the
    // answer; its argument reads as truth, and the No button passes none.
    g.set(
        "ConfirmReadyCheck",
        lua.create_function(|lua, ready: Value| {
            let now = clock(lua);
            let ready = bool_or_default(Some(&ready), false);
            let model = crate::script::model_mut_of(lua);
            let grouped = !roster(&model).is_empty();
            if grouped && model.ready_check.deadline.is_some_and(|d| now < d) {
                drop(model);
                super::calls::make(
                    lua,
                    super::ScriptCall::Party(PartyRequest::ReadyCheckAnswer(ready)),
                );
            }
            Ok(())
        })?,
    )?;
    g.set(
        "RequestRaidInfo",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Party(PartyRequest::RequestRaidInfo));
            Ok(())
        })?,
    )?;

    // GetNumSavedInstances() (`0x4fca50`) / GetSavedInstanceInfo(index) (`0x4ff2c0`): ten values;
    // past the list or with no `Map.dbc` row, nil, 0, nil, 0, false, false, 0, false, 0, "".
    g.set(
        "GetNumSavedInstances",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.saved_instances(lua).len() as i64)
        })?,
    )?;
    g.set(
        "GetSavedInstanceInfo",
        lua.create_function(|lua, index: Value| {
            let index = chop_arg(lua, index, "Usage: GetSavedInstanceInfo(index)")?;
            let row = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let saved = model.saved_instances(lua);
                usize::try_from(index.wrapping_sub(1))
                    .ok()
                    .and_then(|i| saved.get(i))
                    .filter(|r| r.name.is_some())
                    .cloned()
            };
            let Some(r) = row else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Integer(0),
                    Value::Nil,
                    Value::Integer(0),
                    Value::Boolean(false),
                    Value::Boolean(false),
                    Value::Integer(0),
                    Value::Boolean(false),
                    Value::Integer(0),
                    Value::String(lua.create_string("")?),
                ]));
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(r.name.as_deref().unwrap_or_default())?),
                Value::Integer((r.instance & 0xFFFF_FFFF) as i64),
                Value::Integer(i64::from(r.reset)),
                Value::Integer(i64::from(r.difficulty) + 1),
                Value::Boolean(r.locked),
                Value::Boolean(r.extended),
                Value::Integer((r.instance >> 32) as i64),
                Value::Boolean(r.is_raid),
                Value::Integer(i64::from(r.max_players)),
                Value::String(lua.create_string(&r.difficulty_name)?),
            ]))
        })?,
    )?;
    // SetSavedInstanceExtend(index, extend) (`0x50dc10`): stores the flag, prints the lock line
    // as system chat and sends the request; an index past the list does nothing.
    g.set(
        "SetSavedInstanceExtend",
        lua.create_function(|lua, (index, extend): (Value, Value)| {
            const USAGE: &str = "Usage: SetSavedInstanceExtend(index, extend)";
            let Value::Boolean(extend) = extend else {
                return Err(mlua::Error::RuntimeError(USAGE.into()));
            };
            let index = chop_arg(lua, index, USAGE)?;
            let template = super::get_text::global_text(
                lua,
                if extend {
                    "RAID_INSTANCE_LOCK_EXTENDED"
                } else {
                    "RAID_INSTANCE_LOCK_NOT_EXTENDED"
                },
            );
            let with_difficulty = super::get_text::global_text(lua, "DUNGEON_NAME_WITH_DIFFICULTY");
            let Some(slot) = usize::try_from(index.wrapping_sub(1)).ok() else {
                return Ok(());
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let saved = model.saved_instances(lua);
            let fixture = matches!(saved, std::borrow::Cow::Borrowed(_));
            let Some(row) = saved.get(slot).cloned() else {
                return Ok(());
            };
            drop(saved);
            drop(model);
            // The row's flag first (`0x50dc10`), in the client's list inside the call; with no
            // view lent, a fixture's.
            if fixture {
                if let Some(r) = crate::script::model_mut_of(lua)
                    .fixture_saved_instances
                    .get_mut(slot)
                {
                    r.extended = extend;
                }
            }
            party_request(
                lua,
                PartyRequest::MarkSavedInstance {
                    index: slot,
                    extend,
                },
            );
            // The map name with difficulty (`0x4fe070`): "Name (difficulty)" when the row has one.
            let name = row.name.clone().unwrap_or_default();
            let shown = if row.difficulty_name.is_empty() {
                name
            } else {
                crate::strings::fill(
                    &with_difficulty,
                    &[
                        crate::strings::Arg::S(&name),
                        crate::strings::Arg::S(&row.difficulty_name),
                    ],
                )
            };
            let request = PartyRequest::SavedInstanceExtend {
                map: row.map,
                difficulty: row.difficulty,
                extend,
            };
            let line = crate::strings::fill(&template, &[crate::strings::Arg::S(&shown)]);
            // The lock line through the chat add inside the call (`0x50dd24`), then the send
            // (`0x50dd8d`).
            super::ui_errors::add_chat_text(lua, 0, &line);
            party_request(lua, request);
            Ok(())
        })?,
    )?;

    // SetRaidRosterSelection(index) / GetRaidRosterSelection(): a client-side cursor; the
    // reference's writes a global and sends nothing.
    g.set(
        "SetRaidRosterSelection",
        lua.create_function(|lua, index: Value| {
            let index = chop_arg(lua, index, "Usage: SetRaidRosterSelection(index)")?;
            let mut model = crate::script::model_mut_of(lua);
            model.raid_selection = i64::from(index);
            Ok(())
        })?,
    )?;
    g.set(
        "GetRaidRosterSelection",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.raid_selection)
        })?,
    )?;

    Ok(())
}

/// The ready-check deadline, `0x7530` ms after the arm.
const READY_CHECK_SECONDS: f64 = 30.0;

/// The ready-check state: the armed deadline (`[0xbeb61c]`), the initiator (`[0xbeb620]`), the
/// close timer, the members' pending flags and ready bytes (a raid row's `+0x320`/`+0x324`, a party slot's
/// `0x572450`/`0x572470`), and the lines and events not yet handed out. Outside [`PartyState`]
/// because a roster push replaces that and this survives it.
#[derive(Debug, Default)]
pub(crate) struct ReadyCheckState {
    pub(crate) deadline: Option<f64>,
    /// When the initiator's close timer comes due (`[0xbeb628]`), `None` with none armed.
    pub(crate) timer: Option<f64>,
    pub(crate) initiator: u64,
    pub(crate) pending: Vec<u64>,
    /// The members whose last ready byte was non-zero.
    pub(crate) ready: Vec<u64>,
    events: Vec<(&'static str, Vec<ScriptValue>)>,
}

/// A rostered member's `GetReadyCheckStatus` answer in an armed check (`0x574216`-`0x574233`).
fn ready_check_answer(check: &ReadyCheckState, guid: u64) -> &'static str {
    if guid == check.initiator {
        "ready"
    } else if check.pending.contains(&guid) {
        "waiting"
    } else if check.ready.contains(&guid) {
        "ready"
    } else {
        "notready"
    }
}

/// `GetTime()`'s clock, the session seconds `UiScript::tick` advances.
fn clock(lua: &Lua) -> f64 {
    crate::script::clock::now(lua)
}

/// A `GetText` string by key, empty when the global is missing.
fn global_text(lua: &Lua, key: &str) -> String {
    lua.globals().get::<String>(key).unwrap_or_default()
}

/// The group the check walks: the raid roster in a raid, else the party slots, as
/// `(guid, name, online)`.
fn roster(model: &Model) -> Vec<(u64, String, bool)> {
    let cells = model.group_cells();
    if cells.raid_count == 0 {
        (0..cells.party_count)
            .filter_map(|i| model.party_slot(i))
            .map(|m| (m.guid, m.name, m.online))
            .collect()
    } else {
        (0..cells.raid_count)
            .filter_map(|i| model.raid_row(i))
            .map(|m| (m.guid, m.name, m.online))
            .collect()
    }
}

/// The player leads the group, a bare guid compare.
fn leads(cells: &GroupCells) -> bool {
    cells.own_guid != 0 && cells.own_guid == cells.leader_guid
}

/// The player's raid row has rank, assistant or leader (`0x574df4`): our row alone is built.
pub(crate) fn officer(model: &Model, own: u64) -> bool {
    model
        .group_membership(own)
        .raid_row
        .and_then(|i| model.raid_row(i))
        .is_some_and(|m| m.rank > 0)
}

/// The close (`0x573390`): only on the initiator's client, once the deadline passed,
/// the check disarms and composes one system line, the pending members' names as
/// `RAID_MEMBERS_AFK`, else `READY_CHECK_ALL_READY` when nobody answered not ready, else
/// `READY_CHECK_FINISHED`, which the caller adds once it lets go of the model (`0x5735bc`,
/// `0x573602`); then the finish goes to the server (`0x573638`), whose echo fires the event.
#[must_use]
fn ready_check_time(lua: &Lua, model: &mut Model, now: f64) -> Option<String> {
    let check = &model.ready_check;
    let own = model.group_cells().own_guid;
    if !check.deadline.is_some_and(|d| now >= d) || check.initiator == 0 || own != check.initiator {
        return None;
    }
    let members = roster(model);
    let check = &mut model.ready_check;
    // The close kills its timer (`0x5733fe`), then disarms (`0x573416`).
    check.timer = None;
    check.deadline = None;
    // A pending member whose name is not cached is skipped.
    let names: Vec<&str> = members
        .iter()
        .filter(|m| check.pending.contains(&m.0) && !m.1.is_empty())
        .map(|m| m.1.as_str())
        .collect();
    let all_ready = members.iter().all(|m| check.ready.contains(&m.0));
    let text = if !names.is_empty() {
        global_text(lua, "RAID_MEMBERS_AFK").replacen("%s", &names.join(", "), 1)
    } else if all_ready {
        global_text(lua, "READY_CHECK_ALL_READY")
    } else {
        global_text(lua, "READY_CHECK_FINISHED")
    };
    // The send goes after the line (`0x573638`): the caller adds the line, then makes the call.
    Some(text)
}

/// The close test (`0x57463e`, `0x574761`): a member holds the check open only while pending
/// and online.
fn ready_check_pending_online(model: &Model) -> bool {
    roster(model)
        .iter()
        .any(|m| m.2 && model.ready_check.pending.contains(&m.0))
}

/// The force-close sites: an armed deadline becomes `now - 1` and the check closes at once,
/// handing back the close's line for the caller to add.
#[must_use]
fn ready_check_force_close(lua: &Lua, model: &mut Model) -> Option<String> {
    model.ready_check.deadline?;
    let now = model.now;
    model.ready_check.deadline = Some(now - 1.0);
    ready_check_time(lua, model, now)
}

#[cfg(test)]
mod tests {
    use crate::script::{
        GroupQuery, PartyMemberInfo, PartyRequest, PartyState, RaidMemberInfo, UiScript,
    };

    fn two_member_party() -> PartyState {
        PartyState {
            members: vec![
                PartyMemberInfo {
                    name: "Alice".into(),
                    guid: 0xA11CE,
                    online: true,
                },
                PartyMemberInfo {
                    name: "Bob".into(),
                    guid: 0xB0B,
                    online: true,
                },
            ],
            leader_index: 1, // Alice (party1) leads
            leader_guid: 0xA11CE,
            own_guid: 0x5E1F,
            raid: Vec::new(),
            loot_method: "group".into(),
            master_looter: None,
            loot_threshold: 2,
            real_party_members: 0,
            real_raid_members: 0,
            real_leader_guid: 0,
            loot_master_guid: 0,
            member_assignments: [0; 4],
            opt_out_of_loot: false,
        }
    }

    #[test]
    fn read_natives_report_the_pushed_roster() {
        let mut s = UiScript::new().unwrap();
        s.set_party(two_member_party());

        assert_eq!(s.eval::<i64>("return GetNumPartyMembers()").unwrap(), 2);
        assert_eq!(s.eval::<i64>("return GetNumRaidMembers()").unwrap(), 0);
        assert_eq!(s.eval::<i64>("return GetPartyMember(1)").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return GetPartyMember(2)").unwrap(), 1);
        assert!(s.eval::<bool>("return GetPartyMember(3) == nil").unwrap());
        assert!(s.eval::<bool>("return GetPartyMember(4) == nil").unwrap());
        // The inline cast keeps the low dword: 2^32 + 1 is member 1, where `_ftol2` would give
        // 0x80000000 and raise.
        assert_eq!(s.eval::<i64>("return GetPartyMember(2^32 + 1)").unwrap(), 1);
        // Past 1..4 the usage error, as a non-number (`0x52c215` -> `0x52c255`).
        for bad in ["0", "-1", "5", "0/0", "2^31", "'x'"] {
            let e = s
                .eval::<mlua::Value>(&format!("return GetPartyMember({bad})"))
                .unwrap_err()
                .to_string();
            assert!(e.contains("Usage: GetPartyMember(1-4)"), "{bad}: {e}");
        }
        assert_eq!(s.eval::<i64>("return GetPartyLeaderIndex()").unwrap(), 1);
        assert!(s.eval::<bool>("return IsPartyLeader() == nil").unwrap());
        let (method, master) = s
            .eval::<(String, Option<i64>)>("return GetLootMethod()")
            .unwrap();
        assert_eq!(method, "group");
        assert_eq!(master, None);
        assert_eq!(s.eval::<i64>("return GetLootThreshold()").unwrap(), 2);
    }

    #[test]
    fn is_party_leader_reports_when_the_player_leads() {
        let mut s = UiScript::new().unwrap();
        let mut party = two_member_party();
        party.leader_index = 0; // the player leads
        party.leader_guid = party.own_guid;
        s.set_party(party);
        assert_eq!(s.eval::<i64>("return IsPartyLeader()").unwrap(), 1);
    }

    #[test]
    fn get_loot_method_reports_the_assigned_master() {
        let mut s = UiScript::new().unwrap();
        let mut party = two_member_party();
        party.loot_method = "master".into();
        party.master_looter = Some(2); // Bob (party2)
        s.set_party(party);
        let (method, master) = s.eval::<(String, i64)>("return GetLootMethod()").unwrap();
        assert_eq!(method, "master");
        assert_eq!(master, 2);
    }

    #[test]
    fn empty_state_reports_the_solo_player_shape() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetNumPartyMembers()").unwrap(), 0);
        assert!(s.eval::<bool>("return GetPartyMember(1) == nil").unwrap());
        assert!(s.eval::<bool>("return IsPartyLeader() == nil").unwrap());
        let (method, master) = s
            .eval::<(String, Option<i64>)>("return GetLootMethod()")
            .unwrap();
        // Never grouped reads party init's cells, group loot (`0x52d178`).
        assert_eq!(method, "group");
        assert_eq!(master, None);
    }

    // ── The raid trio (`UnitInRaid`, `GetRaidRosterInfo`, `IsRaidLeader`) ────────────────────

    fn raider(name: &str, guid: u64) -> crate::script::RaidMemberInfo {
        crate::script::RaidMemberInfo {
            name: name.into(),
            guid,
            rank: 0,
            subgroup: 0,
            level: 60,
            class: Some("Warrior".into()),
            class_file: Some("WARRIOR".into()),
            zone: Some("Molten Core".into()),
            online: true,
            ninth: false,
            assignments: 0,
            roles: 0,
        }
    }

    fn ten_player_raid() -> PartyState {
        let mut raid: Vec<crate::script::RaidMemberInfo> = (0u64..10)
            .map(|i| raider(&format!("Raider{i}"), 0x100 + i))
            .collect();
        raid[0].rank = 2; // the leader
        raid[0].name = "Me".into();
        raid[3].subgroup = 1; // stored 0-based, exposed 2
        PartyState {
            raid,
            ..Default::default()
        }
    }

    /// Every return site in `0x573690` pushes fourteen, the miss arm included.
    #[test]
    fn get_raid_roster_info_returns_fourteen_values_on_every_path() {
        let mut s = UiScript::new().unwrap();
        s.set_party(ten_player_raid());

        for index in ["1", "10", "0", "-1", "41", "9999"] {
            assert_eq!(
                s.arity(&format!("GetRaidRosterInfo({index})")).unwrap(),
                14,
                "index {index} must still be a fourteen-value answer"
            );
        }
        let s = UiScript::new().unwrap();
        assert_eq!(s.arity("GetRaidRosterInfo(1)").unwrap(), 14);
    }

    /// The miss arm pushes `nil, 0, 1, 1` and ten nils (`0x573690`).
    #[test]
    fn get_raid_roster_info_misses_with_the_fixed_tuple() {
        let mut s = UiScript::new().unwrap();
        s.set_party(ten_player_raid());
        let miss = "local a,b,c,d,e,f,g,h,i = GetRaidRosterInfo(99) \
                    return a == nil, b, c, d, e == nil, f == nil, g == nil, h == nil, i == nil";
        let (a, b, c, d, e, f, g, h, i): (bool, i64, i64, i64, bool, bool, bool, bool, bool) =
            s.eval(miss).unwrap();
        assert!(a, "name is nil");
        assert_eq!(
            (b, c, d),
            (0, 1, 1),
            "rank 0, subgroup 1, level 1 — numbers"
        );
        assert!(e && f && g && h && i, "the last five are nil");

        // An in-range member with no cached name takes the same arm (`0x573690`).
        let mut party = ten_player_raid();
        party.raid[1].name = String::new();
        s.set_party(party);
        let (name_nil, rank): (bool, i64) = s
            .eval("local a,b = GetRaidRosterInfo(2) return a == nil, b")
            .unwrap();
        assert!(name_nil && rank == 0, "an uncached name is a full miss");
    }

    #[test]
    fn get_raid_roster_info_reports_the_pushed_row() {
        let mut s = UiScript::new().unwrap();
        s.set_party(ten_player_raid());
        let (name, rank, subgroup, level, class, file, zone, online, ninth): (
            String,
            i64,
            i64,
            i64,
            String,
            String,
            String,
            i64,
            Option<i64>,
        ) = s
            .eval("local a,b,c,d,e,f,g,h,i = GetRaidRosterInfo(1) return a,b,c,d,e,f,g,h,i")
            .unwrap();
        assert_eq!(name, "Me");
        assert_eq!(rank, 2, "as stored, no adjustment");
        assert_eq!(subgroup, 1, "stored 0 → exposed 1");
        assert_eq!(level, 60);
        assert_eq!((class.as_str(), file.as_str()), ("Warrior", "WARRIOR"));
        assert_eq!(zone, "Molten Core");
        assert_eq!(online, 1);
        assert_eq!(ninth, None, "1/nil, never true/false");
        // Subgroup is the one adjusted field: member 4 is stored in subgroup 1 and reads 2.
        assert_eq!(
            s.eval::<i64>("local _,_,g = GetRaidRosterInfo(4) return g")
                .unwrap(),
            2
        );
    }

    /// Return 8 goes nil on the same arm (`0x573690`).
    #[test]
    fn get_raid_roster_info_puts_player_offline_in_the_zone_slot() {
        let mut s = UiScript::new().unwrap();
        let mut party = ten_player_raid();
        party.raid[1].online = false;
        party.raid[1].zone = Some("Molten Core".into()); // ignored on the offline arm
        s.set_party(party);
        // The binding reads whatever `PLAYER_OFFLINE` the VM holds.
        s.run(r#"PLAYER_OFFLINE = "Offline""#).unwrap();
        let (zone, online): (String, Option<i64>) = s
            .eval("local _,_,_,_,_,_,g,h = GetRaidRosterInfo(2) return g, h")
            .unwrap();
        assert_eq!(zone, "Offline");
        assert_eq!(online, None);
    }

    /// A non-number raises the usage error (`0x573690`).
    #[test]
    fn get_raid_roster_info_raises_only_on_a_non_number() {
        let s = UiScript::new().unwrap();
        let err = s.arity("GetRaidRosterInfo({})").unwrap_err();
        assert!(
            format!("{err}").contains("Usage: GetRaidRosterInfo(index)"),
            "got {err}"
        );
        // A numeric string coerces (`lua_isnumber`) and does not raise.
        assert_eq!(s.arity(r#"GetRaidRosterInfo("3")"#).unwrap(), 14);
    }

    /// The 1 is the constant double.
    #[test]
    fn unit_in_raid_answers_one_not_an_index() {
        let mut s = UiScript::new().unwrap();
        s.set_party(ten_player_raid());
        s.set_unit("player", Some(unit(true, 0x100)));
        s.set_unit("target", Some(unit(true, 0x105))); // roster row 6
        s.set_unit("mouseover", Some(unit(true, 0xDEAD)));

        assert_eq!(s.eval::<i64>(r#"return UnitInRaid("player")"#).unwrap(), 1);
        assert_eq!(
            s.eval::<i64>(r#"return UnitInRaid("target")"#).unwrap(),
            1,
            "row 6 still answers 1 — this is not an index"
        );
        assert!(s
            .eval::<bool>(r#"return UnitInRaid("mouseover") == nil"#)
            .unwrap());
        // Nil for a missing, wrong-typed or unmatched token: no guid, and `UnitInRaid` (`0x60ca20`)
        // rejects guid 0.
        for call in ["UnitInRaid()", "UnitInRaid(nil)", r#"UnitInRaid("party3")"#] {
            assert!(
                s.eval::<bool>(&format!("return {call} == nil")).unwrap(),
                "{call} must answer nil"
            );
        }
        // A token matching no prefix names nobody, a number coerced to a string first.
        for call in ["UnitInRaid(7)", r#"UnitInRaid("nosuchtoken")"#] {
            assert!(
                s.eval::<bool>(&format!("return {call} == nil")).unwrap(),
                "{call}"
            );
        }
    }

    /// `IsRaidLeader` (`0x573a60`) reads the same leader guid as `IsPartyLeader` (`0x52ccd0`).
    #[test]
    fn is_raid_leader_is_true_for_a_party_leader() {
        let mut s = UiScript::new().unwrap();
        let mut party = two_member_party();
        party.leader_index = 0; // we lead a party, with no raid roster
        party.leader_guid = party.own_guid;
        s.set_party(party);
        assert!(
            s.eval::<i64>("return GetNumRaidMembers()").unwrap() == 0,
            "no raid, and that is exactly the point"
        );
        assert_eq!(s.eval::<i64>("return IsRaidLeader()").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return IsPartyLeader()").unwrap(), 1);

        s.set_party(two_member_party()); // leader_index 1 = Alice
        assert!(s.eval::<bool>("return IsRaidLeader() == nil").unwrap());
        assert!(s.eval::<bool>("return IsPartyLeader() == nil").unwrap());

        // Ungrouped: the cached leader guid is 0 and matches nobody.
        let s = UiScript::new().unwrap();
        assert!(s.eval::<bool>("return IsRaidLeader() == nil").unwrap());
    }

    #[test]
    fn get_num_raid_members_bounds_the_roster_it_indexes() {
        let mut s = UiScript::new().unwrap();
        s.set_party(ten_player_raid());
        assert_eq!(s.eval::<i64>("return GetNumRaidMembers()").unwrap(), 10);
        assert!(s
            .eval::<bool>("return GetRaidRosterInfo(GetNumRaidMembers()) ~= nil")
            .unwrap());
        assert!(s
            .eval::<bool>("return GetRaidRosterInfo(GetNumRaidMembers() + 1) == nil")
            .unwrap());
    }

    #[test]
    fn intent_natives_queue_the_exact_request_sequence() {
        let mut s = UiScript::new().unwrap();
        s.set_party(leading_party());
        assert!(s.take_party_requests().is_empty());

        s.run("AcceptGroup()").unwrap();
        s.run("AcceptGroup(nil, 1, 1)").unwrap();
        s.run("DeclineGroup()").unwrap();
        s.run("LeaveParty()").unwrap();
        s.run(r#"InviteUnit("Bob")"#).unwrap();
        s.run(r#"InviteUnit("Bob", 1, nil, "1")"#).unwrap();
        s.run(r#"UninviteUnit("party2")"#).unwrap();
        s.run(r#"UninviteUnit("Bob", "afk")"#).unwrap();
        s.run(r#"PromoteToLeader("party2", 1)"#).unwrap();
        s.run(r#"SetLootMethod("group")"#).unwrap();
        s.run(r#"SetLootThreshold(3)"#).unwrap();

        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::Accept { roles: 0 },
                PartyRequest::Accept { roles: 4 | 8 },
                PartyRequest::Decline,
                PartyRequest::Leave,
                PartyRequest::InviteUnit {
                    name: "Bob".into(),
                    flags: 0
                },
                PartyRequest::InviteUnit {
                    name: "Bob".into(),
                    flags: 2 | 8
                },
                PartyRequest::UninviteUnit {
                    unit: "party2".into(),
                    reason: String::new()
                },
                PartyRequest::UninviteUnit {
                    unit: "Bob".into(),
                    reason: "afk".into()
                },
                PartyRequest::PromoteToLeader(query("party2", true, None)),
                PartyRequest::LootMethod {
                    method: 3,
                    master: None,
                },
                PartyRequest::LootThreshold(3),
            ]
        );
        assert!(s.take_party_requests().is_empty());
    }

    fn query(name: &str, exact: bool, token: Option<u64>) -> GroupQuery {
        GroupQuery {
            name: name.into(),
            exact,
            token,
        }
    }

    /// [`two_member_party`] with us leading.
    fn leading_party() -> PartyState {
        PartyState {
            leader_index: 0,
            leader_guid: 0x5E1F,
            ..two_member_party()
        }
    }

    /// The Lua error a call raised, as text.
    fn lua_error(s: &mut UiScript, code: &str) -> String {
        s.run(code).expect_err(code).to_string()
    }

    #[test]
    fn the_loot_setters_refuse_ungrouped_then_not_leading_before_reading_an_argument() {
        // `0x52dc23`-`0x52dc68` and `0x52de63`-`0x52dea3`: a line, no error, nothing sent.
        let mut s = UiScript::new().unwrap();
        s.run("SetLootMethod()").unwrap();
        s.run(r#"SetLootThreshold("x")"#).unwrap();
        assert_eq!(s.take_shown(), vec!["ERR_NOT_IN_GROUP", "ERR_NOT_IN_GROUP"]);
        // A raid row alone holds the gate open, as `[0xbeb608]` does.
        s.set_party(PartyState {
            members: Vec::new(),
            raid: vec![RaidMemberInfo {
                guid: 0x5E1F,
                ..Default::default()
            }],
            ..two_member_party()
        });
        s.run("SetLootMethod()").unwrap();
        assert_eq!(s.take_shown(), vec!["ERR_NOT_LEADER"]);
        s.set_party(two_member_party());
        s.run("SetLootMethod(nil)").unwrap();
        s.run("SetLootThreshold(nil)").unwrap();
        assert_eq!(s.take_shown(), vec!["ERR_NOT_LEADER", "ERR_NOT_LEADER"]);
        assert!(s.take_party_requests().is_empty());
    }

    #[test]
    fn set_loot_method_reads_its_method_without_case_and_raises_on_any_other() {
        let mut s = UiScript::new().unwrap();
        s.set_party(leading_party());
        assert!(lua_error(&mut s, "SetLootMethod()")
            .contains("Usage: SetLootMethod(\"method\" [,master])"));
        assert!(lua_error(&mut s, r#"SetLootMethod("bogus")"#).contains("Invalid loot method"));
        s.run(r#"SetLootMethod("FreeForAll")"#).unwrap();
        s.run(r#"SetLootMethod("roundrobin", "Bob", 4)"#).unwrap();
        s.run(r#"SetLootMethod("NEEDBEFOREGREED")"#).unwrap();
        // The threshold is no argument: the send carries the stored one (`0x52de1d`).
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::LootMethod {
                    method: 0,
                    master: None
                },
                PartyRequest::LootMethod {
                    method: 1,
                    master: None
                },
                PartyRequest::LootMethod {
                    method: 4,
                    master: None
                },
            ]
        );
        assert!(s.take_shown().is_empty());
    }

    #[test]
    fn set_loot_method_master_needs_a_name_and_takes_a_token_and_the_exact_flag() {
        let mut s = UiScript::new().unwrap();
        s.set_party(leading_party());
        s.set_unit_guids(&crate::script::UnitGuids {
            party: [0, 0x41, 0, 0],
            ..Default::default()
        });
        // An absent or empty name: 0xfc, nothing sent (`0x52dde8`).
        s.run(r#"SetLootMethod("master")"#).unwrap();
        s.run(r#"SetLootMethod("master", "")"#).unwrap();
        assert_eq!(
            s.take_shown(),
            vec!["ERR_SPECIFY_MASTER_LOOTER", "ERR_SPECIFY_MASTER_LOOTER"]
        );
        assert!(s.take_party_requests().is_empty());
        // A token goes as its guid (`0x5201e5`); argument 3 is the exact flag (`0x52dd87`).
        s.run(r#"SetLootMethod("master", "party2", 1)"#).unwrap();
        s.run(r#"SetLootMethod("master", "Zed")"#).unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::LootMethod {
                    method: 2,
                    master: Some(GroupQuery {
                        name: "party2".into(),
                        exact: true,
                        token: Some(0x41),
                    }),
                },
                PartyRequest::LootMethod {
                    method: 2,
                    master: Some(GroupQuery {
                        name: "Zed".into(),
                        exact: false,
                        token: None,
                    }),
                },
            ]
        );
    }

    #[test]
    fn set_loot_threshold_takes_two_to_six_and_raises_outside() {
        let mut s = UiScript::new().unwrap();
        s.set_party(leading_party());
        assert!(
            lua_error(&mut s, "SetLootThreshold()").contains("Usage: SetLooThreshold(threshold)")
        );
        for bad in ["1", "7", "-1"] {
            let e = lua_error(&mut s, &format!("SetLootThreshold({bad})"));
            assert!(
                e.contains("SetLootThreshold(): threshold must be between 2 and 6"),
                "{bad}: {e}"
            );
        }
        s.run("SetLootThreshold(6)").unwrap();
        s.run(r#"SetLootThreshold("4")"#).unwrap();
        s.run("SetLootThreshold(2.9)").unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::LootThreshold(6),
                PartyRequest::LootThreshold(4),
                PartyRequest::LootThreshold(2),
            ]
        );
    }

    #[test]
    fn set_raid_target_icon_queues_the_token_and_index() {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            target: 0x40,
            party: [0, 0x41, 0, 0],
            ..Default::default()
        });
        s.run(r#"SetRaidTarget("target", 8)"#).unwrap();
        s.run(r#"SetRaidTarget("party2", 0)"#).unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::SetRaidTarget {
                    guid: 0x40,
                    index: 8,
                },
                PartyRequest::SetRaidTarget {
                    guid: 0x41,
                    index: 0,
                },
            ]
        );
    }

    /// `0x574abd`/`0x574ad0`: a string, then a number, else `Usage: SetRaidTarget(unit, index)`
    /// (`0x574cde`); the index is a chopped `fistp` to a dword and its low byte (`0x574b21`-
    /// `0x574b24`): 264 is 8, 8.9 is 8, a numeric string passes, a number names the token "5",
    /// and past the dword the integer-indefinite pattern's low byte is 0.
    #[test]
    fn set_raid_target_keeps_the_low_byte_and_raises_on_a_non_number() {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            target: 0x40,
            ..Default::default()
        });
        for (call, index) in [
            (r#"SetRaidTarget("target", 264)"#, 8),
            (r#"SetRaidTarget("target", 8.9)"#, 8),
            (r#"SetRaidTarget("target", "3")"#, 3),
            (r#"SetRaidTarget("target", -255)"#, 1),
            (r#"SetRaidTarget("target", 2^40)"#, 0),
        ] {
            s.run(call).unwrap();
            assert_eq!(
                s.take_party_requests(),
                vec![PartyRequest::SetRaidTarget { guid: 0x40, index }],
                "{call}"
            );
        }
        for call in [
            r#"SetRaidTarget("target")"#,
            r#"SetRaidTarget("target", "skull")"#,
            r#"SetRaidTarget(nil, 8)"#,
            r#"SetRaidTarget({}, 8)"#,
        ] {
            let err = s.run(call).unwrap_err().to_string();
            assert!(
                err.contains("Usage: SetRaidTarget(unit, index)"),
                "{call}: {err}"
            );
        }
        assert!(s.take_party_requests().is_empty());
    }

    /// `0x52cda1`-`0x52cdcb`: a stored method past the five names reads `"ERROR!"`.
    #[test]
    fn get_loot_method_reads_error_past_the_five_methods() {
        let mut s = UiScript::new().unwrap();
        let mut party = two_member_party();
        party.loot_method = "bogus".into();
        s.set_party(party);
        let method = s.eval::<String>("return (GetLootMethod())").unwrap();
        assert_eq!(method, "ERROR!");
    }

    /// `0x574aee` -> `0x60c1c0`: every unit token resolves, focus, mouseover, pet and a target
    /// chain among them; "" and a token naming nobody return at `0x574afe` with nothing asked.
    #[test]
    fn set_raid_target_resolves_every_unit_token() {
        let mut s = UiScript::new().unwrap();
        s.set_focus_guid(0x50);
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 0x10,
            pet: 0x11,
            target: 0x40,
            mouseover: 0x60,
            party_pets: [0x71, 0, 0, 0],
            held: [(0x40, 0x42), (0x60, 0), (0x11, 0), (0x71, 0), (0x50, 0)].into(),
            ..Default::default()
        });
        let tokens = [
            "focus",
            "mouseover",
            "pet",
            "targettarget",
            "partypet1",
            "",
            "party3",
            "Nobody",
        ];
        for token in tokens {
            s.run(&format!(r#"SetRaidTarget("{token}", 8)"#)).unwrap();
        }
        assert_eq!(
            s.take_party_requests(),
            [0x50, 0x60, 0x11, 0x42, 0x71]
                .map(|guid| PartyRequest::SetRaidTarget { guid, index: 8 })
                .to_vec()
        );
    }

    /// `IsRaidOfficer` (`0x573b00`): our own raid row's rank above 0, nil outside a raid.
    #[test]
    fn is_raid_officer_reads_our_own_rows_rank() {
        let mut s = UiScript::new().unwrap();
        assert!(s.eval::<bool>("return IsRaidOfficer() == nil").unwrap());
        let mut state = ten_player_raid();
        state.own_guid = state.raid[1].guid;
        s.set_party(state.clone());
        assert!(
            s.eval::<bool>("return IsRaidOfficer() == nil").unwrap(),
            "a plain member"
        );
        state.raid[1].rank = 1;
        s.set_party(state.clone());
        assert_eq!(
            s.eval::<i64>("return IsRaidOfficer()").unwrap(),
            1,
            "an assistant"
        );
        state.own_guid = state.raid[0].guid;
        s.set_party(state);
        assert_eq!(
            s.eval::<i64>("return IsRaidOfficer()").unwrap(),
            1,
            "the leader"
        );
    }

    // ── The identity predicates ─────────────────────────────────────────────

    fn unit(exists: bool, guid: u64) -> crate::script::UnitState {
        crate::script::UnitState {
            exists,
            guid,
            ..Default::default()
        }
    }

    #[test]
    fn unit_is_unit_compares_guids_and_tokens() {
        let mut s = UiScript::new().unwrap();
        s.set_unit("player", Some(unit(true, 0x10)));
        s.set_unit("target", Some(unit(true, 0x10)));
        s.set_unit("party1", Some(unit(true, 0x20)));
        assert_eq!(
            s.eval::<i64>(r#"return UnitIsUnit("target", "player")"#)
                .unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>(r#"return UnitIsUnit("player", "player")"#)
                .unwrap(),
            1
        );
        assert!(s
            .eval::<bool>(r#"return UnitIsUnit("party1", "player") == nil"#)
            .unwrap());
        // Zero guids never match across tokens.
        s.set_unit("target", Some(unit(true, 0)));
        s.set_unit("mouseover", Some(unit(true, 0)));
        assert!(s
            .eval::<bool>(r#"return UnitIsUnit("target", "mouseover") == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return UnitIsUnit("pet", "player") == nil"#)
            .unwrap());
    }

    /// A member's own guid, or a unit whose owner is a member: the party's for
    /// `UnitPlayerOrPetInParty`, the raid roster's for `UnitPlayerOrPetInRaid`.
    #[test]
    fn unit_player_or_pet_in_party_reads_the_owner() {
        let mut s = UiScript::new().unwrap();
        s.set_party(two_member_party());
        s.set_unit("player", Some(unit(true, 0x10)));
        let mut alices_pet = unit(true, 0xC0FFEE);
        alices_pet.owner = 0xA11CE;
        s.set_unit("target", Some(alices_pet));
        assert_eq!(
            s.eval::<i64>(r#"return UnitPlayerOrPetInParty("target")"#)
                .unwrap(),
            1,
            "Alice's pet is in the party by its owner"
        );
        assert!(
            s.eval::<bool>(r#"return UnitPlayerOrPetInRaid("target") == nil"#)
                .unwrap(),
            "no raid: the raid twin says nil"
        );
        let mut strangers_pet = unit(true, 0xC0FFEE);
        strangers_pet.owner = 0xDEAD;
        s.set_unit("target", Some(strangers_pet));
        assert!(s
            .eval::<bool>(r#"return UnitPlayerOrPetInParty("target") == nil"#)
            .unwrap());
        // A member's own guid still answers, as UnitInParty does.
        s.set_unit("target", Some(unit(true, 0xB0B)));
        assert_eq!(
            s.eval::<i64>(r#"return UnitPlayerOrPetInParty("target")"#)
                .unwrap(),
            1
        );
        s.set_party(ten_player_raid());
        let mut raiders_pet = unit(true, 0xC0FFEE);
        raiders_pet.owner = ten_player_raid().raid[0].guid;
        s.set_unit("target", Some(raiders_pet));
        assert_eq!(
            s.eval::<i64>(r#"return UnitPlayerOrPetInRaid("target")"#)
                .unwrap(),
            1
        );
        s.set_party(crate::script::PartyState::default());
        assert!(s
            .eval::<bool>(r#"return UnitPlayerOrPetInParty("target") == nil"#)
            .unwrap());
    }

    #[test]
    fn unit_in_party_matches_roster_guids() {
        let mut s = UiScript::new().unwrap();
        s.set_party(two_member_party());
        s.set_unit("player", Some(unit(true, 0x10)));
        s.set_unit("party1", Some(unit(true, 0xA11CE)));
        s.set_unit("target", Some(unit(true, 0xA11CE)));
        assert_eq!(s.eval::<i64>(r#"return UnitInParty("target")"#).unwrap(), 1);
        assert_eq!(s.eval::<i64>(r#"return UnitInParty("party1")"#).unwrap(), 1);
        s.set_unit("target", Some(unit(true, 0xDEAD)));
        assert!(s
            .eval::<bool>(r#"return UnitInParty("target") == nil"#)
            .unwrap());
        // Ungrouped: everything is nil, the player included.
        s.set_party(crate::script::PartyState::default());
        assert!(s
            .eval::<bool>(r#"return UnitInParty("player") == nil"#)
            .unwrap());
    }

    #[test]
    fn unit_can_cooperate_needs_a_friendly_player() {
        let mut s = UiScript::new().unwrap();
        let mut friendly = unit(true, 0x30);
        friendly.is_player = true;
        friendly.reaction = 5;
        s.set_unit("target", Some(friendly.clone()));
        assert_eq!(
            s.eval::<i64>(r#"return UnitCanCooperate("player", "target")"#)
                .unwrap(),
            1
        );
        let mut hostile = friendly.clone();
        hostile.reaction = 2;
        s.set_unit("target", Some(hostile));
        assert!(s
            .eval::<bool>(r#"return UnitCanCooperate("player", "target") == nil"#)
            .unwrap());
        let mut npc = friendly;
        npc.is_player = false;
        s.set_unit("target", Some(npc));
        assert!(s
            .eval::<bool>(r#"return UnitCanCooperate("player", "target") == nil"#)
            .unwrap());
    }

    /// The refusals of `InviteUnit` (`0x51a6e0`) and `PromoteToLeader` (`0x573e10`).
    #[test]
    fn the_party_verbs_refuse_what_12340_refuses() {
        let mut s = UiScript::new().unwrap();
        s.run("InviteUnit() InviteUnit(nil, 1)").unwrap();
        assert!(s.run(&format!("InviteUnit('{}')", "a".repeat(49))).is_err());
        assert!(s.run("PromoteToLeader()").is_err());
        s.run(&format!("UninviteUnit('', '{}')", "r".repeat(70)))
            .unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![PartyRequest::UninviteUnit {
                unit: String::new(),
                reason: "r".repeat(64)
            }]
        );
        s.run(&format!("InviteUnit('{}')", "a".repeat(48))).unwrap();
        assert_eq!(s.take_party_requests().len(), 1, "48 bytes is allowed");
    }

    #[test]
    fn the_raid_verbs_queue_what_they_name() {
        let mut s = UiScript::new().unwrap();
        s.run(
            r#"
            ConvertToRaid()
            SetRaidSubgroup(7, 3)
            SwapRaidSubgroup(7, 12)
            PromoteToLeader("Alice")
            PromoteToAssistant("Bob")
            DemoteAssistant("Bob")
            DoReadyCheck()
            RequestRaidInfo()
            -- Solo, the ready check is refused (`0x5732b0`).
            "#,
        )
        .unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::ConvertToRaid,
                PartyRequest::SetSubgroup { index: 7, group: 3 },
                PartyRequest::SwapSubgroup {
                    index: 7,
                    other: 12
                },
                PartyRequest::PromoteToLeader(query("Alice", false, None)),
                PartyRequest::AssistantLeader {
                    member: query("Bob", false, None),
                    grant: true
                },
                PartyRequest::AssistantLeader {
                    member: query("Bob", false, None),
                    grant: false
                },
                PartyRequest::RequestRaidInfo,
            ]
        );
        assert!(s.take_party_requests().is_empty(), "the drain empties");
    }

    /// The reference's No button passes no argument, Yes passes `1`.
    #[test]
    fn confirm_ready_check_treats_an_absent_argument_as_not_ready() {
        let mut s = UiScript::new().unwrap();
        s.set_party(raid_we_lead(&s));
        s.ready_check_armed(0xA11CE);
        s.run("ConfirmReadyCheck(1) ConfirmReadyCheck() ConfirmReadyCheck(false) ConfirmReadyCheck(0)")
            .unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![
                PartyRequest::ReadyCheckAnswer(true),
                PartyRequest::ReadyCheckAnswer(false),
                PartyRequest::ReadyCheckAnswer(false),
                // The reference's coercion, not Lua truth: `0` is false.
                PartyRequest::ReadyCheckAnswer(false),
            ]
        );
    }

    fn lockout(
        map: u32,
        name: &str,
        instance: u64,
        difficulty: u32,
    ) -> crate::script::SavedInstanceInfo {
        crate::script::SavedInstanceInfo {
            map,
            name: Some(name.into()),
            instance,
            reset: 86_400,
            difficulty,
            locked: true,
            extended: false,
            is_raid: true,
            max_players: 25,
            difficulty_name: "25 Player".into(),
        }
    }

    /// Ten values (`0x4ff2c0`): the instance id in two halves, the difficulty 1-based.
    #[test]
    fn saved_instance_info_answers_ten_values() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetNumSavedInstances()").unwrap(), 0);
        s.set_saved_instances(vec![
            lockout(533, "Naxxramas", 0x2_0000_04d2, 1),
            crate::script::SavedInstanceInfo {
                name: None,
                ..lockout(9999, "", 7, 0)
            },
        ]);
        assert_eq!(s.eval::<i64>("return GetNumSavedInstances()").unwrap(), 2);
        assert_eq!(s.arity("GetSavedInstanceInfo(1)").unwrap(), 10);
        assert!(s
            .eval::<bool>(
                "local n, id, reset, diff, locked, ext, hi, raid, max, dname = GetSavedInstanceInfo(1)                  return n == 'Naxxramas' and id == 1234 and reset == 86400 and diff == 2                  and locked == true and ext == false and hi == 2 and raid == true and max == 25                  and dname == '25 Player'"
            )
            .unwrap());
        // Past the list, or a map with no row.
        for miss in ["0", "2", "3", "-1"] {
            assert!(
                s.eval::<bool>(&format!(
                    "local n, id, reset, diff, locked, ext, hi, raid, max, dname = GetSavedInstanceInfo({miss})                      return select('#', GetSavedInstanceInfo({miss})) == 10 and n == nil and id == 0                      and reset == nil and diff == 0 and locked == false and ext == false and hi == 0                      and raid == false and max == 0 and dname == ''"
                ))
                .unwrap(),
                "index {miss} is a miss"
            );
        }
        let err = s
            .run(r#"GetSavedInstanceInfo("x")"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Usage: GetSavedInstanceInfo(index)"), "{err}");
    }

    /// `SetSavedInstanceExtend` (`0x50dc10`) flips the flag, adds the lock line with the
    /// difficulty inside the call (`0x50dd24`) and queues the request; a non-boolean raises.
    #[test]
    fn set_saved_instance_extend_stores_prints_and_sends() {
        let mut s = UiScript::new().unwrap();
        s.run(
            r#"RAID_INSTANCE_LOCK_EXTENDED = "Your instance lock for %s has been extended."
               DUNGEON_NAME_WITH_DIFFICULTY = "%1$s (%2$s)""#,
        )
        .unwrap();
        s.set_saved_instances(vec![lockout(533, "Naxxramas", 1234, 1)]);
        s.run(
            r#"Log = {}
               local f = CreateFrame("Frame")
               f:RegisterEvent("CHAT_MSG_SYSTEM")
               f:SetScript("OnEvent", function(_, e, a1) Log[#Log + 1] = a1 end)"#,
        )
        .unwrap();
        let lines = added(&mut s, |s| {
            s.run(
                "SetSavedInstanceExtend(1, true) Log[#Log + 1] = 'after' \
                 SetSavedInstanceExtend(5, true)",
            )
            .unwrap();
        });
        assert_eq!(
            lines,
            ["Your instance lock for Naxxramas (25 Player) has been extended."]
        );
        assert_eq!(
            s.eval::<Vec<String>>("return Log").unwrap(),
            [
                "Your instance lock for Naxxramas (25 Player) has been extended.",
                "after"
            ],
            "the line's event fires before the verb returns"
        );
        assert!(s
            .eval::<bool>("return select(6, GetSavedInstanceInfo(1)) == true")
            .unwrap());
        assert_eq!(
            s.take_party_requests(),
            vec![
                // The flag's write to the lockout, then the send (`0x50dc10`).
                PartyRequest::MarkSavedInstance {
                    index: 0,
                    extend: true
                },
                PartyRequest::SavedInstanceExtend {
                    map: 533,
                    difficulty: 1,
                    extend: true
                }
            ]
        );
        let err = s
            .run("SetSavedInstanceExtend(1, 1)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Usage: SetSavedInstanceExtend(index, extend)"),
            "{err}"
        );
    }

    /// Fourteen values (`0x573690`): role, master looter and the three LFG roles after isDead.
    #[test]
    fn raid_roster_info_answers_fourteen_values() {
        let mut s = UiScript::new().unwrap();
        let mut state = ten_player_raid();
        state.raid[1].assignments = super::ASSIGNMENT_MAIN_TANK | super::ASSIGNMENT_MAIN_ASSIST;
        state.raid[1].roles = 0x2 | 0x8;
        state.raid[2].assignments = super::ASSIGNMENT_MAIN_ASSIST;
        state.loot_master_guid = state.raid[2].guid;
        // The eleventh return reads the looter under master loot alone (`0x573929`).
        state.loot_method = "master".into();
        s.set_party(state);
        assert_eq!(s.arity("GetRaidRosterInfo(2)").unwrap(), 14);
        assert!(s
            .eval::<bool>(
                "local r = {GetRaidRosterInfo(2)}                  return r[10] == 'MAINTANK' and r[11] == nil and r[12] == 1 and r[13] == nil and r[14] == 1"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local r = {GetRaidRosterInfo(3)} return r[10] == 'MAINASSIST' and r[11] == 1"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "return select('#', GetRaidRosterInfo(99)) == 14 and select(2, GetRaidRosterInfo(99)) == 0"
            )
            .unwrap());
        // `GetPartyAssignment` lists the rows, or answers for one member.
        assert_eq!(
            s.eval::<Vec<i64>>("return {GetPartyAssignment('MAINASSIST')}")
                .unwrap(),
            vec![2, 3]
        );
    }

    #[test]
    fn the_raid_roster_selection_is_a_local_cursor() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetRaidRosterSelection()").unwrap(), 0);
        s.run("SetRaidRosterSelection(11)").unwrap();
        assert_eq!(
            s.eval::<i64>("return GetRaidRosterSelection()").unwrap(),
            11
        );
        assert!(
            s.take_party_requests().is_empty(),
            "nothing about a selection goes on the wire"
        );
    }

    /// `0x572ab0` -> `0x5728c0`: the token's guid against the board at the call, here a
    /// fixture's; with no zero guard a token naming nobody matches the first unset icon.
    #[test]
    fn get_raid_target_index_reads_the_board_at_the_call() {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            target: 0x40,
            ..Default::default()
        });
        let mut board = [0x99; 8];
        board[7] = 0x40;
        s.set_raid_targets(board);
        assert_eq!(
            s.eval::<i64>(r#"return GetRaidTargetIndex("target")"#)
                .unwrap(),
            8
        );
        assert!(s
            .eval::<bool>(r#"return GetRaidTargetIndex("focus") == nil"#)
            .unwrap());
        board[2] = 0;
        s.set_raid_targets(board);
        assert_eq!(
            s.eval::<i64>(r#"return GetRaidTargetIndex("focus")"#)
                .unwrap(),
            3
        );
        board[7] = 0x99;
        s.set_raid_targets(board);
        assert!(
            s.eval::<bool>(r#"return GetRaidTargetIndex("target") == nil"#)
                .unwrap(),
            "the mark moved off the target reads nothing"
        );
    }

    // ── The ready check ─────────────────────────────────────────────────────

    /// Us, Alice and Bob in a raid we lead, the strings set and the ready-check events logged.
    fn raid_we_lead(s: &UiScript) -> PartyState {
        s.run(
            r#"RAID_MEMBERS_AFK = "The following players are Away: %s"
               READY_CHECK_ALL_READY = "Everyone is Ready"
               READY_CHECK_FINISHED = "Ready check finished"
               READY_CHECK_START = "Starting ready check..."
               RAID_MEMBER_NOT_READY = "%s is not ready"
               ERR_RAID_LEADER_READY_CHECK_START_S = "%s has initiated a ready check."
               LOG = {}
               local f = CreateFrame("Frame")
               for _, e in ipairs({"READY_CHECK", "READY_CHECK_CONFIRM", "READY_CHECK_FINISHED"}) do
                   f:RegisterEvent(e)
               end
               f:SetScript("OnEvent", function(self, event, a, b)
                   LOG[#LOG + 1] = event .. "," .. tostring(a) .. "," .. tostring(b)
               end)"#,
        )
        .unwrap();
        let row = |name: &str, guid: u64, rank: u32| crate::script::RaidMemberInfo {
            name: name.into(),
            guid,
            rank,
            online: true,
            ..Default::default()
        };
        PartyState {
            members: vec![
                PartyMemberInfo {
                    name: "Alice".into(),
                    guid: 0xA11CE,
                    online: true,
                },
                PartyMemberInfo {
                    name: "Bob".into(),
                    guid: 0xB0B,
                    online: true,
                },
            ],
            leader_index: 0,
            leader_guid: 0x5E1F,
            own_guid: 0x5E1F,
            raid: vec![
                row("Probefour", 0x5E1F, 2),
                row("Alice", 0xA11CE, 0),
                row("Bob", 0xB0B, 0),
            ],
            loot_method: "group".into(),
            master_looter: None,
            loot_threshold: 2,
            real_party_members: 0,
            real_raid_members: 0,
            real_leader_guid: 0,
            loot_master_guid: 0,
            member_assignments: [0; 4],
            opt_out_of_loot: false,
        }
    }

    fn log(s: &UiScript) -> Vec<String> {
        let v: Vec<String> = s
            .eval::<mlua::Table>("return LOG")
            .unwrap()
            .sequence_values()
            .map(Result::unwrap)
            .collect();
        s.run("LOG = {}").unwrap();
        v
    }

    /// The system lines `op` adds through the chat add inside its call, with a view lent.
    fn added(s: &mut UiScript, op: impl FnOnce(&mut UiScript)) -> Vec<String> {
        let mut view = crate::script::live::TestView::default();
        crate::script::live::lending(&mut view, || op(s));
        view.chat_lines
            .into_iter()
            .map(|(chat_type, line)| {
                assert_eq!(chat_type, 0, "a system line");
                line
            })
            .collect()
    }

    fn status(s: &UiScript, token: &str) -> Option<String> {
        s.eval::<Option<String>>(&format!("return GetReadyCheckStatus('{token}')"))
            .unwrap()
    }

    /// `DoReadyCheck` (`0x5732b0`) only sends: the echo arms (`0x574d50`), and a check still
    /// running refuses a second one.
    #[test]
    fn do_ready_check_sends_and_the_echo_arms() {
        let mut s = UiScript::new().unwrap();
        s.set_party(raid_we_lead(&s));
        s.set_now(100.0);
        s.run("DoReadyCheck()").unwrap();
        assert_eq!(s.take_party_requests(), vec![PartyRequest::ReadyCheckStart]);
        assert_eq!(
            s.model_mut().ready_check.deadline,
            None,
            "nothing local yet"
        );

        assert_eq!(
            added(&mut s, |s| s.ready_check_armed(0x5E1F)),
            ["Starting ready check..."]
        );
        assert!(
            added(&mut s, |s| s.ready_check_initiated("Probefour")).is_empty(),
            "no start line for us"
        );
        assert_eq!(log(&s), ["READY_CHECK,Probefour,30"], "the initiator's too");
        assert_eq!(s.eval::<i64>("return GetReadyCheckTimeLeft()").unwrap(), 30);

        s.run("DoReadyCheck()").unwrap();
        assert!(s.take_party_requests().is_empty());
        assert_eq!(s.take_shown(), vec!["ERR_READY_CHECK_IN_PROGRESS"]);
    }

    /// A member's client arms and flags nothing without rank, and prints the initiator's line.
    #[test]
    fn a_member_sees_the_initiators_line_and_answers() {
        let mut s = UiScript::new().unwrap();
        let mut party = raid_we_lead(&s);
        party.own_guid = 0xB0B;
        party.raid[0].rank = 0;
        s.set_party(party);
        s.set_now(100.0);
        s.run("ConfirmReadyCheck(1)").unwrap();
        assert!(s.take_party_requests().is_empty(), "no check to answer");

        s.ready_check_armed(0x5E1F);
        s.run(
            "local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM') \
             f:SetScript('OnEvent', function(_, e, a1) LOG[#LOG + 1] = e .. ',' .. a1 end)",
        )
        .unwrap();
        assert_eq!(
            added(&mut s, |s| s.ready_check_initiated("Probefour")),
            ["Probefour has initiated a ready check."]
        );
        // The event first (`0x574808`), then the display's line (`0x57482e`).
        assert_eq!(
            log(&s),
            [
                "READY_CHECK,Probefour,30",
                "CHAT_MSG_SYSTEM,Probefour has initiated a ready check."
            ]
        );
        assert!(s.model_mut().ready_check.pending.is_empty());
        s.run("ConfirmReadyCheck()").unwrap();
        assert_eq!(
            s.take_party_requests(),
            vec![PartyRequest::ReadyCheckAnswer(false)]
        );
        s.ready_check_finished();
        assert_eq!(log(&s), ["READY_CHECK_FINISHED,false,nil"]);
    }

    /// Answers clear the pending flags and fire per token (`0x5744f0`); the last one online closes
    /// the initiator's check with the summary and the finish send (`0x573390`).
    #[test]
    fn answers_confirm_per_token_and_the_last_one_closes_the_check() {
        let mut s = UiScript::new().unwrap();
        s.set_party(raid_we_lead(&s));
        for (token, guid) in [("player", 0x5E1F), ("raid2", 0xA11CE), ("raid3", 0xB0B)] {
            s.set_unit(token, Some(unit(true, guid)));
        }
        s.set_unit_guids(&crate::script::UnitGuids {
            player: 0x5E1F,
            raid: vec![0x5E1F, 0xA11CE, 0xB0B],
            ..Default::default()
        });
        s.set_now(100.0);
        added(&mut s, |s| s.ready_check_armed(0x5E1F));
        assert_eq!(
            status(&s, "player").as_deref(),
            Some("ready"),
            "the initiator"
        );
        assert_eq!(status(&s, "raid2").as_deref(), Some("waiting"));

        assert_eq!(
            added(&mut s, |s| s.ready_check_confirmed(0xA11CE, false)),
            ["Alice is not ready"]
        );
        assert_eq!(log(&s), ["READY_CHECK_CONFIRM,raid2,false"]);
        assert_eq!(status(&s, "raid2").as_deref(), Some("notready"));
        assert!(s.take_party_requests().is_empty(), "Bob still pending");

        assert_eq!(
            added(&mut s, |s| s.ready_check_confirmed(0xB0B, true)),
            ["Ready check finished"]
        );
        assert_eq!(log(&s), ["READY_CHECK_CONFIRM,raid3,true"]);
        assert_eq!(
            s.take_party_requests(),
            vec![PartyRequest::ReadyCheckFinish]
        );
        s.ready_check_confirmed(0xDEAD, true);
        assert!(log(&s).is_empty(), "an unknown guid fires nothing");
    }

    /// The 30 s timer lists who never answered (`0x573390`), on the initiator's client only.
    #[test]
    fn the_initiators_timer_lists_the_away_members() {
        let mut s = UiScript::new().unwrap();
        s.set_party(raid_we_lead(&s));
        s.set_now(100.0);
        added(&mut s, |s| s.ready_check_armed(0x5E1F));
        assert_eq!(s.ready_check_timer_due(), None, "armed at the raise");
        s.set_now(101.0);
        added(&mut s, |s| s.ready_check_initiated("Probefour"));
        assert_eq!(s.ready_check_timer_due(), Some(131.0), "`0x57486b`");
        s.ready_check_confirmed(0xA11CE, true);
        s.set_now(129.0);
        assert!(added(&mut s, UiScript::ready_check_tick).is_empty());
        assert_eq!(s.ready_check_timer_due(), None, "one shot (`0x573670`)");
        s.set_now(130.0);
        assert_eq!(
            added(&mut s, UiScript::ready_check_tick),
            ["The following players are Away: Bob"]
        );
        assert_eq!(
            s.take_party_requests(),
            vec![PartyRequest::ReadyCheckFinish]
        );
        assert_eq!(s.eval::<i64>("return GetReadyCheckTimeLeft()").unwrap(), 0);

        // Everyone ready closes with the all-ready line.
        s.set_now(200.0);
        let lines = added(&mut s, |s| {
            s.ready_check_armed(0x5E1F);
            s.ready_check_confirmed(0xA11CE, true);
            s.ready_check_confirmed(0xB0B, true);
        });
        assert_eq!(lines, ["Starting ready check...", "Everyone is Ready"]);
    }

    /// In a party the leader flags the slots; an officer gate does not apply (`0x574e57`).
    #[test]
    fn a_party_leader_flags_the_slots_and_reads_their_answers() {
        let mut s = UiScript::new().unwrap();
        let mut party = raid_we_lead(&s);
        party.raid.clear();
        s.set_party(party.clone());
        for (token, guid) in [("player", 0x5E1F), ("party1", 0xA11CE)] {
            s.set_unit(token, Some(unit(true, guid)));
        }
        s.set_now(100.0);
        added(&mut s, |s| s.ready_check_armed(0x5E1F));
        assert_eq!(status(&s, "player").as_deref(), Some("ready"));
        assert_eq!(status(&s, "party1").as_deref(), Some("waiting"));
        added(&mut s, |s| s.ready_check_confirmed(0xA11CE, true));
        assert_eq!(status(&s, "party1").as_deref(), Some("ready"));
        s.set_now(130.0);
        assert_eq!(status(&s, "party1"), None, "expired");

        // A new leader ends the check, preempted.
        log(&s);
        s.set_now(140.0);
        added(&mut s, |s| s.ready_check_armed(0x5E1F));
        party.leader_guid = 0xA11CE;
        s.set_party(party);
        // The list's party leg with the leader it found before (`0x6d920f`).
        s.ready_check_roster_update(0, 0x5E1F);
        assert_eq!(log(&s), ["READY_CHECK_FINISHED,true,nil"]);
        assert_eq!(status(&s, "party1"), None);
    }
}
