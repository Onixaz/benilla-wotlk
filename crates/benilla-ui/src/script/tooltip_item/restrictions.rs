//! The race and class lines (`0x62ac08`-`0x62b0b2`), over the `ChrRaces` and `ChrClasses` rows.

use crate::script::item_stats::with_item_tables;

/// A line's key, the names that fill it, and whether the player passes it (white, else red).
pub(super) type Line = (&'static str, String, bool);

/// A row's bit is `id - 1`, the shift taken mod 32.
fn holds(mask: i32, id: u32) -> bool {
    mask & 1i32.wrapping_shl(id.wrapping_sub(1)) != 0
}

fn at_most_one_bit(mask: i32) -> bool {
    mask & mask.wrapping_sub(1) == 0
}

/// A list, when some row's bit is missing from the mask: the named rows joined by ", ".
fn list<'a>(
    key: &'static str,
    mask: i32,
    rows: impl Iterator<Item = (u32, &'a str)> + Clone,
    own: u32,
) -> Option<Line> {
    if rows.clone().all(|(id, _)| holds(mask, id)) {
        return None;
    }
    let (ids, names): (Vec<u32>, Vec<&str>) = rows.filter(|&(id, _)| holds(mask, id)).unzip();
    (!names.is_empty()).then(|| (key, names.join(", "), ids.contains(&own)))
}

/// The lines in emission order, for the player's `race` and `class` ids.
pub(super) fn restriction_lines(
    race_mask: i32,
    class_mask: i32,
    race: u32,
    class: u32,
) -> Vec<Line> {
    with_item_tables(|t| {
        // `ChrRaces` flag bit `0x1` leaves a row out; every `ChrClasses` row counts.
        let races = t
            .races
            .iter()
            .filter(|r| r.flags & 0x1 == 0)
            .map(|r| (r.id, r.name.as_str()));
        let classes = t.classes.iter().map(|c| (c.id, c.name.as_str()));
        // Neither mask has a second bit: one "%s Only" line, of the first row each mask holds.
        if at_most_one_bit(race_mask) && at_most_one_bit(class_mask) {
            let only_race = races.clone().find(|&(id, _)| holds(race_mask, id));
            let only_class = classes.clone().find(|&(id, _)| holds(class_mask, id));
            // The race's name keeps its space with no class after it (`"%s "`, `0xa26130`).
            let mut names = only_race.map_or_else(String::new, |(_, n)| format!("{n} "));
            names.push_str(only_class.map_or("", |(_, n)| n));
            let ok = only_race.is_none_or(|(id, _)| id == race)
                && only_class.is_none_or(|(id, _)| id == class);
            let line = (!names.is_empty()).then_some(("RACE_CLASS_ONLY", names, ok));
            return line.into_iter().collect();
        }
        [
            list("ITEM_RACES_ALLOWED", race_mask, races, race),
            list("ITEM_CLASSES_ALLOWED", class_mask, classes, class),
        ]
        .into_iter()
        .flatten()
        .collect()
    })
}
