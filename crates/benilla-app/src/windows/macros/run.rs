//! A macro body's command lines, and what it binds for the action bar.
//!
//! A macro slot reads its cooldown, usability, range, count and checked state off the item or the
//! spell its record is bound to (`[rec+0x568]`, `[rec+0x564]`) and its target guid (`[rec+0x578]`),
//! which the slot resolvers (`0x5a8070`, `0x5a8c30`) return for a macro. The parse (`0x565c40`)
//! keeps the lines that name one: the `/cast`, `/castrandom`, `/castsequence`, `/use`,
//! `/userandom`, `/equip` and `/equipslot` commands, and `#show` and `#showtooltip`. The resolve
//! (`0x5650c0`) picks the first line whose `[...]` groups pass (`0x565100`-`0x56514d`) and reads
//! it again whenever the book or the items move, and every frame for a dynamic macro on the bar
//! (`0x566660`).
//!
//! `[rec+0x56c]` is the book the spell resolved from, 0 the player's and 1 the pet's (`0x540200` ->
//! `0x53f5e0`).

use crate::windows::chat::commands::SlashCommands;
use benilla_ui::frames::chat::commands::MacroCommandKind;
use benilla_ui::frames::macros::run::{
    past_slot_number, spaces_off, starts_with_digit, MacroCommand, Program,
};

/// The parse (`0x565c40`). A line's first word is a command alias, matched whole and without case,
/// or starts with `#show`; any other line is passed over, as is a command with no argument. An
/// argument of `none` ends the walk. A command is dynamic as a `/castsequence`, when it opens with
/// an option group, or when it names a slot by number; the walk ends at a `#show` line, or at a
/// kept line with no dynamic one up to it.
pub(crate) fn parse(table: &SlashCommands, body: &str) -> Program {
    let mut program = Program::default();
    for line in body.split('\n') {
        let line = spaces_off(line.trim_end_matches('\r'));
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let kind = if command.starts_with('/') {
            let Some(kind) = table.macro_command(command) else {
                continue;
            };
            kind
        } else if let Some(show) = command.strip_prefix("#show") {
            program.show_tooltip |= show.starts_with("tooltip");
            MacroCommandKind::Show
        } else {
            continue;
        };
        let text = spaces_off(rest);
        if text.is_empty() {
            continue;
        }
        if text == "none" {
            break;
        }
        let named = if kind == MacroCommandKind::EquipToSlot {
            past_slot_number(text)
        } else {
            text
        };
        if kind == MacroCommandKind::Sequence || text.starts_with('[') || starts_with_digit(named) {
            program.dynamic = true;
        }
        program.commands.push(MacroCommand {
            kind,
            text: text.to_string(),
        });
        if kind == MacroCommandKind::Show || !program.dynamic {
            break;
        }
    }
    program
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_ui::frames::macros::run::{
        item_at, leading_number, pick_line, resolve_line, sequence_text, BoundSpell, ItemAt,
        MacroLookups, Pick,
    };

    /// The shipped aliases, built through the global-string reader as boot builds it.
    fn table() -> SlashCommands {
        SlashCommands::build(
            |name| {
                let alias = match name {
                    "SLASH_CAST1" => "/cast",
                    "SLASH_CAST2" => "/spell",
                    "SLASH_CASTRANDOM1" => "/castrandom",
                    "SLASH_CASTSEQUENCE1" => "/castsequence",
                    "SLASH_USE1" => "/use",
                    "SLASH_USERANDOM1" => "/userandom",
                    "SLASH_EQUIP1" => "/equip",
                    "SLASH_EQUIP_TO_SLOT1" => "/equipslot",
                    _ => return None,
                };
                Some(alias.to_string())
            },
            |_| None,
        )
    }

    /// Two items by name, two spells, and what sits in two slots.
    struct Game;

    impl MacroLookups for Game {
        fn item_by_name(&mut self, name: &str) -> u32 {
            match name.to_lowercase().as_str() {
                "hearthstone" => 6948,
                "linen cloth" => 2589,
                _ => name
                    .find("item:")
                    .map_or(0, |at| leading_number(&name[at + 5..]) as u32),
            }
        }

        fn spell_by_name(&mut self, name: &str) -> Option<(u32, bool)> {
            match name.to_lowercase().as_str() {
                "fireball" => Some((133, false)),
                "frostbolt" => Some((116, false)),
                "bite" => Some((17253, true)),
                _ => None,
            }
        }

        fn item_at(&mut self, at: ItemAt) -> Option<u32> {
            match at {
                ItemAt::Player(12) => Some(1000),
                ItemAt::Player(23) => Some(2000),
                ItemAt::Bag { bag: 19, slot: 2 } => Some(3000),
                _ => None,
            }
        }
    }

    /// `pick_line` over `program`, `evaluate` answering its option groups.
    #[allow(clippy::redundant_closure)] // the closure coerces the answer to the program's lifetime
    fn pick<'a>(
        program: &'a Program,
        mut evaluate: impl FnMut(&str) -> Option<(&'static str, Option<u64>)>,
    ) -> Pick<'a> {
        pick_line(
            program.commands.iter().map(|c| (c.kind, c.text.as_str())),
            |options| evaluate(options),
        )
    }

    fn bound(body: &str) -> BoundSpell {
        let program = parse(&table(), body);
        resolve_line(pick(&program, |_| None).line, None, &mut Game)
    }

    /// The picked line's text for `body`, `evaluate` answering its option groups.
    fn picked(
        program: &Program,
        evaluate: impl FnMut(&str) -> Option<(&'static str, Option<u64>)>,
    ) -> Option<(&str, u64)> {
        let pick = pick(program, evaluate);
        let target = pick.target;
        pick.line.map(|line| (line.text, target))
    }

    #[test]
    fn the_parse_keeps_the_first_command_line_that_names_something() {
        let first = |body: &str| {
            parse(&table(), body)
                .commands
                .first()
                .map(|c| (c.kind, c.text.clone()))
        };
        let cast = |text: &str| Some((MacroCommandKind::Cast, text.to_string()));
        assert_eq!(
            first("/target Bob\n/cast Fireball\n/say pew"),
            cast("Fireball")
        );
        assert_eq!(first("/spell Frostbolt"), cast("Frostbolt"));
        assert_eq!(first("/use Hearthstone"), cast("Hearthstone"));
        assert_eq!(first("  /CAST   Fireball  \r"), cast("Fireball"));
        // A bare command is passed over; a tab does not separate.
        assert_eq!(first("/cast\n/cast Frostbolt"), cast("Frostbolt"));
        assert_eq!(first("/cast\tFireball\n/cast Frostbolt"), cast("Frostbolt"));
        // `none` ends the walk.
        assert_eq!(first("/cast none\n/cast Frostbolt"), None);
        assert_eq!(first("/say hello\n# note\n/target Bob"), None);
        // 12340 reads no `CastSpellByName(` call.
        assert_eq!(first(r#"/script CastSpellByName("Fireball")"#), None);
    }

    #[test]
    fn show_lines_end_the_walk_and_note_the_tooltip() {
        let p = parse(&table(), "#showtooltip Frostbolt\n/cast Fireball");
        assert!(p.show_tooltip && !p.dynamic);
        assert_eq!(p.commands.len(), 1);
        assert_eq!(
            bound("#show Frostbolt\n/cast Fireball"),
            BoundSpell::Spell(116)
        );
        // With no argument it names nothing, and the next line binds.
        let p = parse(&table(), "#showtooltip\n/cast Fireball");
        assert!(p.show_tooltip);
        assert_eq!(p.commands[0].kind, MacroCommandKind::Cast);
        assert!(!parse(&table(), "#show Frostbolt").show_tooltip);
    }

    /// A sequence, a slot number and an option group make a macro dynamic, and the walk keeps
    /// going past a dynamic line.
    #[test]
    fn dynamic_lines_are_marked_and_the_walk_goes_on() {
        let dynamic = |body: &str| parse(&table(), body).dynamic;
        assert!(!dynamic("/cast Fireball"));
        assert!(!dynamic("/use Hearthstone"));
        assert!(!dynamic("/equip Hearthstone"));
        assert!(!dynamic("/equipslot 16 Hearthstone"));
        assert!(dynamic("/use 13"));
        assert!(dynamic("/use 0 1"));
        assert!(dynamic("/equipslot 16 13"));
        assert!(dynamic("/castsequence Fireball, Frostbolt"));
        assert!(dynamic("/cast [mod] Fireball"));
        assert_eq!(
            parse(&table(), "/use 13\n/cast Fireball\n/cast Frostbolt")
                .commands
                .len(),
            3
        );
        assert_eq!(parse(&table(), "/cast Fireball\n/use 13").commands.len(), 1);
    }

    #[test]
    fn a_name_binds_an_item_before_a_spell() {
        assert_eq!(bound("/use Hearthstone"), BoundSpell::Item(6948));
        assert_eq!(bound("/cast linen cloth"), BoundSpell::Item(2589));
        assert_eq!(bound("/use item:6948"), BoundSpell::Item(6948));
        assert_eq!(bound("/use Fireball"), BoundSpell::Spell(133));
        assert_eq!(bound("/equip Hearthstone"), BoundSpell::Item(6948));
        assert_eq!(bound("/equipslot 16 Hearthstone"), BoundSpell::Item(6948));
        // The equip commands take no spell.
        assert_eq!(bound("/equip Fireball"), BoundSpell::Unresolved);
        assert_eq!(bound("/cast Pyroblast"), BoundSpell::Unresolved);
        assert_eq!(bound("/say hi"), BoundSpell::None);
    }

    #[test]
    fn a_random_list_binds_its_first_entry() {
        assert_eq!(
            bound("/castrandom Frostbolt, Fireball"),
            BoundSpell::Spell(116)
        );
        assert_eq!(
            bound("/userandom Hearthstone,Fireball"),
            BoundSpell::Item(6948)
        );
    }

    #[test]
    fn a_sequence_binds_what_the_query_answers() {
        let p = parse(&table(), "/castsequence reset=5 Fireball, Frostbolt");
        let line = pick(&p, |_| None).line;
        assert_eq!(sequence_text(line), Some("reset=5 Fireball, Frostbolt"));
        assert_eq!(
            resolve_line(line, Some("frostbolt"), &mut Game),
            BoundSpell::Spell(116)
        );
        assert_eq!(
            resolve_line(line, Some("hearthstone"), &mut Game),
            BoundSpell::Item(6948)
        );
        assert_eq!(
            resolve_line(line, Some("13"), &mut Game),
            BoundSpell::Item(1000)
        );
        // With no answer the whole argument is the name, which names nothing.
        assert_eq!(resolve_line(line, None, &mut Game), BoundSpell::Unresolved);
        let cast = parse(&table(), "/cast Fireball");
        assert_eq!(sequence_text(pick(&cast, |_| None).line), None);
    }

    #[test]
    fn a_number_names_a_slot() {
        assert_eq!(item_at("13"), Some(ItemAt::Player(12)));
        assert_eq!(item_at("23"), Some(ItemAt::Player(22)));
        assert_eq!(item_at("24"), None);
        assert_eq!(item_at("0"), None);
        assert_eq!(item_at("0 1"), Some(ItemAt::Player(23)));
        assert_eq!(item_at("0 16"), Some(ItemAt::Player(38)));
        assert_eq!(item_at("0 17"), None);
        // The backpack form's slot 0 falls back onto the last bag slot.
        assert_eq!(item_at("0 0"), Some(ItemAt::Player(22)));
        assert_eq!(item_at("1  3"), Some(ItemAt::Bag { bag: 19, slot: 2 }));
        assert_eq!(item_at("4 1"), Some(ItemAt::Bag { bag: 22, slot: 0 }));
        assert_eq!(item_at("5 1"), None);
        assert_eq!(item_at("1 0"), None);

        assert_eq!(bound("/use 13"), BoundSpell::Item(1000));
        assert_eq!(bound("/use 0 1"), BoundSpell::Item(2000));
        assert_eq!(bound("/use 1 3"), BoundSpell::Item(3000));
        assert_eq!(bound("/use 14"), BoundSpell::Unresolved);
        assert_eq!(bound("/equipslot 16 13"), BoundSpell::Item(1000));
    }

    /// The option scan (`0x565100`-`0x56514d`): first pass with non-empty text, fall-through, plain lines as they stand.
    #[test]
    fn the_option_scan_picks_the_first_line_that_passes_with_text() {
        // Both groups fail: nothing binds, not spell -1.
        let p = parse(&table(), "/cast [mod:shift] Fireball");
        assert!(picked(&p, |_| None).is_none());
        assert_eq!(bound("/cast [mod:shift] Fireball"), BoundSpell::None);
        // Shift: the group passes, its text is the spell name.
        assert_eq!(
            picked(&p, |_| Some(("Fireball", Some(0)))).map(|(t, _)| t),
            Some("Fireball")
        );
        let picked_line = pick(&p, |_| Some(("Fireball", Some(7))));
        let line = picked_line.line;
        assert_eq!(line.map(|l| l.kind), Some(MacroCommandKind::Cast));
        assert_eq!(resolve_line(line, None, &mut Game), BoundSpell::Spell(133));
        assert_eq!(picked_line.target, 7);
        // A passing group's target stays for the next plain line; a later passing group clears it.
        let p = parse(&table(), "/cast [target=focus]\n/cast Fireball");
        let got = pick(&p, |o| (o == "[target=focus]").then_some(("", Some(9))));
        assert_eq!(got.line.map(|l| l.text), Some("Fireball"));
        assert_eq!(got.target, 9);
        let p = parse(&table(), "/cast [target=focus]\n/cast [nomod] Fireball");
        let got = pick(&p, |o| {
            (o == "[target=focus]")
                .then_some(("", Some(9)))
                .or((o == "[nomod] Fireball").then_some(("Fireball", Some(0))))
        });
        assert_eq!(got.line.map(|l| l.text), Some("Fireball"));
        assert_eq!(
            got.target, 0,
            "a passing group with no target clears the cell"
        );
        // An option with no group leaves the cell (`0x5f0fb5` writes the text alone).
        let p = parse(&table(), "/cast [target=focus]\n/cast [mod] ; Fireball");
        let got = pick(&p, |o| {
            (o == "[target=focus]")
                .then_some(("", Some(9)))
                .or((o == "[mod] ; Fireball").then_some(("Fireball", None)))
        });
        assert_eq!(got.line.map(|l| l.text), Some("Fireball"));
        assert_eq!(
            got.target, 9,
            "a passing option with no group keeps the cell"
        );
        // No line left keeps the cell for the guid store (`0x56537f` -> `0x565381`).
        let p = parse(&table(), "/cast [target=focus]");
        let got = pick(&p, |o| (o == "[target=focus]").then_some(("", Some(9))));
        assert!(got.line.is_none());
        assert_eq!(got.target, 9);
        // First line fails, second binds.
        let p = parse(
            &table(),
            "/cast [mod:shift] Fireball\n/cast [mod:ctrl] Frostbolt",
        );
        assert_eq!(
            picked(&p, |o| {
                (o == "[mod:ctrl] Frostbolt").then_some(("Frostbolt", Some(0)))
            })
            .map(|(t, _)| t),
            Some("Frostbolt")
        );
        // An empty chosen text falls through to the next line.
        let p = parse(&table(), "/cast [mod] Fireball\n/cast Frostbolt");
        assert_eq!(
            picked(&p, |o| (o == "[mod] Fireball").then_some(("", Some(0)))).map(|(t, _)| t),
            Some("Frostbolt")
        );
        // A line with no leading `[` is read as it stands, its `;` kept, and stops the walk.
        let p = parse(&table(), "/cast Fireball\n/cast [mod] Frostbolt");
        assert_eq!(
            picked(&p, |_| Some(("Frostbolt", Some(0)))).map(|(t, _)| t),
            Some("Fireball")
        );
        let p = parse(&table(), "/cast Fireball; Frostbolt");
        assert_eq!(
            picked(&p, |_| Some(("x", Some(0)))).map(|(t, _)| t),
            Some("Fireball; Frostbolt"),
            "no option scan runs, so the `;` stays"
        );
        let p = parse(&table(), "/cast [mod] Fireball\n/cast Frostbolt");
        assert_eq!(
            picked(&p, |o| (o == "[mod] Fireball")
                .then_some(("Fireball", Some(0))))
            .map(|(t, _)| t),
            Some("Fireball")
        );
        assert!(parse(&table(), "/cast [mod] Fireball\n/cast Frostbolt")
            .leading_option_lines()
            .eq(["[mod] Fireball"]));
    }

    /// A macro that names a pet spell binds `BoundSpell::PetSpell` (`[rec+0x56c] == 1`) and
    /// `vm_bindings` exposes `pet_book: true` for `GetActionAutocast`.
    #[test]
    fn a_pet_spell_macro_records_the_pet_book() {
        assert_eq!(bound("/cast Bite"), BoundSpell::PetSpell(17253));
        let mut map = std::collections::HashMap::new();
        map.insert(1, BoundSpell::PetSpell(17253));
        map.insert(2, BoundSpell::Spell(133));
        let vm = crate::windows::macros::vm_bindings(&map);
        assert_eq!(vm[&1].spell, 17253);
        assert!(vm[&1].pet_book);
        assert_eq!(vm[&2].spell, 133);
        assert!(!vm[&2].pet_book);
    }
}
