//! The type-262 aura waiver (`0x72aaf0`) end to end: auras arrive as packets, and the usable walk,
//! the cast attempt, the send's bound-target check and the bar read them live.

use benilla_formats::{SpellCatalog, SpellDisplay};
use benilla_protocol::field::{
    FIELD_UNIT_AURASTATE, FIELD_UNIT_BYTES_0, FIELD_UNIT_BYTES_1, FIELD_UNIT_CREATEDBY,
    FIELD_UNIT_FLAGS, FIELD_UNIT_MOD_CAST_SPEED,
};
use benilla_protocol::messages::{ActionButton, ACTION_KIND_SPELL};
use benilla_ui::script::{LiveState, UiScript};

use super::combo::{Banked, ComboPoints};
use super::shapeshift_waiver_tests::{
    asked, cast, refused, Rig, ASKED, FAMILY, ME, NEEDS_STEALTH, ONLY_STEALTHED, OTHER, PET, WAIVER,
};
use crate::net::GuidIndex;
use crate::ui_script::live::with_world_view;

const FOE: u64 = 0xF130_0000_0000_0077;
const OWNER: u64 = 0xF130_0000_0000_0088;
/// The aura the aura-spell legs name.
const MARK: u32 = 903;
const IN_COMBAT: (u16, u32) = (FIELD_UNIT_FLAGS, 0x8_0000);
/// Aura state 3's bit, and every bit but it.
const STATE_3: (u16, u32) = (FIELD_UNIT_AURASTATE, 1 << 2);
const NOT_STATE_3: (u16, u32) = (FIELD_UNIT_AURASTATE, !(1 << 2));

/// The cast-failure display's numbers for the reasons 1, 0x16, 0x4e, 0x6e and 0x6f.
const AFFECTING_COMBAT: u8 = 0x00;
const CASTER_AURASTATE: u8 = 0x12;
const NO_COMBO_POINTS: u8 = 0x46;
const TARGET_IN_COMBAT: u8 = 0x66;
const TARGET_AURASTATE: u8 = 0x67;

/// An aura spell whose second effect is type 262 and names [`asked`].
fn waiver() -> SpellDisplay {
    SpellDisplay {
        spell_family: FAMILY,
        effect_apply_aura: [4, 262, 0],
        effect_spell_class_mask: [[0; 3], [1 << 3, 0, 0], [0; 3]],
        ..Default::default()
    }
}
const APPLIED: u8 = 0b010;

/// The auras that waive nothing here: effect not applied, mask or family that misses, type 275.
fn idle_auras() -> [(&'static str, SpellDisplay, u8); 4] {
    let with = |f: fn(&mut SpellDisplay)| {
        let mut d = waiver();
        f(&mut d);
        d
    };
    [
        ("not applied", waiver(), 0b101),
        (
            "its mask names another spell",
            with(|d| d.effect_spell_class_mask[1] = [1 << 4, 1 << 3, 1 << 3]),
            0b111,
        ),
        ("another family", with(|d| d.spell_family += 1), APPLIED),
        ("type 275", with(|d| d.effect_apply_aura[1] = 275), APPLIED),
    ]
}

/// Sets the field one leg reads.
type SetField = fn(&mut SpellDisplay);

/// One aura leg: the spell, then the unit (fields, whether it holds [`MARK`]) that refuses it and
/// the unit that passes it.
struct Leg {
    name: &'static str,
    /// The word the spell's target binds by.
    targets: u32,
    set: SetField,
    refuses: (&'static [(u16, u32)], bool),
    passes: (&'static [(u16, u32)], bool),
}

impl Leg {
    fn spell(&self) -> SpellDisplay {
        let mut spell = SpellDisplay {
            targets: self.targets,
            ..asked()
        };
        (self.set)(&mut spell);
        spell
    }
}

/// The legs that read the caster, in 12340's order, with the attempt's reason.
fn caster_legs() -> Vec<(Leg, u8)> {
    let leg = |name, set, refuses, passes, reason| {
        let leg = Leg {
            name,
            targets: 0,
            set,
            refuses,
            passes,
        };
        (leg, reason)
    };
    vec![
        leg(
            "only out of combat (0x80b8ba, 0x73a185)",
            |d| d.attributes = 0x1000_0000,
            (&[IN_COMBAT], false),
            (&[(FIELD_UNIT_FLAGS, 0x10_0000)], false),
            AFFECTING_COMBAT,
        ),
        leg(
            "caster state (0x80b8e1, 0x73a1c8)",
            |d| d.caster_aura_state = 3,
            (&[NOT_STATE_3], false),
            (&[STATE_3], false),
            CASTER_AURASTATE,
        ),
        leg(
            "excluded caster state (0x80b908, 0x73a1eb)",
            |d| d.exclude_caster_aura_state = 3,
            (&[STATE_3], false),
            (&[NOT_STATE_3], false),
            CASTER_AURASTATE,
        ),
        leg(
            "caster aura spell (0x80b934, 0x73a233)",
            |d| d.caster_aura_spell = MARK,
            (&[], false),
            (&[], true),
            CASTER_AURASTATE,
        ),
        leg(
            "excluded caster aura spell (0x80b960, 0x73a27b)",
            |d| d.exclude_caster_aura_spell = MARK,
            (&[], true),
            (&[], false),
            CASTER_AURASTATE,
        ),
    ]
}

/// The legs that read the target; whether the send's check waives each.
fn target_legs() -> Vec<(Leg, bool)> {
    let leg = |name, set, refuses, passes, waived| {
        // `Targets` 0x2 binds any selected unit.
        let leg = Leg {
            name,
            targets: 0x2,
            set,
            refuses,
            passes,
        };
        (leg, waived)
    };
    vec![
        leg(
            "target state (0x80ba52, 0x8035ab)",
            |d| d.target_aura_state = 3,
            (&[NOT_STATE_3], false),
            (&[STATE_3], false),
            true,
        ),
        leg(
            "excluded target state (0x80ba75, 0x8035d7)",
            |d| d.exclude_target_aura_state = 3,
            (&[STATE_3], false),
            (&[NOT_STATE_3], false),
            true,
        ),
        leg(
            "target aura spell (0x80ba96, 0x8035ea)",
            |d| d.target_aura_spell = MARK,
            (&[], false),
            (&[], true),
            false,
        ),
        leg(
            "excluded target aura spell (0x80bab7, 0x8035fd)",
            |d| d.exclude_target_aura_spell = MARK,
            (&[], true),
            (&[], false),
            false,
        ),
    ]
}

/// A rig that knows `spell`, the aura `aura` and [`MARK`]'s.
fn rig(spell: SpellDisplay, aura: SpellDisplay) -> Rig {
    let mark = SpellDisplay {
        effect_apply_aura: [4, 0, 0],
        ..Default::default()
    };
    Rig::new(vec![(ASKED, spell), (WAIVER, aura), (MARK, mark)], 0)
}

/// `guid` streamed anew with `fields`, holding [`MARK`]'s aura or not.
fn set_unit(rig: &mut Rig, guid: u64, (fields, marked): (&[(u16, u32)], bool)) {
    let known = rig
        .app
        .world()
        .resource::<GuidIndex>()
        .0
        .get(&guid)
        .copied();
    let entity = known.unwrap_or_else(|| rig.app.world_mut().spawn_empty().id());
    rig.stream(guid, entity, fields);
    rig.aura(guid, 0, marked.then_some((MARK, 1)));
}

/// [`FOE`] streamed and selected.
fn select_foe(rig: &mut Rig, unit: (&[(u16, u32)], bool)) {
    set_unit(rig, FOE, unit);
    let foe = rig.app.world().resource::<GuidIndex>().0[&FOE];
    let mut selection = rig
        .app
        .world_mut()
        .resource_mut::<crate::target::Selection>();
    selection.target = Some(foe);
    selection.guid = Some(FOE);
}

fn created_by(guid: u64) -> [(u16, u32); 2] {
    [
        (FIELD_UNIT_CREATEDBY, guid as u32),
        (FIELD_UNIT_CREATEDBY + 1, (guid >> 32) as u32),
    ]
}

/// The usable walk's caster legs: each refuses on its own state, lifts with the aura's packet and
/// returns with its removal, and stands under an aura that does not name the spell.
#[test]
fn the_usable_walk_waives_each_caster_leg_under_the_naming_aura() {
    for (leg, _) in caster_legs() {
        let mut r = rig(leg.spell(), waiver());
        set_unit(&mut r, ME, leg.passes);
        assert!(r.usable(ASKED, false), "{}: met", leg.name);
        set_unit(&mut r, ME, leg.refuses);
        assert!(!r.usable(ASKED, false), "{}: refused", leg.name);
        r.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert!(r.usable(ASKED, false), "{}: waived", leg.name);
        r.aura(ME, 5, None);
        assert!(!r.usable(ASKED, false), "{}: refused again", leg.name);
        for (why, aura, flags) in idle_auras() {
            let mut r = rig(leg.spell(), aura);
            set_unit(&mut r, ME, leg.refuses);
            r.aura(ME, 5, Some((WAIVER, flags)));
            assert!(!r.usable(ASKED, false), "{}: {why}", leg.name);
        }
    }
}

/// The usable walk's target legs, all four waived by the caster's aura and none by the target's.
#[test]
fn the_usable_walk_waives_each_target_leg_under_the_casters_aura_alone() {
    for (leg, _) in target_legs() {
        let mut r = rig(leg.spell(), waiver());
        select_foe(&mut r, leg.passes);
        assert!(r.usable(ASKED, false), "{}: met", leg.name);
        select_foe(&mut r, leg.refuses);
        assert!(!r.usable(ASKED, false), "{}: refused", leg.name);
        r.aura(FOE, 5, Some((WAIVER, APPLIED)));
        assert!(!r.usable(ASKED, false), "{}: the target's own", leg.name);
        r.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert!(r.usable(ASKED, false), "{}: waived", leg.name);
        for (why, aura, flags) in idle_auras() {
            let mut r = rig(leg.spell(), aura);
            select_foe(&mut r, leg.refuses);
            r.aura(ME, 5, Some((WAIVER, flags)));
            assert!(!r.usable(ASKED, false), "{}: {why}", leg.name);
        }
    }
}

/// The attempt's caster legs (`0x73a169`-`0x73a2a1`): each refuses with its reason and sends
/// nothing, and goes out while the naming aura is held.
#[test]
fn a_press_is_refused_by_each_caster_leg_unless_the_aura_names_the_spell() {
    for (leg, reason) in caster_legs() {
        let mut r = rig(leg.spell(), waiver());
        set_unit(&mut r, ME, leg.passes);
        assert_eq!(r.press(ASKED, false), cast(), "{}: met", leg.name);
        set_unit(&mut r, ME, leg.refuses);
        assert_eq!(r.press(ASKED, false), refused(reason), "{}", leg.name);
        r.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert_eq!(r.press(ASKED, false), cast(), "{}: waived", leg.name);
        for (why, aura, flags) in idle_auras() {
            let mut r = rig(leg.spell(), aura);
            set_unit(&mut r, ME, leg.refuses);
            r.aura(ME, 5, Some((WAIVER, flags)));
            let got = r.press(ASKED, false);
            assert_eq!(got, refused(reason), "{}: {why}", leg.name);
        }
    }
}

/// The attempt asks stealth (`0x73a13e`), then combat (`0x73a169`), then the caster's state
/// (`0x73a1ae`); the target's is the send's (`0x80ae35`), after them all.
#[test]
fn the_aura_legs_refuse_in_their_order() {
    let spell = |attributes| SpellDisplay {
        attributes,
        targets: 0x2,
        caster_aura_state: 3,
        target_aura_state: 3,
        ..asked()
    };
    let press = |attributes: u32, me: &[(u16, u32)]| {
        let mut r = rig(spell(attributes), waiver());
        set_unit(&mut r, ME, (me, false));
        select_foe(&mut r, (&[], false));
        r.press(ASKED, false)
    };
    assert_eq!(
        press(ONLY_STEALTHED | 0x1000_0000, &[IN_COMBAT]),
        refused(NEEDS_STEALTH)
    );
    assert_eq!(press(0x1000_0000, &[IN_COMBAT]), refused(AFFECTING_COMBAT));
    assert_eq!(press(0x1000_0000, &[]), refused(CASTER_AURASTATE));
    assert_eq!(press(0x1000_0000, &[STATE_3]), refused(TARGET_AURASTATE));
}

/// The send's bound-target check (`0x803500`): the caster's aura waives the two states and never
/// the two aura spells, for a press and for the targeting cursor's click.
#[test]
fn the_send_waives_the_target_states_and_not_the_target_aura_spells() {
    for (leg, waived) in target_legs() {
        for click in [false, true] {
            let name = format!("{}, click {click}", leg.name);
            let go = |r: &mut Rig| match click {
                true => r.click(ASKED, FOE),
                false => r.press(ASKED, false),
            };
            let mut r = rig(leg.spell(), waiver());
            select_foe(&mut r, leg.passes);
            assert_eq!(go(&mut r), cast(), "{name}: met");
            select_foe(&mut r, leg.refuses);
            assert_eq!(go(&mut r), refused(TARGET_AURASTATE), "{name}");
            r.aura(FOE, 5, Some((WAIVER, APPLIED)));
            assert_eq!(
                go(&mut r),
                refused(TARGET_AURASTATE),
                "{name}: the target's"
            );
            r.aura(ME, 5, Some((WAIVER, APPLIED)));
            let want = if waived {
                cast()
            } else {
                refused(TARGET_AURASTATE)
            };
            assert_eq!(go(&mut r), want, "{name}: under the caster's aura");
            for (why, aura, flags) in idle_auras() {
                let mut r = rig(leg.spell(), aura);
                select_foe(&mut r, leg.refuses);
                r.aura(ME, 5, Some((WAIVER, flags)));
                assert_eq!(go(&mut r), refused(TARGET_AURASTATE), "{name}: {why}");
            }
        }
    }
}

/// An implicit target 1, on side A or B of any effect (`0x80adc0`), puts the caster on the send's
/// list, which the aura legs pass over (`0x80357a`): a caster that meets the leg does not help a
/// target that fails it, and with no target the cast is refused (`0x803612`).
#[test]
fn an_implicit_caster_target_never_answers_the_sends_target_state() {
    for (side_b, effect) in [(false, 0), (false, 2), (true, 0), (true, 2)] {
        let on_caster = |targets| {
            let mut d = SpellDisplay {
                targets,
                target_aura_state: 3,
                ..asked()
            };
            let sides = match side_b {
                true => &mut d.effect_implicit_target_b,
                false => &mut d.effect_implicit_target_a,
            };
            sides[effect] = 1;
            d
        };
        let mut r = rig(on_caster(0x2), waiver());
        set_unit(&mut r, ME, (&[STATE_3], false));
        select_foe(&mut r, (&[], false));
        assert_eq!(r.press(ASKED, false), refused(TARGET_AURASTATE));
        select_foe(&mut r, (&[STATE_3], false));
        assert_eq!(r.press(ASKED, false), cast());
        // No unit named: the caster alone is listed, and even the waiver does not reach it.
        let mut r = rig(on_caster(0), waiver());
        set_unit(&mut r, ME, (&[STATE_3], false));
        r.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert_eq!(r.press(ASKED, false), refused(TARGET_AURASTATE));
    }
    // With nobody listed the check passes at once (`0x80350c`).
    let nobody = SpellDisplay {
        target_aura_state: 3,
        attributes_ex: 0x100,
        ..asked()
    };
    assert_eq!(rig(nobody, waiver()).press(ASKED, false), cast());
}

/// `AttributesEx` 0x100 (`0x80362a`) needs one listed unit out of combat, the caster counted when
/// an implicit target names it, and no aura waives it.
#[test]
fn a_target_out_of_combat_spell_needs_a_listed_unit_out_of_combat() {
    let spell = |on_caster: bool| SpellDisplay {
        targets: 0x2,
        attributes_ex: 0x100,
        effect_implicit_target_a: [u32::from(on_caster), 0, 0],
        ..asked()
    };
    let peace: &[(u16, u32)] = &[];
    let fight: &[(u16, u32)] = &[IN_COMBAT];
    for (on_caster, me, foe, passes) in [
        (false, peace, peace, true),
        (false, fight, peace, true),
        (false, peace, fight, false),
        (true, peace, fight, true),
        (true, fight, peace, true),
        (true, fight, fight, false),
    ] {
        for click in [false, true] {
            let mut r = rig(spell(on_caster), waiver());
            set_unit(&mut r, ME, (me, false));
            select_foe(&mut r, (foe, false));
            r.aura(ME, 5, Some((WAIVER, APPLIED)));
            let got = match click {
                true => r.click(ASKED, FOE),
                false => r.press(ASKED, false),
            };
            let want = match passes {
                true => cast(),
                false => refused(TARGET_IN_COMBAT),
            };
            assert_eq!(got, want, "caster listed {on_caster}, {me:?}, {foe:?}");
        }
    }
}

/// The aura legs run first (`0x803612`), and the whole check comes before the send's stand test
/// (`0x80aeae`).
#[test]
fn the_sends_target_check_comes_before_its_stand_test() {
    let spell = SpellDisplay {
        targets: 0x2,
        target_aura_state: 3,
        attributes_ex: 0x100,
        ..asked()
    };
    let mut r = rig(spell, waiver());
    r.app.insert_resource(super::AutoPosture {
        stand: false,
        unshift: false,
    });
    set_unit(&mut r, ME, (&[(FIELD_UNIT_BYTES_1, 1)], false));
    set_unit(&mut r, FOE, (&[IN_COMBAT], false));
    assert_eq!(r.click(ASKED, FOE), refused(TARGET_AURASTATE));
    set_unit(&mut r, FOE, (&[IN_COMBAT, STATE_3], false));
    assert_eq!(r.click(ASKED, FOE), refused(TARGET_IN_COMBAT));
    set_unit(&mut r, FOE, (&[STATE_3], false));
    assert_eq!(r.click(ASKED, FOE), refused(0x3e), "not standing");
}

/// `0x72aaf0` walks `UNIT_FIELD_CREATEDBY` to the last unit known (`0x72ab10`-`0x72ab46`) and asks
/// that one alone: here the pet's creator, the creator's own, and a creator that is not in view.
#[test]
fn a_pets_cast_asks_the_last_known_creators_auras() {
    let legs = [caster_legs().remove(1).0, target_legs().remove(0).0];
    let stranger = 0xF130_0000_0000_0099;
    for leg in legs {
        // The pet's creator, the player's creator, and which unit's aura counts.
        for (pets, ours, answers) in [
            (0, 0, PET),
            (ME, 0, ME),
            (stranger, 0, PET),
            (ME, stranger, ME),
            (ME, OWNER, OWNER),
            (OWNER, 0, OWNER),
        ] {
            for holder in [PET, ME, OWNER] {
                let mut r = rig(leg.spell(), waiver());
                r.pet(0);
                set_unit(&mut r, PET, (&created_by(pets), false));
                let me = r.app.world().resource::<GuidIndex>().0[&ME];
                let mut fields = created_by(ours).to_vec();
                fields.extend([
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, PET as u32),
                    (
                        benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                        (PET >> 32) as u32,
                    ),
                ]);
                r.stream(ME, me, &fields);
                set_unit(&mut r, OWNER, (&[], false));
                select_foe(&mut r, (&[], false));
                r.aura(holder, 5, Some((WAIVER, APPLIED)));
                let name = format!("{pets:#x} {ours:#x}, held by {holder:#x}");
                let waived = holder == answers;
                assert_eq!(r.usable(ASKED, true), waived, "usable, {name}");
                let (sent, refusals) = r.press(ASKED, true);
                assert_eq!(
                    (sent.len(), refusals.len()),
                    match waived {
                        true => (1, 0),
                        false => (0, 1),
                    },
                    "cast, {name}"
                );
            }
        }
    }
}

/// A finisher with no combo points on the target: either bit of `AttributesEx` 0x500000 asks; the
/// player's walk (`0x80b818`) and attempt (`0x80d56a`) waive it, and a warrior's reason differs.
#[test]
fn a_finisher_without_points_is_waived_for_the_player() {
    for bit in [0x10_0000, 0x40_0000] {
        let finisher = || SpellDisplay {
            targets: 0x2,
            attributes_ex: bit,
            ..asked()
        };
        for (class, reason) in [(1, CASTER_AURASTATE), (4, NO_COMBO_POINTS)] {
            let start = |aura| {
                let mut r = rig(finisher(), aura);
                set_unit(&mut r, ME, (&[(FIELD_UNIT_BYTES_0, class << 8)], false));
                select_foe(&mut r, (&[], false));
                r.app.insert_resource(ComboPoints::default());
                r
            };
            let mut r = start(waiver());
            assert!(!r.usable(ASKED, false));
            assert_eq!(r.press(ASKED, false), refused(reason));
            r.aura(ME, 5, Some((WAIVER, APPLIED)));
            assert!(r.usable(ASKED, false), "waived");
            assert_eq!(r.press(ASKED, false), cast(), "waived");
            r.aura(ME, 5, None);
            r.app.insert_resource(ComboPoints {
                player: Banked {
                    target: FOE,
                    points: 1,
                },
                ..Default::default()
            });
            assert!(r.usable(ASKED, false), "a point");
            assert_eq!(r.press(ASKED, false), cast(), "a point");
            for (why, aura, flags) in idle_auras() {
                let mut r = start(aura);
                r.aura(ME, 5, Some((WAIVER, flags)));
                assert!(!r.usable(ASKED, false), "{why}");
                assert_eq!(r.press(ASKED, false), refused(reason), "{why}");
            }
        }
    }
}

/// The pet's finisher: its usable walk has no waiver (`0x80b857`), its cast has (`0x80d56a`), asked
/// of its creator.
#[test]
fn a_pets_finisher_is_waived_at_the_cast_and_not_in_the_usable_walk() {
    let finisher = || SpellDisplay {
        targets: 0x2,
        attributes_ex: 0x10_0000,
        ..asked()
    };
    for (class, reason) in [(1, CASTER_AURASTATE), (4, NO_COMBO_POINTS)] {
        let mut r = rig(finisher(), waiver());
        r.pet(0);
        let mut fields = created_by(ME).to_vec();
        fields.push((FIELD_UNIT_BYTES_0, class << 8));
        set_unit(&mut r, PET, (&fields, false));
        select_foe(&mut r, (&[], false));
        r.app.insert_resource(ComboPoints::default());
        assert!(!r.usable(ASKED, true));
        assert_eq!(r.press(ASKED, true), refused(reason));
        r.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert!(!r.usable(ASKED, true), "no waiver in the walk");
        assert_eq!(r.press(ASKED, true), cast(), "waived at the cast");
        r.aura(ME, 5, None);
        let points = Banked {
            target: FOE,
            points: 1,
        };
        r.app.insert_resource(ComboPoints {
            pet: points,
            ..Default::default()
        });
        assert!(r.usable(ASKED, true), "a point");
        assert_eq!(r.press(ASKED, true), cast(), "a point");
    }
}

/// `AttributesEx6 & 0x40000` swaps the caster to the pet's owner (`0x80cd3e`) on the cursor's
/// click too: the 262 waiver and the 0x100 caster entry read the player, not the pet.
#[test]
fn an_owner_cast_click_reads_the_players_auras_and_combat_state() {
    let pet = super::CastCommit::Pet { caster: PET };
    let state = SpellDisplay {
        targets: 0x2,
        target_aura_state: 3,
        attributes_ex6: 0x4_0000,
        ..asked()
    };
    let mut r = rig(state, waiver());
    r.pet(0);
    set_unit(&mut r, ME, (&[], false));
    set_unit(&mut r, PET, (&[], false));
    select_foe(&mut r, (&[], false));
    assert_eq!(r.click_commit(ASKED, pet, FOE), refused(TARGET_AURASTATE));
    r.aura(PET, 5, Some((WAIVER, APPLIED)));
    assert_eq!(
        r.click_commit(ASKED, pet, FOE),
        refused(TARGET_AURASTATE),
        "the pet's aura does not waive the owner's cast"
    );
    r.aura(PET, 5, None);
    r.aura(ME, 5, Some((WAIVER, APPLIED)));
    assert_eq!(
        r.click_commit(ASKED, pet, FOE),
        cast(),
        "the owner's aura waives"
    );
    r.aura(ME, 5, None);

    let combat = SpellDisplay {
        targets: 0x2,
        attributes_ex: 0x100,
        effect_implicit_target_a: [1, 0, 0],
        attributes_ex6: 0x4_0000,
        ..asked()
    };
    let mut r = rig(combat, waiver());
    r.pet(0);
    set_unit(&mut r, ME, (&[], false));
    set_unit(&mut r, PET, (&[IN_COMBAT], false));
    select_foe(&mut r, (&[IN_COMBAT], false));
    assert_eq!(
        r.click_commit(ASKED, pet, FOE),
        cast(),
        "the owner, counted as the caster, is out of combat"
    );
}

/// The attempt's and the send's aura spells go through the map's difficulty (`0x73a218`,
/// `0x73a260`, `0x80351e`, `0x80352c`), and a variant of 0 asks nothing.
#[test]
fn the_casts_aura_spells_are_the_difficultys_variants() {
    const VARIANT: u32 = 904;
    let named: [(&str, SetField, bool, u8); 4] = [
        (
            "caster",
            |d| d.caster_aura_spell = MARK,
            true,
            CASTER_AURASTATE,
        ),
        (
            "excluded caster",
            |d| d.exclude_caster_aura_spell = MARK,
            false,
            CASTER_AURASTATE,
        ),
        (
            "target",
            |d| d.target_aura_spell = MARK,
            true,
            TARGET_AURASTATE,
        ),
        (
            "excluded target",
            |d| d.exclude_target_aura_spell = MARK,
            false,
            TARGET_AURASTATE,
        ),
    ];
    for (name, set, needs, reason) in named {
        for held in [MARK, VARIANT] {
            let mut d = SpellDisplay {
                targets: 0x2,
                ..asked()
            };
            set(&mut d);
            let row = |difficulty_id| SpellDisplay {
                difficulty_id,
                effect_apply_aura: [4, 0, 0],
                ..Default::default()
            };
            let mut spells = crate::ui_action::Spells::empty_for_tests();
            spells.catalog =
                SpellCatalog::from_displays([(ASKED, d), (MARK, row(3)), (VARIANT, row(0))].into());
            spells.difficulties =
                benilla_formats::SpellDifficultyCatalog::from_rows([(3, [MARK, VARIANT, 0, 0])]);
            spells
                .instance_difficulty
                .store(2, std::sync::atomic::Ordering::Relaxed);
            let mut r = Rig::with_spells(spells, 0);
            select_foe(&mut r, (&[], false));
            r.aura(ME, 0, Some((held, 1)));
            r.aura(FOE, 0, Some((held, 1)));
            let want = match (held == VARIANT) == needs {
                true => cast(),
                false => refused(reason),
            };
            assert_eq!(r.press(ASKED, false), want, "{name}, holding {held}");
        }
    }
}

/// A type-262 effect coming or going runs its own usable update (`0x724a20`) ahead of the packet
/// reader's (`0x72fbfb`), and an `ACTIONBAR_UPDATE_USABLE` listener already reads the new answer.
#[test]
fn the_waiving_auras_packet_repaints_a_state_gated_button() {
    let spell = SpellDisplay {
        exclude_caster_aura_state: 3,
        ..asked()
    };
    let mut r = rig(spell, waiver());
    set_unit(&mut r, ME, (&[STATE_3], false));
    let button = ActionButton {
        slot: 0,
        action: ASKED,
        kind: ACTION_KIND_SPELL,
    };
    let world = r.app.world_mut();
    world
        .resource_mut::<crate::ui_action::ActionSlots>()
        .buttons
        .insert(0, button);
    let script = UiScript::new().expect("VM");
    script
        .run(
            "seen = '' \
             local f = CreateFrame('Frame') \
             f:RegisterEvent('ACTIONBAR_UPDATE_USABLE') \
             f:RegisterEvent('SPELL_UPDATE_USABLE') \
             f:SetScript('OnEvent', function(self, event) \
                 local bar = event == 'ACTIONBAR_UPDATE_USABLE' and 'bar' or 'spell' \
                 seen = seen .. bar .. (IsUsableAction(1) and '+' or '-') .. ' ' \
             end)",
        )
        .expect("the listener");
    world.insert_non_send_resource(script);
    let seen = |r: &mut Rig| -> String {
        let script = r.app.world().non_send_resource::<UiScript>();
        let seen: String = script.eval("return seen").expect("the record");
        script.run("seen = ''").expect("the reset");
        seen
    };
    r.aura(ME, 5, Some((WAIVER, APPLIED)));
    assert_eq!(seen(&mut r), "bar+ spell+ spell+ ");
    r.aura(ME, 6, Some((MARK, 1)));
    assert_eq!(seen(&mut r), "spell+ ", "no update of its own");
    r.aura(ME, 5, None);
    assert_eq!(seen(&mut r), "bar- spell- spell- ");
}

/// The tooltip's `$d` under cast speed: a type-316 aura on us naming the spell hastens it
/// (`0x800b51`), `AttributesExC` 0x20000000 exempts it (`0x800b5a`), and `$t` (`0x57a796`) and
/// `$o` (`0x57a197`) never ask the aura.
#[test]
fn a_type_316_aura_hastens_the_tooltips_duration_alone() {
    let Some(real) = crate::ui_action::real_spells() else {
        return;
    };
    let index = (1..1000)
        .find(|&i| {
            real.durations
                .get(i)
                .is_some_and(|r| r.base_ms == 18_000 && r.per_level_ms == 0)
        })
        .expect("an 18 s row");
    let shown = |tick: u32, ex3: u32, ex5: u32, aura: Option<(SpellDisplay, u8)>| {
        let spell = SpellDisplay {
            name: "Asked".into(),
            description: Some("$d $t2 $o2".into()),
            duration_index: index,
            effect_amplitude: [0, tick, 0],
            effect_apply_aura: [0, 3, 0],
            effect_base_points: [0, 2, 0],
            effect_die_sides: [0, 1, 0],
            attributes_ex3: ex3,
            attributes_ex5: ex5,
            ..asked()
        };
        let mut spells = crate::ui_action::real_spells().expect("read above");
        let (row, flags) = aura.unzip();
        spells.catalog =
            SpellCatalog::from_displays([(ASKED, spell), (OTHER, row.unwrap_or_default())].into());
        let mut r = Rig::with_spells(spells, 0);
        let half = [(FIELD_UNIT_MOD_CAST_SPEED, 0.5f32.to_bits())];
        set_unit(&mut r, ME, (&half, false));
        r.aura(ME, 5, flags.map(|f| (OTHER, f)));
        with_world_view(r.app.world_mut(), |l| {
            l.spell_tooltip(ASKED, false, &|key| {
                (key == "INT_SPELL_DURATION_SEC").then(|| "%d sec".into())
            })
        })
        .expect("the view")
        .description
    };
    let haste = || SpellDisplay {
        effect_apply_aura: [4, 316, 0],
        ..waiver()
    };
    let held = |aura| Some((aura, APPLIED));
    assert_eq!(shown(3000, 0, 0, None), "18 sec 3 18");
    assert_eq!(shown(3000, 0, 0, held(haste())), "9 sec 3 18");
    assert_eq!(shown(3000, 0x2000_0000, 0, held(haste())), "18 sec 3 18");
    assert_eq!(shown(3000, 0, 0x2000, None), "9 sec 1.50 18", "0x57a796");
    // An aura that is not applied, names another spell or is another type.
    let mut misses = haste();
    misses.effect_spell_class_mask[1] = [1 << 4, 0, 0];
    assert_eq!(shown(3000, 0, 0, Some((haste(), 0b101))), "18 sec 3 18");
    assert_eq!(shown(3000, 0, 0, held(misses)), "18 sec 3 18");
    assert_eq!(shown(3000, 0, 0, held(waiver())), "18 sec 3 18");
    // Nothing periodic is never hastened (`0x800b27`).
    let instant = shown(0, 0, 0, held(haste()));
    assert!(instant.starts_with("18 sec "), "{instant}");
}

/// On the real tables: Execute on a healthy target greys and is refused by the send, and goes out
/// under Sudden Death.
#[test]
fn the_real_sudden_death_lifts_executes_target_state() {
    const EXECUTE: u32 = 5308;
    const SUDDEN_DEATH: u32 = 52437;
    let Some(mut spells) = crate::ui_action::real_spells() else {
        return;
    };
    let gates = |id: u32| {
        let d = spells.catalog.get(id).expect("the row");
        SpellDisplay {
            targets: 0x2,
            target_aura_state: d.target_aura_state,
            exclude_target_aura_state: d.exclude_target_aura_state,
            spell_family: d.spell_family,
            spell_family_flags: d.spell_family_flags,
            effect_apply_aura: d.effect_apply_aura,
            effect_spell_class_mask: d.effect_spell_class_mask,
            ..Default::default()
        }
    };
    let rows = [
        (EXECUTE, gates(EXECUTE)),
        (SUDDEN_DEATH, gates(SUDDEN_DEATH)),
    ];
    spells.catalog = SpellCatalog::from_displays(rows.into());
    let mut r = Rig::with_spells(spells, 0);
    select_foe(&mut r, (&[], false));
    assert!(!r.usable(EXECUTE, false));
    let (sent, refusals) = r.press(EXECUTE, false);
    assert!(sent.is_empty());
    let refusal = crate::ui_action::CastFail::local(EXECUTE, TARGET_AURASTATE);
    assert_eq!(refusals, [refusal]);
    r.aura(ME, 5, Some((SUDDEN_DEATH, 0b111)));
    assert!(r.usable(EXECUTE, false));
    let (sent, refusals) = r.press(EXECUTE, false);
    assert_eq!((sent.len(), refusals.len()), (1, 0));
}
