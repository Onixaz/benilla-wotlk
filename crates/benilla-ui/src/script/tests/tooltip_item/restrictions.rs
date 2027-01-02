//! The race and class lines (`0x62ac08`-`0x62b0b2`) over the `ChrRaces` and `ChrClasses` rows.

use crate::script::*;

use super::{lines_of, script, with_chr_tables};

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const RED: [f32; 4] = [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0];

const DEATH_KNIGHT: i32 = 1 << 5;
const ALL_CLASSES: i32 = 0x5ff;
const ALL_RACES: i32 = 0x6ff;
/// Orc, Undead, Tauren, Troll and Blood Elf.
const HORDE: i32 = (1 << 1) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 9);

/// The lines under the name of an item with these masks, as a player of `race` and `class` reads
/// them.
fn restriction_lines(
    race_mask: i32,
    class_mask: i32,
    race: u32,
    class: u32,
) -> Vec<(String, [f32; 4])> {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_item_template(
        1,
        ItemTemplateView {
            name: "Thing".into(),
            allowable_race: race_mask,
            allowable_class: class_mask,
            ..Default::default()
        },
    );
    s.set_player_req_state(PlayerReqState {
        race_id: race,
        class_id: class,
        ..Default::default()
    });
    with_chr_tables(|| {
        s.run(
            r#"
            local a = CreateFrame("Button", "Slot"); a:SetPoint("CENTER", 0, 0)
            a:SetWidth(10); a:SetHeight(10)
            local tt = CreateFrame("GameTooltip", "TT")
            tt:SetOwner(a, "ANCHOR_RIGHT")
            SetItemByIdForTest(tt, 1)
        "#,
        )
        .unwrap();
    });
    assert!(s.take_errors().is_empty());
    lines_of(&mut s).split_off(1)
}

fn line(text: &str, color: [f32; 4]) -> (String, [f32; 4]) {
    (text.into(), color)
}

/// Death Knight is a row like any other: alone it makes the single line, with others it is listed
/// in record order, and a mask without it restricts.
#[test]
fn the_class_list_walks_every_chr_classes_row() {
    assert_eq!(
        restriction_lines(-1, DEATH_KNIGHT, 1, 6),
        [line("[CLASSES Death Knight]", WHITE)]
    );
    assert_eq!(
        restriction_lines(-1, DEATH_KNIGHT | 0x3, 1, 8),
        [line("[CLASSES Warrior, Paladin, Death Knight]", RED)]
    );
    assert_eq!(
        restriction_lines(-1, ALL_CLASSES & !DEATH_KNIGHT, 1, 6),
        [line(
            "[CLASSES Warrior, Paladin, Hunter, Rogue, Priest, Shaman, Mage, Warlock, Druid]",
            RED
        )]
    );
}

/// The race rows with flag bit `0x1` clear: Blood Elf and Draenei are listed and count towards the
/// restriction, and a row with the bit set does neither.
#[test]
fn the_race_list_walks_the_rows_without_flag_bit_1() {
    let horde = "[RACES Orc, Undead, Tauren, Troll, Blood Elf]";
    assert_eq!(restriction_lines(HORDE, -1, 10, 1), [line(horde, WHITE)]);
    assert_eq!(restriction_lines(HORDE, -1, 11, 1), [line(horde, RED)]);
    // Goblin's bit (`0x100`) is clear here, as in every playable-race mask.
    assert_eq!(restriction_lines(ALL_RACES, ALL_CLASSES, 1, 1), []);
    assert_eq!(restriction_lines(-1, -1, 1, 1), []);
    assert_eq!(
        restriction_lines(ALL_RACES & !(1 << 10), -1, 11, 1),
        [line(
            "[RACES Human, Orc, Dwarf, Night Elf, Undead, Tauren, Gnome, Troll, Blood Elf]",
            RED
        )]
    );
}

/// Both lists: races first, each red on its own.
#[test]
fn the_race_list_comes_before_the_class_list() {
    assert_eq!(
        restriction_lines(HORDE, DEATH_KNIGHT | 0x1, 2, 8),
        [
            line("[RACES Orc, Undead, Tauren, Troll, Blood Elf]", WHITE),
            line("[CLASSES Warrior, Death Knight]", RED),
        ]
    );
}

/// With no second bit in either mask there is one line, red unless every name in it is ours.
#[test]
fn one_race_and_one_class_make_the_single_line() {
    let blood_elf = 1 << 9;
    let text = "[ONLY Blood Elf Death Knight]";
    assert_eq!(
        restriction_lines(blood_elf, DEATH_KNIGHT, 10, 6),
        [line(text, WHITE)]
    );
    for (race, class) in [(2, 6), (10, 8)] {
        assert_eq!(
            restriction_lines(blood_elf, DEATH_KNIGHT, race, class),
            [line(text, RED)]
        );
    }
    // A mask of 0 names nothing: the other side alone, a race keeping its space.
    assert_eq!(
        restriction_lines(blood_elf, 0, 10, 6),
        [line("[ONLY Blood Elf ]", WHITE)]
    );
    assert_eq!(
        restriction_lines(0, DEATH_KNIGHT, 10, 6),
        [line("[ONLY Death Knight]", WHITE)]
    );
    assert_eq!(restriction_lines(0, 0, 10, 6), []);
    // A single bit no listed row holds (Goblin's) names nothing either.
    assert_eq!(restriction_lines(1 << 8, 0, 9, 6), []);
}
