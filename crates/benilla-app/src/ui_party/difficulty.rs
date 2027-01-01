//! The unit menu's group gates: the instance difficulties (the player's own pair from
//! `MSG_SET_DUNGEON_DIFFICULTY` and `MSG_SET_RAID_DIFFICULTY`, the group's from its list, and the
//! current one, `0x5138d0`/`0x513900`), the list's LFG-restricted bit, and the player's
//! Refer-a-Friend state, with the lines a difficulty change prints.

use benilla_formats::MapDifficulty;
use benilla_protocol::messages::DifficultySet;
use bevy::prelude::*;

use super::{GroupState, GROUPTYPE_RAID};
use crate::net::ClientCommand;
use crate::ui_action::{FillArg, UiError};

/// `SPELL_EFFECT_SUMMON_RAF_FRIEND`, the `Effect[0]` that makes a spell `[0xbe7d88]` (`0x5420bf`).
pub(super) const SPELL_EFFECT_SUMMON_RAF_FRIEND: u32 = 152;

/// The player's own difficulties `[0xbd0898]`/`[0xbd089c]`, 0-based.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerDifficulty {
    pub dungeon: u32,
    pub raid: u32,
}

/// How the current map words a raid difficulty change (`0x524780`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RaidMap {
    /// `Map.dbc` flag `0x100`: the difficulty changes inside it, on request only in a raid map
    /// (`InstanceType` 2, `0x52cbc0`).
    Dynamic { raid_map: bool },
    /// A raid map, whose line names its `MapDifficulty.dbc` row: the row's difficulty string,
    /// `None` with no row.
    Raid(Option<String>),
    /// Anywhere else.
    Other,
}

impl RaidMap {
    /// The current map's kind off `Map.dbc`, a raid map's row by the instance difficulty
    /// `[0xbd0894]` (`0x524863`).
    pub(crate) fn of(
        map: Option<u32>,
        maps: Option<&benilla_assets::MapCatalogRes>,
        rows: &[MapDifficulty],
        difficulty: u32,
    ) -> Self {
        let (Some(map), Some(maps)) = (map, maps) else {
            return Self::Other;
        };
        let raid_map = maps.0.instance_type(map) == Some(2);
        if maps.0.has_dynamic_difficulty(map) {
            Self::Dynamic { raid_map }
        } else if raid_map {
            Self::Raid(
                benilla_formats::find_map_difficulty(rows, map as i32, difficulty as i32)
                    .map(|row| row.difficulty_string.clone()),
            )
        } else {
            Self::Other
        }
    }
}

impl GroupState {
    /// The party test (`0x4fb0b0`): party slot 1 holds a member.
    pub(crate) fn in_party(&self) -> bool {
        self.party_slots().next().is_some()
    }

    /// The raid roster is up, `[0xbeb608]`.
    pub(crate) fn in_raid(&self) -> bool {
        self.group_type == GROUPTYPE_RAID
    }

    /// The party leader (`[0xbd1968]`), zeroed with the slots by the clear-all (`0x52d834`).
    pub(crate) fn party_leader(&self) -> u64 {
        self.leader
    }

    /// The raid officer test on us (`0x572740`): our raid row (`0x572763`) ranks above 0
    /// (`0x57278c`), leader or assistant, or we lead the party (`0x572792`); no row is no officer.
    pub(crate) fn is_raid_officer(&self, me: u64) -> bool {
        let rank = me == self.raid_leader
            || self.own_flags & benilla_protocol::messages::GROUP_MEMBER_ASSISTANT != 0;
        self.in_raid() && me != 0 && (rank || me == self.party_leader())
    }

    /// The current dungeon difficulty (`0x5138d0`): the group's in a party, else the player's.
    pub(crate) fn current_dungeon_difficulty(&self) -> u32 {
        if self.in_party() && !self.in_raid() {
            u32::from(self.difficulties.dungeon)
        } else {
            self.player_difficulty.dungeon
        }
    }

    /// The current raid difficulty (`0x513900`): the group's in a raid, else the player's.
    pub(crate) fn current_raid_difficulty(&self) -> u32 {
        if self.in_raid() {
            u32::from(self.difficulties.raid)
        } else {
            self.player_difficulty.raid
        }
    }

    /// The effective raid difficulty (`0x519680`): a dynamic current map (`Map.dbc` flag `0x100`)
    /// combines the raid size bit with the group's dynamic difficulty.
    pub(crate) fn effective_raid_difficulty(&self, map_dynamic: bool) -> u32 {
        let raid = self.current_raid_difficulty();
        if map_dynamic {
            (raid & 1) + 2 * u32::from(self.difficulties.dynamic)
        } else {
            raid
        }
    }

    /// `0x802850`'s index: a raid map's effective difficulty, a dungeon's current one.
    pub(crate) fn spell_difficulty_index(
        &self,
        instance_type: Option<u32>,
        map_dynamic: bool,
    ) -> Option<u32> {
        match instance_type {
            Some(2) => Some(self.effective_raid_difficulty(map_dynamic)),
            Some(1) => Some(self.current_dungeon_difficulty()),
            _ => None,
        }
    }

    /// `MSG_SET_DUNGEON_DIFFICULTY` (`0x525530`): the line when the current difficulty moved.
    pub(crate) fn apply_dungeon_difficulty(&mut self, set: DifficultySet) -> Vec<UiError> {
        let before = self.current_dungeon_difficulty();
        if set.set_player {
            self.player_difficulty.dungeon = set.difficulty;
        }
        if set.set_group {
            self.difficulties.dungeon = set.difficulty as u8;
        }
        let now = self.current_dungeon_difficulty();
        if now == before {
            return Vec::new();
        }
        vec![dungeon_changed_line(now)]
    }

    /// The cooldown refusal of a player-difficulty request (`0x52d8d0`): the time left while
    /// `[0xbd1984]` has not elapsed.
    pub(crate) fn difficulty_cooldown_line(&self) -> Option<UiError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let secs = self.difficulty_cooldown_remaining_at(now)?;
        Some(UiError::args(
            "ERR_DIFFICULTY_CHANGE_COOLDOWN_S",
            vec![FillArg::Duration(u64::from(secs) * 1000)],
        ))
    }

    /// `MSG_SET_RAID_DIFFICULTY` (`0x5255a0`): the request to send and the lines to show. On a
    /// dynamic map the group's value is not written: a heroic bit is asked for instead
    /// (`0x525611` -> `0x52d8d0`), by a raid's leader in a raid map (`0x52cbc0`).
    pub(crate) fn apply_raid_difficulty(
        &mut self,
        set: DifficultySet,
        map: &RaidMap,
        me: u64,
    ) -> (Option<ClientCommand>, Vec<UiError>) {
        let (raid, dungeon) = (
            self.current_raid_difficulty(),
            self.current_dungeon_difficulty(),
        );
        if set.set_player {
            self.player_difficulty.raid = set.difficulty;
        }
        let (mut request, mut lines) = (None, Vec::new());
        if set.set_group {
            match map {
                RaidMap::Dynamic { raid_map } => {
                    if *raid_map && self.in_raid() && me != 0 && me == self.party_leader() {
                        match self.difficulty_cooldown_line() {
                            Some(refusal) => lines.push(refusal),
                            None => {
                                request = Some(ClientCommand::ChangePlayerDifficulty {
                                    difficulty: u32::from(set.difficulty > 1),
                                });
                            }
                        }
                    }
                }
                _ => self.difficulties.raid = set.difficulty as u8,
            }
        }
        lines.extend(self.difficulty_lines(dungeon, raid, map));
        (request, lines)
    }

    /// The lines the party clear-all's tail shows (`0x52d87b`), read before it: an emptied party
    /// hands the dungeon difficulty back to the player's, and the raid's is the roster's, kept.
    pub(crate) fn emptied_party_lines(&self) -> Vec<UiError> {
        let now = self.player_difficulty.dungeon;
        if now == self.current_dungeon_difficulty() {
            Vec::new()
        } else {
            vec![dungeon_changed_line(now)]
        }
    }

    /// The instance-difficulty check (`0x5248e0`): the lines for whichever current difficulty moved
    /// from `dungeon`/`raid`, raid first.
    pub(crate) fn difficulty_lines(&self, dungeon: u32, raid: u32, map: &RaidMap) -> Vec<UiError> {
        let mut lines = Vec::new();
        if self.current_raid_difficulty() != raid {
            lines.extend(self.raid_changed_lines(map));
        }
        let now = self.current_dungeon_difficulty();
        if now != dungeon {
            lines.push(dungeon_changed_line(now));
        }
        lines
    }

    /// The raid-difficulty line (`0x524780`). A raid map with no row shows nothing, where the
    /// reference reads through the null row (`0x524868`).
    fn raid_changed_lines(&self, map: &RaidMap) -> Vec<UiError> {
        let raid = format!("RAID_DIFFICULTY{}", self.current_raid_difficulty() + 1);
        match map {
            RaidMap::Dynamic { .. } => vec![
                UiError::args("ERR_RAID_LOCKOUT_CHANGED_S", vec![FillArg::Global(raid)]),
                UiError::args(
                    "ERR_PLAYER_DIFFICULTY_CHANGED_S",
                    vec![FillArg::Global(format!(
                        "PLAYER_DIFFICULTY{}",
                        u32::from(self.difficulties.dynamic) + 1
                    ))],
                ),
            ],
            // The row's difficulty text, not the new setting's (`0x524868`-`0x52487b`).
            RaidMap::Raid(name) => name
                .iter()
                .map(|name| {
                    UiError::args(
                        "ERR_RAID_DIFFICULTY_CHANGED_S",
                        vec![FillArg::Global(name.clone())],
                    )
                })
                .collect(),
            RaidMap::Other => vec![UiError::args(
                "ERR_RAID_DIFFICULTY_CHANGED_S",
                vec![FillArg::Global(raid)],
            )],
        }
    }
}

/// The dungeon-difficulty line (`0x524720`): the new difficulty's `DUNGEON_DIFFICULTYn` text.
fn dungeon_changed_line(current: u32) -> UiError {
    UiError::args(
        "ERR_DUNGEON_DIFFICULTY_CHANGED_S",
        vec![FillArg::Global(format!(
            "DUNGEON_DIFFICULTY{}",
            current + 1
        ))],
    )
}

/// What `0x802850` reads at each spell lookup: the current map's `Map.dbc` row and the group's
/// difficulties.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SpellDifficulty<'w> {
    group: Option<Res<'w, GroupState>>,
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    here: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
}

impl SpellDifficulty<'_> {
    /// The index now, `None` outside a dungeon or raid.
    pub(crate) fn index(&self) -> Option<u32> {
        spell_difficulty(
            self.group.as_deref(),
            self.maps.as_deref(),
            self.here.as_deref(),
        )
    }
}

/// [`SpellDifficulty::index`] for a caller that holds its three reads.
pub(crate) fn spell_difficulty(
    group: Option<&GroupState>,
    maps: Option<&benilla_assets::MapCatalogRes>,
    here: Option<&benilla_world::world_map::CurrentMap>,
) -> Option<u32> {
    let (maps, map) = (maps?, here?.0);
    group?.spell_difficulty_index(
        maps.0.instance_type(map),
        maps.0.has_dynamic_difficulty(map),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_raid_reads_the_effective_difficulty_and_a_dungeon_the_current_one() {
        use super::GroupState;
        let mut g = GroupState::default();
        g.player_difficulty.dungeon = 1;
        g.player_difficulty.raid = 1;
        assert_eq!(g.spell_difficulty_index(Some(1), false), Some(1));
        assert_eq!(g.spell_difficulty_index(Some(2), false), Some(1));
        assert_eq!(g.spell_difficulty_index(Some(0), false), None);
        assert_eq!(g.spell_difficulty_index(None, false), None);
        g.difficulties.dynamic = 1;
        assert_eq!(
            g.spell_difficulty_index(Some(2), true),
            Some(3),
            "a 25 on a dynamic map, heroic: the size bit plus twice the heroic bit"
        );
        assert_eq!(g.spell_difficulty_index(Some(2), false), Some(1));
    }

    /// Each lookup reads the map and the group as they stand (`0x802850`): inside one step, a
    /// difficulty change and a map change are each in the next lookup.
    #[test]
    fn a_spell_lookup_reads_the_difficulty_at_the_lookup() {
        use benilla_world::world_map::CurrentMap;
        const DUNGEON: u32 = 574;
        let mut spells = crate::ui_action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                7,
                benilla_formats::SpellDisplay {
                    difficulty_id: 3,
                    ..Default::default()
                },
            )]
            .into(),
        );
        spells.difficulties =
            benilla_formats::SpellDifficultyCatalog::from_rows([(3, [7, 71, 0, 0])]);
        let mut world = World::new();
        world.insert_resource(spells);
        world.init_resource::<GroupState>();
        world.insert_resource(benilla_assets::MapCatalogRes(
            benilla_formats::MapCatalog::from_instance_types([(0, 0), (DUNGEON, 1)]),
        ));
        world.insert_resource(CurrentMap(DUNGEON));
        let lookup = |world: &mut World| {
            world
                .run_system_cached(
                    |spells: Res<crate::ui_action::Spells>, at: SpellDifficulty| {
                        spells.at(at.index()).for_difficulty(7)
                    },
                )
                .unwrap()
        };
        assert_eq!(lookup(&mut world), 7);
        let set = set(1, true, false);
        let _ = world
            .resource_mut::<GroupState>()
            .apply_dungeon_difficulty(set);
        assert_eq!(lookup(&mut world), 71, "heroic");
        world.insert_resource(CurrentMap(0));
        assert_eq!(lookup(&mut world), 7, "outside a dungeon");
    }

    use super::*;
    use benilla_protocol::messages::GroupDifficulties;
    use benilla_protocol::messages::GroupMemberEntry;

    fn set(difficulty: u32, set_player: bool, set_group: bool) -> DifficultySet {
        DifficultySet {
            difficulty,
            set_player,
            set_group,
        }
    }

    fn in_party() -> GroupState {
        let mut g = GroupState {
            in_group: true,
            ..Default::default()
        };
        g.members.push(GroupMemberEntry {
            name: "Alice".into(),
            guid: 0x11,
            status: 1,
            flags: 0,
            roles: 0,
        });
        g.reseat_party();
        g
    }

    fn keys(lines: &[UiError]) -> Vec<&'static str> {
        lines.iter().map(|l| l.key).collect()
    }

    /// Solo, the player's own difficulty is current; a change of it prints the line.
    #[test]
    fn solo_the_players_own_difficulty_rules() {
        let mut g = GroupState::default();
        let lines = g.apply_dungeon_difficulty(set(1, true, false));
        assert_eq!(g.current_dungeon_difficulty(), 1);
        assert_eq!(keys(&lines), ["ERR_DUNGEON_DIFFICULTY_CHANGED_S"]);
        assert_eq!(
            lines[0].args,
            vec![FillArg::Global("DUNGEON_DIFFICULTY2".into())]
        );
        assert!(
            g.apply_dungeon_difficulty(set(1, true, false)).is_empty(),
            "no change, no line"
        );
    }

    /// In a party the group's dungeon difficulty rules, so a player-only write is silent.
    #[test]
    fn in_a_party_the_groups_dungeon_difficulty_rules() {
        let mut g = in_party();
        g.difficulties = GroupDifficulties {
            dungeon: 1,
            raid: 0,
            dynamic: 0,
        };
        assert_eq!(g.current_dungeon_difficulty(), 1);
        assert!(g.apply_dungeon_difficulty(set(0, true, false)).is_empty());
        assert_eq!(g.player_difficulty.dungeon, 0);
        // Leaving the party hands the current difficulty back to the player's.
        let _ = g.clear_all();
        let lines = g.difficulty_lines(1, 0, &RaidMap::Other);
        assert_eq!(keys(&lines), ["ERR_DUNGEON_DIFFICULTY_CHANGED_S"]);
    }

    /// On a dynamic map the size bit and the dynamic difficulty combine; elsewhere the raid value.
    #[test]
    fn the_effective_raid_difficulty_combines_only_on_a_dynamic_map() {
        let mut g = GroupState::default();
        g.player_difficulty.raid = 3;
        g.difficulties.dynamic = 1;
        assert_eq!(g.effective_raid_difficulty(false), 3);
        assert_eq!(g.effective_raid_difficulty(true), 3, "(3 & 1) + 2");
        g.player_difficulty.raid = 2;
        assert_eq!(g.effective_raid_difficulty(true), 2, "(2 & 1) + 2");
        g.difficulties.dynamic = 0;
        assert_eq!(g.effective_raid_difficulty(true), 0);
    }

    /// The raid line's wording follows the map; a dynamic map keeps the group value.
    #[test]
    fn the_raid_line_follows_the_map() {
        let mut g = GroupState::default();
        let (request, lines) = g.apply_raid_difficulty(set(1, true, true), &RaidMap::Other, ME);
        assert!(request.is_none());
        assert_eq!(keys(&lines), ["ERR_RAID_DIFFICULTY_CHANGED_S"]);
        assert_eq!(g.difficulties.raid, 1);

        let mut g = GroupState::default();
        let dynamic = RaidMap::Dynamic { raid_map: true };
        let (request, lines) = g.apply_raid_difficulty(set(1, true, true), &dynamic, ME);
        assert!(request.is_none(), "no raid, no request");
        assert_eq!(
            keys(&lines),
            [
                "ERR_RAID_LOCKOUT_CHANGED_S",
                "ERR_PLAYER_DIFFICULTY_CHANGED_S"
            ]
        );
        assert_eq!(
            g.difficulties.raid, 0,
            "a dynamic map does not take the group value"
        );
    }

    const ME: u64 = 0x5E1F;

    fn leading_a_raid() -> GroupState {
        let mut g = in_party();
        g.group_type = GROUPTYPE_RAID;
        g.leader = ME;
        assert!(g.in_raid());
        g
    }

    /// In a raid map the line names the row's difficulty, whatever was picked (`0x524853`).
    #[test]
    fn a_raid_map_names_its_rows_difficulty() {
        let mut g = GroupState::default();
        let map = RaidMap::Raid(Some("RAID_DIFFICULTY_40PLAYER".into()));
        let (request, lines) = g.apply_raid_difficulty(set(1, true, true), &map, ME);
        assert!(request.is_none());
        assert_eq!(keys(&lines), ["ERR_RAID_DIFFICULTY_CHANGED_S"]);
        assert_eq!(
            lines[0].args,
            vec![FillArg::Global("RAID_DIFFICULTY_40PLAYER".into())]
        );
        assert_eq!(g.difficulties.raid, 1);

        let mut g = GroupState::default();
        let (_, lines) = g.apply_raid_difficulty(set(1, true, true), &RaidMap::Raid(None), ME);
        assert!(lines.is_empty(), "no row, no line");
    }

    /// The row is the current map's at the instance difficulty, off the client's own tables.
    #[test]
    fn a_raid_maps_row_is_read_at_the_instance_difficulty() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let maps = benilla_assets::MapCatalogRes(
            benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc"),
        );
        let rows = benilla_formats::load_map_difficulties(&mut chain).expect("MapDifficulty.dbc");
        let of = |map, difficulty| RaidMap::of(Some(map), Some(&maps), &rows, difficulty);
        let name = |map, difficulty| {
            benilla_formats::find_map_difficulty(&rows, map, difficulty)
                .expect("row")
                .difficulty_string
                .clone()
        };
        // Naxxramas has a row per size; Molten Core only the first.
        assert_eq!(of(533, 1), RaidMap::Raid(Some(name(533, 1))));
        assert_ne!(name(533, 0), name(533, 1));
        assert_eq!(of(409, 3), RaidMap::Raid(None));
        assert_eq!(of(631, 0), RaidMap::Dynamic { raid_map: true });
        assert_eq!(of(0, 0), RaidMap::Other);
    }

    /// The dynamic leg's gate (`0x52cbc0`): a raid map, a raid, and us leading it.
    #[test]
    fn a_dynamic_maps_request_is_the_raid_leaders() {
        let dynamic = RaidMap::Dynamic { raid_map: true };
        let sent = |mut g: GroupState, map: RaidMap, difficulty, group| {
            let (request, _) = g.apply_raid_difficulty(set(difficulty, true, group), &map, ME);
            match request {
                Some(ClientCommand::ChangePlayerDifficulty { difficulty }) => Some(difficulty),
                _ => None,
            }
        };
        // The heroic bit of the picked difficulty (`0x525600`).
        for (picked, asked) in [(0, 0), (1, 0), (2, 1), (3, 1)] {
            let got = sent(leading_a_raid(), dynamic.clone(), picked, true);
            assert_eq!(got, Some(asked), "difficulty {picked}");
        }
        assert_eq!(sent(leading_a_raid(), dynamic.clone(), 2, false), None);
        let not_raid_map = RaidMap::Dynamic { raid_map: false };
        assert_eq!(sent(leading_a_raid(), not_raid_map, 2, true), None);
        let mut party = leading_a_raid();
        party.group_type = 0;
        assert_eq!(sent(party, dynamic.clone(), 2, true), None);
        let mut member = leading_a_raid();
        member.leader = 0x11;
        assert_eq!(sent(member, dynamic, 2, true), None);
    }

    /// While `[0xbd1984]` is ahead the request is refused with the time left (`0x52d8e6`).
    #[test]
    fn a_dynamic_maps_request_waits_out_the_cooldown() {
        let dynamic = RaidMap::Dynamic { raid_map: true };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mut g = leading_a_raid();
        g.difficulty_cooldown_until = Some(now + 600);
        let (request, lines) = g.apply_raid_difficulty(set(2, true, true), &dynamic, ME);
        assert!(request.is_none());
        assert_eq!(keys(&lines), ["ERR_DIFFICULTY_CHANGE_COOLDOWN_S"]);
        assert!(
            matches!(lines[0].args[..], [FillArg::Duration(ms)] if (590_000..=600_000).contains(&ms))
        );
        g.difficulty_cooldown_until = Some(now - 1);
        let (request, lines) = g.apply_raid_difficulty(set(2, true, true), &dynamic, ME);
        assert!(request.is_some() && lines.is_empty());
    }
}
