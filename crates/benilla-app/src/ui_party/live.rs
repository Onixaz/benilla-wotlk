//! What the party and raid verbs read at the call: the slots, the leader and the loot (`0x52bd10`,
//! `0x52cd90`), the raid roster (`0x573690`), the difficulties (`0x5138d0`, `0x513900`), the LFG bit
//! (`[0xbd19a8]`), the Refer-a-Friend state, the lockouts (`0x4ff2c0`), the records (`0x513c30`) and
//! the mark board (`0x5728c0`), built over the `World` the call is lent.

use benilla_protocol::messages::member_status;
use benilla_ui::script::{
    DifficultyState, PartyMemberInfo, PartyState, ReferAFriendState, SavedInstanceInfo,
};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::difficulty::SPELL_EFFECT_SUMMON_RAF_FRIEND;
use super::feed::{member_assignments, raid_roster, RaidSelf};
use super::GroupState;
use crate::names::NameCache;
use crate::net::{Guid, GuidIndex, ObjectStore, SelfGuid, SelfPlayer};

/// The group state and what its rows resolve against.
#[derive(SystemParam)]
pub(crate) struct PartyLive<'w, 's> {
    group: Option<Res<'w, GroupState>>,
    names: Option<Res<'w, NameCache>>,
    areas: Option<Res<'w, crate::area::AreaTableRes>>,
    /// Our zone (`0xbd080c`), the zone our raid row and a held member's read (`0x57387f`).
    zone: Option<Res<'w, crate::area::ZoneIds>>,
    /// The active player's guid, set at login and kept through a worldport, so our raid row
    /// stands while our object is gone (`0x6d9002`).
    self_guid: Option<Res<'w, SelfGuid>>,
    me: Query<'w, 's, (&'static Guid, &'static ObjectStore), With<SelfPlayer>>,
    index: Option<Res<'w, GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    difficulties: Option<Res<'w, crate::ui_transfer::MapDifficulties>>,
}

impl PartyLive<'_, '_> {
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

    /// The roster at the call; ungrouped without the group state.
    pub(crate) fn party(&self) -> PartyState {
        let Some(group) = self.group.as_deref() else {
            return PartyState::default();
        };
        let self_guid = self.active_guid();
        // Our object, while the object manager holds it (`0x573690`'s unit read).
        let me = self
            .me
            .iter()
            .next()
            .filter(|(g, _)| Some(g.0) == self_guid)
            .map(|(_, store)| store);
        let slots: Vec<_> = group.party_slots().collect();
        let members = slots
            .iter()
            .map(|m| PartyMemberInfo {
                name: m.name.clone(),
                guid: m.guid,
                online: m.status & member_status::ONLINE != 0,
            })
            .collect();
        // The leader index (`[0xacc6c4]`, `0x52bc80`): 0 for us, else the slot + 1.
        let leader = group.party_leader();
        let leader_index = if leader != 0 && Some(leader) == self_guid {
            0
        } else {
            slots
                .iter()
                .position(|m| m.guid == leader)
                .map_or(0, |i| i as u32 + 1)
        };
        let (loot_method, master_looter, loot_threshold) = match &group.loot {
            Some(loot) => {
                let method = match loot.method {
                    0 => "freeforall",
                    1 => "roundrobin",
                    2 => "master",
                    4 => "needbeforegreed",
                    _ => "group",
                };
                // `GetLootMethod`'s second return off the stored looter, whatever the method
                // (`0x52cde0`): 0 for us, else the looter's party slot + 1, else nil.
                let master = (loot.master != 0)
                    .then(|| {
                        if Some(loot.master) == self_guid {
                            Some(0)
                        } else {
                            slots
                                .iter()
                                .position(|m| m.guid == loot.master)
                                .map(|i| i as u32 + 1)
                        }
                    })
                    .flatten();
                (method.to_string(), master, u32::from(loot.threshold))
            }
            // The reset (`0x52d8a0`): group loot at threshold 2.
            None => ("group".to_string(), None, 2),
        };
        let zone = self.zone.as_deref().map(|z| z.zone).filter(|&z| z != 0);
        let raid = match self.names.as_deref() {
            Some(names) => {
                // Our row is stored by guid at list time (`0x6d9002`), so it stands with or
                // without our object; only its unit reads need the object (`0x573690`).
                let me = self_guid.map(|guid| RaidSelf {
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
                raid_roster(group, me.as_ref(), names, &|z| self.zone_name(z), &held)
            }
            None => Vec::new(),
        };
        PartyState {
            members,
            leader_index,
            leader_guid: leader,
            own_guid: self_guid.unwrap_or(0),
            raid,
            loot_method,
            master_looter,
            loot_threshold,
            real_party_members: group.real_party_members,
            real_raid_members: group.real_raid_members,
            real_leader_guid: group.real_leader,
            loot_master_guid: group.loot.map_or(0, |l| l.master),
            member_assignments: std::array::from_fn(|i| {
                slots.get(i).map_or(0, |m| member_assignments(m.flags))
            }),
            opt_out_of_loot: group.opt_out_of_loot,
        }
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
        spells: Option<&crate::ui_action::Spells>,
        actions: Option<&crate::ui_action::PlayerActions>,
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

    pub(crate) fn raid_targets(&self) -> [u64; 8] {
        self.group.as_deref().map_or([0; 8], |g| g.raid_targets)
    }
}
