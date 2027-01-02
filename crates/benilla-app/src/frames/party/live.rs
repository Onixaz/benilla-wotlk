//! What the party and raid verbs read at the call: the slots, the leader and the loot (`0x52bd10`,
//! `0x52cd90`), the raid roster (`0x573690`), the difficulties (`0x5138d0`, `0x513900`), the LFG bit
//! (`[0xbd19a8]`), the Refer-a-Friend state, the lockouts (`0x4ff2c0`), the records (`0x513c30`) and
//! the mark board (`0x5728c0`), built over the `World` the call is lent.

use benilla_protocol::messages::member_status;
use benilla_ui::script::{
    DifficultyState, GroupCells, GroupMembership, GroupQuery, PartyLoot, PartyMemberInfo,
    RaidMemberInfo, ReferAFriendState, SavedInstanceInfo,
};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::difficulty::SPELL_EFFECT_SUMMON_RAF_FRIEND;
use super::feed::{raid_roster_row, raid_rows, RaidSelf};
use super::GroupState;
use crate::units::names::NameCache;
use benilla_session::net::{Guid, GuidIndex, ObjectStore, SelfGuid, SelfPlayer};

/// The group state and what its rows resolve against.
#[derive(SystemParam)]
pub(crate) struct PartyLive<'w, 's> {
    group: Option<Res<'w, GroupState>>,
    names: Option<Res<'w, NameCache>>,
    areas: Option<Res<'w, crate::game_world::area::AreaTableRes>>,
    /// Our zone (`0xbd080c`), the zone our raid row and a held member's read (`0x57387f`).
    zone: Option<Res<'w, crate::game_world::area::ZoneIds>>,
    /// The active player's guid, set at login and kept through a worldport, so our raid row
    /// stands while our object is gone (`0x6d9002`).
    self_guid: Option<Res<'w, SelfGuid>>,
    me: Query<'w, 's, (&'static Guid, &'static ObjectStore), With<SelfPlayer>>,
    index: Option<Res<'w, GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    difficulties: Option<Res<'w, crate::frames::transfer::MapDifficulties>>,
    /// The held units the group verbs' name scan walks (`0x520190`).
    players: crate::target::PlayerLookup<'w, 's>,
}

impl PartyLive<'_, '_> {
    /// [`super::group_player`] at the call; `None` where the view holds no units.
    pub(crate) fn group_player(&self, query: &GroupQuery) -> Option<Option<u64>> {
        self.index.as_ref()?;
        let (group, names) = (self.group.as_deref()?, self.names.as_deref()?);
        let held = |g| self.store(g);
        let me = self.active_guid();
        let guid = super::group_player(group, me, names, &self.players, held, query);
        Some(Some(guid).filter(|&g| g != 0))
    }

    /// [`super::names_held_unit`] at the call; `None` where the view holds no units.
    pub(crate) fn held_unit_named(&self, query: &GroupQuery) -> Option<bool> {
        self.index.as_ref()?;
        let names = self.names.as_deref()?;
        let held = |g| self.store(g);
        Some(super::names_held_unit(names, &self.players, held, query))
    }

    /// Remaining seconds on the dynamic raid difficulty cooldown (`[0xbd1984]`), `None` when clear.
    pub(crate) fn difficulty_cooldown_remaining(&self) -> Option<u32> {
        let now = benilla_ui::civil::unix_seconds();
        self.group.as_deref()?.difficulty_cooldown_remaining_at(now)
    }

    /// The raid's member guids, the calendar invite list's "party" sort key; empty out of a raid.
    pub(crate) fn raid_guids(&self) -> std::collections::HashSet<u64> {
        match self.group.as_deref() {
            Some(g) if g.in_group && g.group_type == super::GROUPTYPE_RAID => {
                g.members.iter().map(|m| m.guid).collect()
            }
            _ => std::collections::HashSet::new(),
        }
    }

    fn store(&self, guid: u64) -> Option<&ObjectStore> {
        let &entity = self.index.as_ref()?.0.get(&guid)?;
        self.stores.get(entity).ok()
    }

    fn zone_name(&self, zone: u32) -> Option<String> {
        self.areas.as_ref()?.0.name(zone).map(str::to_string)
    }

    /// The active player's guid (`0x6d9002`), else our object's where no login set it.
    fn active_guid(&self) -> Option<u64> {
        self.self_guid
            .as_deref()
            .and_then(|s| s.0)
            .or_else(|| self.me.iter().next().map(|(g, _)| g.0))
    }

    /// Our object, while the object manager holds it as the active player (`0x573690`'s unit read).
    fn own_store(&self, self_guid: Option<u64>) -> Option<&ObjectStore> {
        self.me
            .iter()
            .next()
            .filter(|(g, _)| Some(g.0) == self_guid)
            .map(|(_, store)| store)
    }

    /// The group's scalar cells at the call; no row is built.
    pub(crate) fn cells(&self) -> Option<GroupCells> {
        let group = self.group.as_deref()?;
        let self_guid = self.active_guid();
        let mut party_count = 0;
        let mut first_slot = 0;
        let mut member_assignments = [0; 4];
        for (i, m) in group.party_slots().enumerate() {
            if i == 0 {
                first_slot = m.guid;
            }
            if let Some(bits) = member_assignments.get_mut(i) {
                *bits = super::feed::member_assignments(m.flags);
            }
            party_count += 1;
        }
        Some(GroupCells {
            party_count,
            first_slot,
            raid_count: raid_rows(group, self_guid).count(),
            // The stored leader index plus one (`[0xacc6c4]`, `0x52c274`).
            leader_index: group.leader_index,
            leader_guid: group.party_leader(),
            own_guid: self_guid.unwrap_or(0),
            real_party_members: group.real_party_members,
            real_raid_members: group.real_raid_members,
            real_leader_guid: group.real_leader,
            own_assignments: group.own_assignments,
            member_assignments,
            opt_out_of_loot: group.opt_out_of_loot,
        })
    }

    /// The stored loot cells; before any list, party init's (`0x52d178`, `0x52d18e`).
    pub(crate) fn loot(&self) -> Option<PartyLoot> {
        let group = self.group.as_deref()?;
        let Some(loot) = group.loot else {
            return Some(PartyLoot::default());
        };
        let self_guid = self.active_guid();
        // `GetLootMethod`'s second return off the stored looter, whatever the method
        // (`0x52cde0`): 0 for us, else the looter's party slot + 1, else nil.
        let master_slot = (loot.master != 0)
            .then(|| {
                if Some(loot.master) == self_guid {
                    Some(0)
                } else {
                    group
                        .party_slots()
                        .position(|m| m.guid == loot.master)
                        .map(|i| i as u32 + 1)
                }
            })
            .flatten();
        Some(PartyLoot {
            method: u32::from(loot.method),
            master_slot,
            master_guid: loot.master,
            threshold: u32::from(loot.threshold),
        })
    }

    /// The 0-based party slot (`0x52bc50`).
    pub(crate) fn slot(&self, index: usize) -> Option<Option<PartyMemberInfo>> {
        let group = self.group.as_deref()?;
        Some(group.party_slots().nth(index).map(|m| PartyMemberInfo {
            name: m.name.clone(),
            guid: m.guid,
            online: m.status & member_status::ONLINE != 0,
        }))
    }

    /// The guid's party slot and raid row; guid 0 is in neither (`0x60ca20`).
    pub(crate) fn membership(&self, guid: u64) -> Option<GroupMembership> {
        let group = self.group.as_deref()?;
        if guid == 0 {
            return Some(GroupMembership::default());
        }
        Some(GroupMembership {
            party_slot: group.party_slots().position(|m| m.guid == guid),
            raid_row: raid_rows(group, self.active_guid()).position(|g| g == guid),
        })
    }

    /// The 0-based raid row, built alone (`0x573690`); outside a raid or past the count, none.
    pub(crate) fn raid_row(&self, index: usize) -> Option<Option<RaidMemberInfo>> {
        let group = self.group.as_deref()?;
        let Some(names) = self.names.as_deref() else {
            return Some(None);
        };
        let self_guid = self.active_guid();
        let me = self.own_store(super::feed::own_row(group, self_guid));
        let zone = self.zone.as_deref().map(|z| z.zone).filter(|&z| z != 0);
        // Our row is stored by guid at list time (`0x6d9002`), so it stands with or without our
        // object; only its unit reads need the object (`0x573690`).
        let own = super::feed::own_row(group, self_guid).map(|guid| RaidSelf {
            guid,
            flags: group.own_flags,
            held: me.is_some(),
            level: me.map_or(0, |s| s.0.unit_level().unwrap_or(0)),
            area: zone,
            dead: me.is_some_and(|s| s.0.unit_is_dead()),
            class: me
                .and_then(|s| s.0.unit_class())
                .or_else(|| names.player_traits(guid).map(|(_, class, _)| class)),
        });
        let held = |guid: u64| {
            self.store(guid)
                .map(|s| (s.0.unit_level().unwrap_or(0), s.0.unit_is_dead()))
        };
        Some(raid_roster_row(
            group,
            own.as_ref(),
            names,
            &|z| self.zone_name(z),
            &held,
            index,
        ))
    }

    pub(crate) fn difficulty(&self) -> DifficultyState {
        let Some(group) = self.group.as_deref() else {
            return DifficultyState::default();
        };
        DifficultyState {
            dungeon: group.current_dungeon_difficulty(),
            player_dungeon: group.player_difficulty.dungeon,
            raid: group.current_raid_difficulty(),
            player_raid: group.player_difficulty.raid,
        }
    }

    pub(crate) fn lfg_restricted(&self) -> bool {
        self.group.as_deref().is_some_and(|g| g.lfg_restricted)
    }

    /// The Refer-a-Friend state over the spell book the live view holds (its action list is the
    /// view's own write access, so it is lent in, not fetched twice).
    pub(crate) fn refer_a_friend(
        &self,
        spells: Option<&crate::frames::action::Spells>,
        actions: Option<&crate::frames::action::PlayerActions>,
    ) -> ReferAFriendState {
        ReferAFriendState {
            // `PLAYER_FIELD_BYTES` byte 1 (`0x6deb08`).
            grantable_levels: self
                .me
                .iter()
                .next()
                .map_or(0, |(_, s)| s.0.player_raf_grantable_level()),
            // The summon spell the book update keeps (`0x5420bf`).
            summon_spell: spells
                .zip(actions)
                .and_then(|(s, a)| s.learned_with_effect(&a.spells, SPELL_EFFECT_SUMMON_RAF_FRIEND))
                .unwrap_or(0),
        }
    }

    /// The lockouts with `GetSavedInstanceInfo`'s `Map.dbc` and `MapDifficulty.dbc` reads (`0x4ff2c0`).
    pub(crate) fn saved_instances(&self, text: &dyn Fn(&str) -> String) -> Vec<SavedInstanceInfo> {
        let Some(group) = self.group.as_deref() else {
            return Vec::new();
        };
        let maps = self.maps.as_ref().map(|c| &c.0);
        group
            .saved_instances
            .iter()
            .map(|e| {
                let row = self.difficulties.as_ref().and_then(|d| {
                    benilla_formats::find_map_difficulty(&d.0, e.map as i32, e.difficulty as i32)
                });
                // The map's player cap (`0x634ab0`): the difficulty row's count, else the map's.
                let max_players = row
                    .map(|r| r.max_players)
                    .filter(|&n| n > 0)
                    .map_or_else(|| maps.map_or(0, |m| m.max_players(e.map)), |n| n as u32);
                SavedInstanceInfo {
                    map: e.map,
                    name: maps.and_then(|m| m.name(e.map)).map(str::to_string),
                    instance: e.instance,
                    reset: e.reset,
                    difficulty: e.difficulty,
                    locked: e.locked,
                    extended: e.extended,
                    is_raid: maps.and_then(|m| m.instance_type(e.map)) == Some(2),
                    max_players,
                    difficulty_name: row.map(|r| text(&r.difficulty_string)).unwrap_or_default(),
                }
            })
            .collect()
    }

    /// A member's record status (`+0x08`), the party's or the raid's (`0x513c30`).
    pub(crate) fn record_status(&self, guid: u64) -> Option<u16> {
        let group = self.group.as_deref()?;
        group.is_member(guid).then_some(())?;
        group.stats.get(&guid)?.status
    }

    pub(crate) fn record_level(&self, guid: u64) -> Option<u16> {
        let group = self.group.as_deref()?;
        group.is_member(guid).then_some(())?;
        group.stats.get(&guid)?.level
    }

    /// A group member's remote stats record at the call (`0x513c30`, the party's or the raid's),
    /// `None` for no record.
    pub(crate) fn stats(
        &self,
        guid: u64,
    ) -> Option<&benilla_protocol::messages::PartyMemberStatsInfo> {
        self.group.as_deref()?.stats.get(&guid)
    }

    pub(crate) fn raid_targets(&self) -> [u64; 8] {
        self.group.as_deref().map_or([0; 8], |g| g.raid_targets)
    }
}
