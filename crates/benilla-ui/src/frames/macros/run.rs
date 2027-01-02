//! What a macro's command line names for the action bar: an item or a spell, as the slot resolvers
//! (`0x5a8070`, `0x5a8c30`) return it.

use crate::frames::chat::commands::MacroCommandKind;

/// The player's slots an index form can name: equipment and the bag slots.
const INVENTORY_SLOTS: i64 = 23;

/// The backpack's end in the same slot run, which the `0 <slot>` form reaches.
const BACKPACK_END: i64 = 39;

/// The backpack's first slot in that run.
const BACKPACK_FIRST: i64 = 23;

/// The first equipped bag's slot.
const FIRST_BAG: i64 = 19;

/// The equipped bags a `<bag> <slot>` form names.
const BAGS: i64 = 4;

/// What a macro record is bound to, the reference's `[rec+0x564]`, `[rec+0x568]` and `[rec+0x56c]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoundSpell {
    /// No command line binds: a usable macro with no spell state.
    #[default]
    None,
    /// Spell `-1`: a command that names nothing; the bar greys the slot.
    Unresolved,
    /// A player-book spell id (`[rec+0x56c] == 0`): the slot shows that spell's state.
    Spell(u32),
    /// A pet-book spell id (`[rec+0x56c] == 1`): the slot reads pet usability, cooldown and autocast.
    PetSpell(u32),
    /// An item id: the slot reads as that item's.
    Item(u32),
}

/// One kept line of a macro body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroCommand {
    pub kind: MacroCommandKind,
    /// The line past its command, trimmed of spaces.
    pub text: String,
}

/// A macro body as parsed: the commands the resolve reads, in line order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub commands: Vec<MacroCommand>,
    /// A `#showtooltip` line (`[rec+0x570]`).
    pub show_tooltip: bool,
    /// Resolved again every frame while on the bar (`[rec+0x574]`).
    pub dynamic: bool,
}

impl Program {
    /// The lines that open with `[...]` up to the first line read as it stands (`0x565114`).
    pub fn leading_option_lines(&self) -> impl Iterator<Item = &str> {
        self.commands
            .iter()
            .map(|c| c.text.as_str())
            .take_while(|t| t.starts_with('['))
    }
}

/// A line the resolve reads (`0x565100`-`0x56514d`): its kind and the scan's chosen text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickedLine<'a> {
    pub kind: MacroCommandKind,
    pub text: &'a str,
}

/// The resolve's pick: the line it binds, if any, and the target cell a passing group wrote (`0x5ef676`), kept across lines and read at `0x565381`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick<'a> {
    pub line: Option<PickedLine<'a>>,
    pub target: u64,
}

/// Pick the line the resolve reads (`0x565100`-`0x56514d`): a `[` line through `evaluate` (`0x5f0df0`), first pass with non-empty text, else the first line as it stands; a passing group's target (`Some(&cell)`) replaces the cell's value whatever its text, an option with no group leaves it, and no line left binds nothing.
pub fn pick_line<'a>(
    commands: impl IntoIterator<Item = (MacroCommandKind, &'a str)>,
    mut evaluate: impl FnMut(&'a str) -> Option<(&'a str, Option<u64>)>,
) -> Pick<'a> {
    let mut target = 0;
    for (kind, text) in commands {
        if text.starts_with('[') {
            if let Some((chosen, written)) = evaluate(text) {
                if let Some(guid) = written {
                    target = guid;
                }
                if !chosen.is_empty() {
                    return Pick {
                        line: Some(PickedLine { kind, text: chosen }),
                        target,
                    };
                }
            }
        } else {
            return Pick {
                line: Some(PickedLine { kind, text }),
                target,
            };
        }
    }
    Pick { line: None, target }
}

/// The picked line's `/castsequence` text (`0x56522c`), `None` for another kind or no line.
pub fn sequence_text(picked: Option<PickedLine<'_>>) -> Option<&str> {
    let line = picked?;
    (line.kind == MacroCommandKind::Sequence).then_some(line.text)
}

/// A macro body's non-empty lines, each trimmed.
pub fn macro_lines(body: &str) -> impl Iterator<Item = &str> {
    body.split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
}

/// The reference's substring read (`0x5eea40`): leading and trailing spaces off, and only spaces.
pub fn spaces_off(s: &str) -> &str {
    s.trim_matches(' ')
}

pub fn starts_with_digit(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit())
}

/// `/equipslot`'s argument past its slot number.
pub fn past_slot_number(s: &str) -> &str {
    s.trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(' ')
}

/// A slot named by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemAt {
    /// A slot of the player's own run: `13`, or `0 1` into the backpack.
    Player(u8),
    /// A slot of an equipped bag, by the bag's player slot: `1 3`.
    Bag { bag: u8, slot: u32 },
}

/// The number a word opens with (`0x5eeb00`), 0 for none.
pub fn leading_number(word: &str) -> i64 {
    word.bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, d| {
            n.saturating_mul(10).saturating_add(i64::from(d - b'0'))
        })
}

/// The slot a `<slot>` or `<bag> <slot>` argument names (`0x5651b4`-`0x56530c`), `None` outside
/// the slots it can reach.
pub fn item_at(text: &str) -> Option<ItemAt> {
    let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
    let second = spaces_off(rest);
    let player = |slot: i64, end: i64| {
        (0..end)
            .contains(&slot)
            .then_some(ItemAt::Player(slot as u8))
    };
    if second.is_empty() {
        return player(leading_number(first) - 1, INVENTORY_SLOTS);
    }
    let bag = leading_number(first) - 1;
    let slot = leading_number(second) - 1;
    if bag == -1 {
        return player(slot.saturating_add(BACKPACK_FIRST), BACKPACK_END);
    }
    if !(0..BAGS).contains(&bag) {
        return None;
    }
    Some(ItemAt::Bag {
        bag: (FIRST_BAG + bag) as u8,
        slot: u32::try_from(slot).ok()?,
    })
}

/// What the resolve asks of the game.
pub trait MacroLookups {
    /// The item a name or an `item:` link names (`0x709de0`), 0 for none.
    fn item_by_name(&mut self, name: &str) -> u32;
    /// The spell a name casts and whether it came from the pet book (`0x540200` -> `0x53f5e0`).
    fn spell_by_name(&mut self, name: &str) -> Option<(u32, bool)>;
    /// The entry of the item in a slot.
    fn item_at(&mut self, at: ItemAt) -> Option<u32>;
}

/// The binding half (`0x56519e`-`0x56537f`): random cut at its first comma, sequence replaced by `answer`, equipslot past its number, item before spell, a number a slot.
pub fn resolve_line(
    picked: Option<PickedLine<'_>>,
    answer: Option<&str>,
    lookups: &mut impl MacroLookups,
) -> BoundSpell {
    let Some(line) = picked else {
        return BoundSpell::None;
    };
    let text = match line.kind {
        MacroCommandKind::Random => spaces_off(line.text.split(',').next().unwrap_or(line.text)),
        MacroCommandKind::Sequence => spaces_off(answer.unwrap_or(line.text)),
        MacroCommandKind::EquipToSlot => past_slot_number(line.text),
        _ => line.text,
    };
    if starts_with_digit(text) {
        return item_at(text)
            .and_then(|at| lookups.item_at(at))
            .map_or(BoundSpell::Unresolved, BoundSpell::Item);
    }
    match lookups.item_by_name(text) {
        0 => {}
        item => return BoundSpell::Item(item),
    }
    if matches!(
        line.kind,
        MacroCommandKind::Equip | MacroCommandKind::EquipToSlot
    ) {
        return BoundSpell::Unresolved;
    }
    match lookups.spell_by_name(text) {
        Some((id, true)) => BoundSpell::PetSpell(id),
        Some((id, false)) => BoundSpell::Spell(id),
        None => BoundSpell::Unresolved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_lines_trims_blanks_and_windows_line_endings() {
        let body = "/cast Fireball\r\n\r\n  /say pew  \n";
        let lines: Vec<&str> = macro_lines(body).collect();
        assert_eq!(lines, ["/cast Fireball", "/say pew"]);
    }
}
