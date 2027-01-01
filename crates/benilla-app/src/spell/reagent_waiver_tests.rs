//! The no-reagent-cost waiver (`0x800d60`) through its callers: the press, the usable walk and the tooltip.

use benilla_formats::SpellDisplay;
use benilla_protocol::field::{FIELD_PLAYER_NO_REAGENT_COST_1, FIELD_UNIT_FLAGS};
use benilla_ui::script::LiveState;

use super::shapeshift_waiver_tests::{cast, refused, Rig, ASKED, ME};
use super::SpellModifiers;
use crate::ui_host::script::live::with_world_view;

const FAMILY: u32 = 7;
const FEATHER: u32 = 17056;
const TOTEM: u32 = 5175;
const PREPARED: (u16, u32) = (FIELD_UNIT_FLAGS, 0x20);
/// The cast-failure display's numbers for the wire reasons 0x64 and 0x83.
const REAGENTS: u8 = 0x5c;
const TOTEMS: u8 = 0x78;

/// A spell of [`FAMILY`] with one reagent we never carry and `flags` as its family words.
fn feathered(flags: u128) -> SpellDisplay {
    let mut reagents = [(0, 0); 8];
    reagents[0] = (FEATHER, 1);
    SpellDisplay {
        name: "Asked".into(),
        spell_family: FAMILY,
        spell_family_flags: flags,
        reagents,
        ..Default::default()
    }
}

/// `spell` in the table of a player of class family [`FAMILY`] with `fields`.
fn rig(spell: SpellDisplay, fields: &[(u16, u32)]) -> Rig {
    let mut rig = Rig::new(vec![(ASKED, spell)], 0);
    let me = rig.me;
    rig.stream(ME, me, fields);
    rig.app
        .world_mut()
        .resource_mut::<SpellModifiers>()
        .set_class_family(FAMILY);
    rig.app
        .world_mut()
        .resource_mut::<crate::items::Items>()
        .insert_template(FEATHER, Some(crate::items::test_template("Feather")));
    rig
}

/// The tooltip's reagents line, for ours or the pet's view.
fn reagents_line(rig: &mut Rig, pet: bool) -> Option<String> {
    with_world_view(rig.app.world_mut(), |l| {
        l.spell_tooltip(ASKED, pet, false, &|key| {
            (key == "SPELL_REAGENTS").then(|| "Reagents: ".to_string())
        })
    })
    .expect("the view")
    .reagents
}

/// The press (`0x80d452`), the usable walk (`0x80b7c3`) and the tooltip (`0x624e36`) all agree on `waived`.
fn assert_waived(name: &str, spell: SpellDisplay, fields: &[(u16, u32)], waived: bool) {
    let mut r = rig(spell, fields);
    let want = if waived { cast() } else { refused(REAGENTS) };
    assert_eq!(r.press(ASKED, false), want, "{name}: the press");
    assert_eq!(r.usable(ASKED, false), waived, "{name}: the usable walk");
    assert_eq!(
        reagents_line(&mut r, false).is_none(),
        waived,
        "{name}: the tooltip"
    );
}

/// The class mask (`0x800d89`-`0x800dc2`): each family word meets its own player word alone, and only for the player's class family.
#[test]
fn each_family_word_waives_the_reagents_by_its_own_player_word() {
    for word in 0..3u16 {
        let flags = 1u128 << (32 * u32::from(word) + 31);
        for held in 0..3u16 {
            let fields = [(FIELD_PLAYER_NO_REAGENT_COST_1 + held, 1 << 31)];
            let name = format!("family word {word}, player word {held}");
            assert_waived(&name, feathered(flags), &fields, word == held);
        }
        let fields = [(FIELD_PLAYER_NO_REAGENT_COST_1 + word, 1 << 31)];
        for family in [0, FAMILY + 1] {
            let spell = SpellDisplay {
                spell_family: family,
                ..feathered(flags)
            };
            assert_waived(&format!("family {family}"), spell, &fields, false);
        }
    }
}

/// A spell of family 0 waives nothing even when the player has no class family (`0x800d91`).
#[test]
fn a_spell_of_no_family_is_never_waived_by_the_class_mask() {
    let spell = SpellDisplay {
        spell_family: 0,
        ..feathered(1)
    };
    let mut r = rig(spell, &[(FIELD_PLAYER_NO_REAGENT_COST_1, 1)]);
    r.app
        .world_mut()
        .resource_mut::<SpellModifiers>()
        .set_class_family(0);
    assert_eq!(r.press(ASKED, false), refused(REAGENTS));
    assert!(!r.usable(ASKED, false));
}

/// Preparation waives only a spell that asks for it (`0x800d73`, `0x800d7e`), whatever its family.
#[test]
fn preparation_waives_the_reagents_of_the_spells_that_allow_it() {
    let allows = || SpellDisplay {
        spell_family: FAMILY + 1,
        attributes_ex5: 0x2,
        ..feathered(0)
    };
    assert_waived("prepared", allows(), &[PREPARED], true);
    assert_waived(
        "not prepared",
        allows(),
        &[(FIELD_UNIT_FLAGS, !0x20 & 0x3f)],
        false,
    );
    let other_bits = SpellDisplay {
        attributes_ex5: !0x2,
        ..feathered(0)
    };
    assert_waived("no attribute", other_bits, &[PREPARED], false);
}

/// The totem items stay required ahead of the waiver (`0x80920f` before `0x809257`).
#[test]
fn a_missing_totem_refuses_a_spell_whose_reagents_are_waived() {
    let spell = SpellDisplay {
        totems: [0, TOTEM],
        ..feathered(1)
    };
    let mut r = rig(spell, &[(FIELD_PLAYER_NO_REAGENT_COST_1, 1)]);
    assert_eq!(r.press(ASKED, false), refused(TOTEMS));
    assert!(!r.usable(ASKED, false));
}

/// A missing tool category refuses too (`0x809241`), on the press and in the usable walk (`0x80b7c3`).
#[test]
fn a_missing_tool_refuses_a_spell_whose_reagents_are_waived() {
    let mut r = tool_rig();
    assert_eq!(
        r.press(ASKED, false).1.first().map(|f| (f.reason, f.arg)),
        Some((0x9c, Some(TOOL)))
    );
    assert!(
        !r.usable(ASKED, false),
        "the usable walk asks the token check's tool leg"
    );
}

const TOOL: u32 = 165;

fn tool_rig() -> Rig {
    let spell = SpellDisplay {
        totem_categories: [TOOL, 0],
        ..feathered(1)
    };
    let mut r = rig(spell, &[(FIELD_PLAYER_NO_REAGENT_COST_1, 1)]);
    r.app
        .insert_resource(crate::windows::totem::TotemCategories(
            benilla_formats::TotemCategoryCatalog::from_rows([benilla_formats::TotemCategory {
                id: TOOL,
                name: "Mining Pick".into(),
                category_type: 0x18,
                mask: 0x8,
            }]),
        ));
    r
}

/// The token check asks the active player alone (`0x8091e0`), and the pet's tooltip has no reagents line (`0x624e25`).
#[test]
fn a_pets_spell_needs_no_reagents() {
    let mut r = rig(feathered(0), &[]);
    r.pet(0);
    assert!(!r.usable(ASKED, false) && r.usable(ASKED, true));
    assert!(reagents_line(&mut r, false).is_some());
    assert_eq!(reagents_line(&mut r, true), None);
}
