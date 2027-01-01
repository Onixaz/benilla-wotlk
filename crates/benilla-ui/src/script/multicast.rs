//! `GetMultiCastTotemSpells` (`0x5a8330`), `SetMultiCastSpell` (`0x5ab8a0`), `IsSpellKnown`. The
//! element lists (`0xbe8ea0`), each spell's `TotemCategory` pair and the rows' names are read
//! through the lent view when called.

use mlua::{Lua, MultiValue, Value};

use super::action::ACTION_KIND_SPELL;
use super::binding_abi::{bool_or_default, tointeger_arg};
use super::Model;

/// Action slot 133 in Lua (wire 132), the first of three pages of four element slots.
pub const FIRST_TOTEM_ACTION: u32 = 133;

/// The tool row a totem action asks for (`0x5a7ae0`), for Lua actions 133..144.
pub(crate) fn action_category(action: u32) -> Option<u32> {
    (FIRST_TOTEM_ACTION..FIRST_TOTEM_ACTION + 12)
        .contains(&action)
        .then(|| [4, 2, 5, 3][((action - FIRST_TOTEM_ACTION) % 4) as usize])
}

/// Whether `spell`'s tool rows hold totem `action`'s element (`0x5a7bc0`), the spell's record read
/// now; `None` off the pages.
pub(crate) fn totem_fits(action: u32, spell: u32) -> Option<bool> {
    let category = action_category(action)?;
    let cats = super::live::read_live(|l| l.spell_totem_categories(spell)).flatten();
    Some(cats.is_some_and(|cats| cats.contains(&category)))
}

/// `ERR_MULTI_CAST_ACTION_TOTEM_S` with the action's element name (`0x5ab24b`, `0x5ab98c`).
/// `None` off the pages or for an unnamed element.
pub(crate) fn totem_refusal(action: u32) -> Option<super::ui_errors::Line> {
    let category = action_category(action)?;
    let name = super::live::read_live(|l| l.totem_category_name(category)).flatten()?;
    Some(("ERR_MULTI_CAST_ACTION_TOTEM_S", Some(name)))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // The constant 6.0 at `0xa0b708` (`0x5b71e0`): stock pages land on actions 133..144.
    g.set(
        "GetMultiCastBarOffset",
        lua.create_function(|_, ()| Ok(6.0))?,
    )?;

    // The element list of slot `(n - 1) & 3`, each id a return.
    g.set(
        "GetMultiCastTotemSpells",
        lua.create_function(|lua, v: Value| {
            let n = tointeger_arg(lua, v, "Usage: GetMultiCastTotemSpells(slot)")?;
            let list =
                super::live::read_live(|l| l.multicast_list((n.wrapping_sub(1) & 3) as usize))
                    .unwrap_or_default();
            Ok(MultiValue::from_vec(
                list.iter().map(|&s| Value::Integer(i64::from(s))).collect(),
            ))
        })?,
    )?;

    // Usage only when neither argument passes `is-number` (`0x5ab8b0`, `0x5ab8bf`); spell 0
    // clears, a wrong element refuses. Each is `lua_tointeger` (`0x5ab8f6`, `0x5ab91e`: half to
    // even, 0x80000000 past the i32 range, 0 for a non-number).
    g.set(
        "SetMultiCastSpell",
        lua.create_function(|lua, (action, spell): (Value, Value)| {
            use super::binding_abi::{number_of, tointeger};
            let (action, spell) = (number_of(lua, action)?, number_of(lua, spell)?);
            if action.is_none() && spell.is_none() {
                return Err(mlua::Error::runtime(
                    "Usage: SetMultiCastSpell(slot, spellID)",
                ));
            }
            let action = action.map_or(0, tointeger);
            let spell = spell.map_or(0, tointeger);
            let (Ok(action), Ok(spell)) = (u32::try_from(action), u32::try_from(spell)) else {
                return Ok(());
            };
            let fits = totem_fits(action, spell);
            let mut model = crate::script::model_mut_of(lua);
            // The slot remover for spell 0, else the slot write, each sent and signalled in the
            // call (`0x5ab8a0`).
            let mut refusal = None;
            let written = match fits {
                None => false,
                Some(_) if spell == 0 => super::action_slots::write(&mut model, action, None, None),
                Some(true) => {
                    let texture = super::spellbook::live_book()
                        .book
                        .slots
                        .iter()
                        .find(|s| s.spell_id == spell)
                        .and_then(|s| s.texture.clone());
                    let word = super::action_slots::Word {
                        kind: ACTION_KIND_SPELL,
                        action: spell,
                    };
                    super::action_slots::write(&mut model, action, Some(word), texture)
                }
                Some(false) => {
                    refusal = totem_refusal(action);
                    false
                }
            };
            drop(model);
            if let Some(line) = refusal {
                super::ui_errors::show_line_now(lua, line);
            }
            if written {
                super::action_slots::signal(lua, action);
            }
            Ok(())
        })?,
    )?;

    // The player's book (`0x53b4e0`), or the pet's book then its bar (`0x5d3560`) by the
    // boolean argument (`0x815500`, an absent one off, `0x53c3e1`).
    g.set(
        "IsSpellKnown",
        lua.create_function(|lua, (v, is_pet): (Value, Value)| {
            let usage = "Usage: IsSpellKnown(spellID[, isPet])";
            let id = tointeger_arg(lua, v, usage)?;
            let Ok(id) =
                u32::try_from(id)
                    .map_err(|_| ())
                    .and_then(|i| if i > 0 { Ok(i) } else { Err(()) })
            else {
                return Err(mlua::Error::runtime(usage));
            };
            let is_pet = bool_or_default(Some(&is_pet), false);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(has_spell(&model, id, is_pet))
        })?,
    )?;

    Ok(())
}

/// The known-spell test (`0x53b930`): the player's book, or the pet's book then its bar.
pub(super) fn has_spell(model: &Model, id: u32, is_pet: bool) -> bool {
    if is_pet {
        super::spellbook::live_pet_book(model)
            .slots
            .iter()
            .any(|s| s.spell_id == id)
            || super::pet::live_slots()
                .iter()
                .any(|s| !s.is_token && s.spell_id == Some(id))
    } else {
        super::spellbook::live_book()
            .book
            .slots
            .iter()
            .any(|s| s.spell_id == id)
    }
}

#[cfg(test)]
mod tests {
    use crate::script::live::TestView;
    use crate::script::{SpellSlotView, UiScript};

    /// The VM and the bar's lists and tables.
    fn script() -> (UiScript, TestView) {
        let view = TestView {
            multicast_lists: [vec![3599], vec![8071, 2484], vec![], vec![]],
            totem_categories: [(3599, [4, 0]), (8071, [2, 0]), (2484, [2, 0])]
                .into_iter()
                .collect(),
            totem_category_names: [
                (4, "Fire Totem".to_string()),
                (2, "Earth Totem".to_string()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        (UiScript::new().unwrap(), view)
    }

    #[test]
    fn each_slot_answers_its_element_list() {
        let (s, mut view_v) = script();
        crate::script::live::lending(&mut view_v, || {
            assert_eq!(
                s.eval::<f64>("return GetMultiCastBarOffset()").unwrap(),
                6.0
            );
            let earth: (i64, i64) = s.eval("return GetMultiCastTotemSpells(2)").unwrap();
            assert_eq!(earth, (8071, 2484));
            // `(slot - 1) & 3`: slot 6 is earth again.
            let again: (i64, i64) = s.eval("return GetMultiCastTotemSpells(6)").unwrap();
            assert_eq!(again, earth);
            assert_eq!(
                s.eval::<i64>("return select('#', GetMultiCastTotemSpells(3))")
                    .unwrap(),
                0
            );
            assert!(s.run("GetMultiCastTotemSpells('x')").is_err());
        });
    }

    #[test]
    fn a_totem_of_the_slots_element_is_set_and_another_refused() {
        let (mut s, mut view_v) = script();
        crate::script::live::lending(&mut view_v, || {
            // Lua action 134 is page 1's earth slot.
            s.run("SetMultiCastSpell(134, 8071)").unwrap();
            assert!(s.eval::<bool>("return HasAction(134)").unwrap());
            assert_eq!(s.take_action_sets(), vec![(134, 8071)]);
            s.run("SetMultiCastSpell(133, 8071)").unwrap();
            assert!(
                !s.eval::<bool>("return HasAction(133)").unwrap(),
                "earth is not fire"
            );
            assert_eq!(
                s.take_shown_s(),
                vec![("ERR_MULTI_CAST_ACTION_TOTEM_S", "Fire Totem".to_string())]
            );
            s.run("SetMultiCastSpell(134, 0)").unwrap();
            assert!(
                !s.eval::<bool>("return HasAction(134)").unwrap(),
                "0 clears"
            );
            assert_eq!(s.take_action_sets(), vec![(134, 0)]);
            s.run("SetMultiCastSpell(12, 8071)").unwrap();
            assert!(
                s.take_action_sets().is_empty(),
                "a main-bar action is ignored"
            );
            assert!(s.run("SetMultiCastSpell('a', 'b')").is_err());
        });
    }

    #[test]
    fn a_dropped_spell_lands_on_its_own_element_and_is_refused_elsewhere() {
        use crate::script::cursor::{CursorPayload, CursorSpell};
        let held = |id| {
            CursorPayload::Spell(CursorSpell {
                book_slot: 1,
                book_type: "spell".into(),
                spell_id: id,
                texture: None,
                passive: false,
            })
        };
        let (mut s, mut view_v) = script();
        crate::script::live::lending(&mut view_v, || {
            s.set_cursor_for_test(held(3599));
            assert!(
                !s.eval::<bool>("return PlaceAction(134)").unwrap(),
                "fire on earth"
            );
            assert_eq!(
                s.take_shown_s(),
                vec![("ERR_MULTI_CAST_ACTION_TOTEM_S", "Earth Totem".to_string())]
            );
            assert!(
                s.eval::<bool>("return CursorHasSpell()").unwrap(),
                "still held"
            );
            assert!(
                s.eval::<bool>("return PlaceAction(133)").unwrap(),
                "fire on fire"
            );
            assert!(s.eval::<bool>("return HasAction(133)").unwrap());
            // A main-bar slot takes the same spell as before.
            s.set_cursor_for_test(held(8071));
            assert!(s.eval::<bool>("return PlaceAction(5)").unwrap());
            assert!(s.take_shown_s().is_empty());
        });
    }

    #[test]
    fn is_spell_known_reads_the_book() {
        let (mut s, mut view_v) = script();
        crate::script::live::lending(&mut view_v, || {
            s.set_spellbook(super::super::SpellBookState {
                slots: vec![SpellSlotView {
                    spell_id: 8071,
                    ..Default::default()
                }],
                ..Default::default()
            });
            assert!(s.eval::<bool>("return IsSpellKnown(8071)").unwrap());
            assert!(!s.eval::<bool>("return IsSpellKnown(3599)").unwrap());
            assert!(
                !s.eval::<bool>("return IsSpellKnown(8071, true)").unwrap(),
                "not the pet's"
            );
            assert!(s.run("IsSpellKnown(0)").is_err());
            assert!(s.run("IsSpellKnown()").is_err());
        });
    }
}
