//! The `/who` answer's names: a row's race, class and zone resolved through the DBCs as
//! `GetWhoInfo` (`0x6b4a80`) and the chat print (`0x6b5030`) resolve them, the friend row's class
//! and zone as `GetFriendInfo` (`0x6b4130`) does, and the chat lines an answer prints.

use benilla_formats::{AreaTableCatalog, ChrClassNames, CreateRaceRow};
use benilla_protocol::messages::WhoEntry;
use benilla_ui::script::{WhoInfo, WhoRecords};
use bevy::prelude::*;

use super::Friend;
use crate::area::AreaTableRes;
use crate::chr_classes::ChrClassTable;
use crate::entities::CharCreate;
use crate::names::NameCache;

/// The chat-routed `/who` templates (`0x6b5030`, the count at `0x6b8912`). FrameXML never names
/// them: the engine prints these lines itself.
const WHO_KEYS: [&str; 3] = [
    "WHO_LIST_FORMAT",
    "WHO_LIST_GUILD_FORMAT",
    "WHO_NUM_RESULTS",
];

/// The most rows that print to chat when the Who frame does not claim an answer. `SMSG_WHO`
/// (`0x6b8766`-`0x6b8795`) prints the rows and the count with no event when the wire count is at
/// most a limit CVar's value, else fires `WHO_LIST_UPDATE` (`0x6b8960`); with `SetWhoToUI` set the
/// event always fires. Nothing in 12340 sets that CVar's pointer (`0xc7bfe8`), so its fallback 3
/// (`0x6b8788`) is the limit.
pub(super) const WHO_CHAT_MAX: u32 = 3;

/// Whether an answer of `count` prints to chat (`0x6b8766`, the battlefield pass's twin at
/// `0x6b8317` against the server's total).
pub(super) fn prints(to_ui: bool, count: u32) -> bool {
    !to_ui && count <= WHO_CHAT_MAX
}

/// The tables a `/who` row resolves its ids through, and `UNKNOWN`'s text for an id with no row.
#[derive(Default)]
pub(super) struct WhoNames<'a> {
    pub(super) areas: Option<&'a AreaTableCatalog>,
    pub(super) races: &'a [CreateRaceRow],
    pub(super) classes: &'a [ChrClassNames],
    pub(super) unknown: String,
}

/// The three tables out of the `World`.
pub(super) fn with_names<R>(world: &World, unknown: String, f: impl FnOnce(&WhoNames) -> R) -> R {
    let names = WhoNames {
        areas: world.get_resource::<AreaTableRes>().map(|a| &a.0),
        races: world
            .get_resource::<CharCreate>()
            .map_or(&[], |r| r.0.race_rows()),
        classes: world
            .get_resource::<ChrClassTable>()
            .map_or(&[], |c| c.0.names()),
        unknown,
    };
    f(&names)
}

/// The race and class display names (`0x715970`, `0x7159e0`): the gender's own column, else the
/// other gender's, else `Name_lang`; a gender past 1 takes `Name_lang`.
pub(super) fn gendered<'a>(name: &'a str, female: &'a str, male: &'a str, gender: u8) -> &'a str {
    let order = match gender {
        0 => [male, female],
        1 => [female, male],
        _ => return name,
    };
    order.into_iter().find(|s| !s.is_empty()).unwrap_or(name)
}

/// One `/who` row, ids resolved as `GetWhoInfo` does (`0x6b4a80`): race and class in the row's
/// gender, `UNKNOWN` for an id with no row; the wire carries class before race, the Lua API race
/// first.
pub(super) fn who_row(entry: &WhoEntry, names: &WhoNames) -> WhoInfo {
    let race = names.races.iter().find(|r| u32::from(r.id) == entry.race);
    let class = names.classes.iter().find(|c| c.id == entry.class);
    let zone = names.areas.and_then(|a| a.name(entry.zone));
    let shown = |s: Option<&str>| s.unwrap_or(&names.unknown).to_string();
    WhoInfo {
        name: entry.name.clone(),
        guild: entry.guild.clone(),
        level: entry.level,
        race: shown(race.map(|r| gendered(&r.name, &r.name_female, &r.name_male, entry.gender))),
        class: shown(class.map(|c| gendered(&c.name, &c.female, &c.male, entry.gender))),
        zone: shown(zone),
        class_file: class.map(|c| c.file.clone()),
        records: WhoRecords {
            race: race.map(|r| r.name.clone()),
            class: class.map(|c| c.name.clone()),
            zone: zone.map(str::to_string),
        },
    }
}

/// The chat print of one row (`0x6b5030`): `WHO_LIST_GUILD_FORMAT` with a guild, else
/// `WHO_LIST_FORMAT`, filled in order: name, name, level, race, class, [guild,] zone.
pub(super) fn who_line(row: &WhoInfo, text: &dyn Fn(&str) -> String) -> String {
    use benilla_ui::strings::{fill, Arg};
    let key = if row.guild.is_empty() {
        WHO_KEYS[0]
    } else {
        WHO_KEYS[1]
    };
    let mut args = vec![
        Arg::S(&row.name),
        Arg::S(&row.name),
        Arg::D(i64::from(row.level)),
        Arg::S(&row.race),
        Arg::S(&row.class),
    ];
    if !row.guild.is_empty() {
        args.push(Arg::S(&row.guild));
    }
    args.push(Arg::S(&row.zone));
    fill(&text(key), &args)
}

/// Order `(row, entry)` pairs by the chain over the resolved rows (`0x6b4c80`). An insertion sort,
/// as [`benilla_ui::script::WhoSortChain::sort`]: like `qsort` it cannot fail on the comparator's
/// ties between a missing record and a present one, which are not a total order.
pub(super) fn sort_rows<T>(chain: &benilla_ui::script::WhoSortChain, rows: &mut [(WhoInfo, T)]) {
    for i in 1..rows.len() {
        let mut j = i;
        while j > 0 && chain.compare(&rows[j - 1].0, &rows[j].0) == std::cmp::Ordering::Greater {
            rows.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// The count line (`0x6b8912`): `WHO_NUM_RESULTS` with the wire's rows plus the local ones.
pub(super) fn count_line(count: u32, text: &dyn Fn(&str) -> String) -> String {
    benilla_ui::strings::fill(
        &text(WHO_KEYS[2]),
        &[benilla_ui::strings::Arg::D(i64::from(count))],
    )
}

/// `GetFriendInfo`'s class (`0x6b4130`): with a `ChrClasses` row for the friend's class, the
/// name-cache record's class in its gender, else the row's name; no row reads `UNKNOWN`.
pub(super) fn friend_class(
    friend: &Friend,
    names: &NameCache,
    classes: &[ChrClassNames],
) -> Option<String> {
    let row = classes.iter().find(|c| c.id == friend.class)?;
    let shown = names
        .player_traits(friend.guid)
        .and_then(|(_, class, gender)| {
            let cached = classes.iter().find(|c| c.id == u32::from(class))?;
            Some(gendered(&cached.name, &cached.female, &cached.male, gender))
        })
        .unwrap_or(&row.name);
    Some(shown.to_string())
}

/// `GetFriendInfo`'s zone: the area's name, or its parent zone's for a subzone, one hop.
pub(super) fn friend_area(areas: &AreaTableCatalog, area: u32) -> Option<String> {
    let row = areas.get(area)?;
    let shown = match row.zone_id {
        0 => row,
        parent => areas.get(parent).unwrap_or(row),
    };
    Some(shown.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_names() -> WhoNames<'static> {
        WhoNames {
            unknown: "UNKNOWN".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_small_answer_goes_to_chat_and_a_large_one_to_the_frame() {
        // The wire count routes: 57 rows sent but 50 kept still go to the frame.
        assert!(!prints(false, 57));
        assert!(prints(false, 0));
        assert!(prints(false, 3), "three still print");
        assert!(!prints(false, 4), "four go to the frame");
        // With the frame open, every answer is the frame's.
        for shown in 0..=4 {
            assert!(!prints(true, shown));
        }
    }

    /// An id with no row shows `UNKNOWN` (`0x6b4b56`), has no class file name (`0x6b4c2b`), and
    /// carries no record name for the comparator.
    #[test]
    fn an_unresolvable_id_shows_unknown_and_has_no_record() {
        let row = who_row(
            &WhoEntry {
                name: "Nobody".into(),
                level: 1,
                class: 200,
                race: 200,
                zone: 999_999,
                ..Default::default()
            },
            &no_names(),
        );
        assert_eq!(
            (row.class.as_str(), row.race.as_str(), row.zone.as_str()),
            ("UNKNOWN", "UNKNOWN", "UNKNOWN")
        );
        assert_eq!(row.class_file, None);
        assert_eq!(row.records, WhoRecords::default());
    }

    /// A female row takes the female column, falling back to the male one, then `Name_lang`.
    #[test]
    fn race_and_class_follow_the_rows_gender() {
        let races = [CreateRaceRow {
            id: 10,
            name: "Neutral".into(),
            name_female: "She".into(),
            name_male: "He".into(),
            ..Default::default()
        }];
        let classes = [ChrClassNames {
            id: 6,
            file: "DEATHKNIGHT".into(),
            name: "Plain".into(),
            male: "Only male".into(),
            ..Default::default()
        }];
        let names = WhoNames {
            races: &races,
            classes: &classes,
            ..no_names()
        };
        let row = |gender| {
            who_row(
                &WhoEntry {
                    class: 6,
                    race: 10,
                    gender,
                    ..Default::default()
                },
                &names,
            )
        };
        let female = row(1);
        assert_eq!(
            (female.race.as_str(), female.class.as_str()),
            ("She", "Only male")
        );
        assert_eq!(female.class_file.as_deref(), Some("DEATHKNIGHT"));
        assert_eq!(female.records.race.as_deref(), Some("Neutral"));
        assert_eq!(female.records.class.as_deref(), Some("Plain"));
        let male = row(0);
        assert_eq!(
            (male.race.as_str(), male.class.as_str()),
            ("He", "Only male")
        );
        let other = row(2);
        assert_eq!(
            (other.race.as_str(), other.class.as_str()),
            ("Neutral", "Plain")
        );
    }

    /// Against the shipped strings: the guilded template takes a seventh fill, and the count line
    /// takes `WHO_NUM_RESULTS`, which has no `_P1` twin in 3.3.5a.
    #[test]
    fn who_lines_fill_both_specifiers() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let vm = benilla_ui::script::UiScript::new().expect("VM");
        vm.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let get = |key: &str| vm.engine_text(key);

        let row =
            |name: &str, level: u32, guild: &str, race: &str, class: &str, zone: &str| WhoInfo {
                name: name.into(),
                level,
                guild: guild.into(),
                race: race.into(),
                class: class.into(),
                zone: zone.into(),
                ..Default::default()
            };
        assert_eq!(
            who_line(
                &row("Tigole", 40, "Legacy", "Human", "Rogue", "Westfall"),
                &get
            ),
            "|Hplayer:Tigole|h[Tigole]|h: Level 40 Human Rogue <Legacy> - Westfall"
        );
        assert_eq!(
            who_line(
                &row("Solo", 5, "", "Dwarf", "Priest", "Coldridge Valley"),
                &get
            ),
            "|Hplayer:Solo|h[Solo]|h: Level 5 Dwarf Priest - Coldridge Valley",
            "the unguilded template skips the guild fill"
        );
        assert!(vm.global_text("WHO_NUM_RESULTS_P1").is_empty());
        let count = benilla_ui::strings::fill(
            &vm.global_text("WHO_NUM_RESULTS"),
            &[benilla_ui::strings::Arg::D(2)],
        );
        assert!(!count.is_empty());
        assert_eq!(count_line(2, &get), count);
    }

    #[test]
    fn the_friend_zone_is_the_parent_zone_one_hop() {
        let areas = AreaTableCatalog::from_rows(
            [
                (1519, "Stormwind City", 0),
                (5148, "Trade District", 1519),
                (77, "Orphan", 9),
            ]
            .into_iter()
            .map(|(id, name, zone_id)| {
                (
                    id,
                    benilla_formats::AreaTableRow {
                        map_id: 0,
                        zone_id,
                        explore_flag: 0,
                        flags: 0,
                        faction_group_mask: 0,
                        exploration_level: 0,
                        name: name.to_string(),
                        ambient_multiplier: 0.0,
                    },
                )
            })
            .collect(),
        );
        assert_eq!(friend_area(&areas, 5148).as_deref(), Some("Stormwind City"));
        assert_eq!(friend_area(&areas, 1519).as_deref(), Some("Stormwind City"));
        assert_eq!(
            friend_area(&areas, 77).as_deref(),
            Some("Orphan"),
            "a missing parent"
        );
        assert_eq!(friend_area(&areas, 0), None, "no row reads UNKNOWN");
    }
}
