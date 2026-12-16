//! Press-again-to-cancel. The reference cancels in its click path (`0x80da80`), above the cast
//! attempt, through the active-spell test (`0x802cb0`, here [`is_active_spell`]) shared by
//! `UseAction`, `CastSpell`, `CastShapeshiftForm` and item use. Active spells go to the aura
//! cancel (`0x802f80`), which enforces `SpellShapeshiftForm.dbc` flag `0x2` (`0x803173`-`0x803209`,
//! here [`form_cancel_blocked`]) before preempting the form or sending `CMSG_CANCEL_AURA`.

use benilla_formats::{
    ShapeshiftForm, SpellCatalog, SpellDisplay, SummonPropertiesCatalog, SPELL_AURA_MOUNTED,
};

use crate::unit_auras::UnitAuras;

/// `SPELL_EFFECT_SUMMON` (`0x802d20`).
const SPELL_EFFECT_SUMMON: u32 = 0x1c;

/// `SPELL_AURA_MOD_SHAPESHIFT` (`0x802e13`).
const SPELL_AURA_MOD_SHAPESHIFT: u32 = 0x24;

/// A macro's own icon test (`0x566ac0`), a walk of its own and not the active test: a nonzero `ActiveIconID` (`0x566bd5`) and the spell's own aura with flag `0x10` (`0x566c38`, `0x566c48`). A unit with no aura table holds none.
pub(crate) fn macro_icon_active(
    spell_id: u32,
    d: &SpellDisplay,
    auras: Option<&UnitAuras>,
) -> bool {
    d.active_icon_id != 0
        && auras.is_some_and(|t| {
            t.iter()
                .any(|a| a.spell_id == spell_id && a.is_cancelable())
        })
}

/// The icon the active test's callers draw (`0x5a9968`, `0x5d4ffc`, `0x53df8f`, `0x53e3e2`): the `ActiveIconID` row's while active and that id is nonzero, else the spell's own, and none when the row does not resolve.
pub(crate) fn shown_icon(d: &SpellDisplay, active: bool) -> Option<String> {
    if active && d.active_icon_id != 0 {
        d.active_icon.clone()
    } else {
        d.icon.clone()
    }
}

/// The unit the active test reads (`0x802cb0`'s second argument).
#[derive(Clone, Copy, Default)]
pub(crate) struct ActiveUnit<'a> {
    pub(crate) auras: Option<&'a UnitAuras>,
    /// `UNIT_FIELD_CRITTER` (`0x802dcc`).
    pub(crate) critter: Option<u64>,
    /// [`own_vehicle`] of the unit's seat.
    pub(crate) own_vehicle: Option<u32>,
    /// The early form cancel standing on the active player (`0x802e07`, `[unit+0x9f4]` at `0x802e22`); never set for another unit.
    pub(crate) form_cancelled: bool,
}

impl<'a> ActiveUnit<'a> {
    /// The active player.
    pub(crate) fn player(
        fields: &benilla_protocol::ObjectFields,
        auras: Option<&'a UnitAuras>,
        own_vehicle: Option<u32>,
    ) -> Self {
        Self {
            form_cancelled: fields.unit_form_suppressed(),
            ..Self::other(fields, auras, own_vehicle)
        }
    }

    /// A unit that is not the active player (the pet at `0x5d42fa`): its early form cancel is not read (`0x802e0e`).
    pub(crate) fn other(
        fields: &benilla_protocol::ObjectFields,
        auras: Option<&'a UnitAuras>,
        own_vehicle: Option<u32>,
    ) -> Self {
        Self {
            auras,
            critter: fields.unit_critter(),
            own_vehicle,
            form_cancelled: false,
        }
    }
}

/// The entry of the vehicle our seat names (`[unit+0xf60]` -> `0x747ff0`) when its `UNIT_FIELD_CREATEDBY` is us (`0x802d42`).
pub(crate) fn own_vehicle(
    vehicle: Option<&benilla_protocol::ObjectFields>,
    me: Option<u64>,
) -> Option<u32> {
    vehicle
        .filter(|v| me.is_some() && v.unit_created_by() == me)
        .and_then(|v| v.object_entry())
}

/// The active test's walk of the three effects (`0x802d20`-`0x802d94`): the first `SUMMON` effect that summons our own vehicle's creature is active (`0x802d29`-`0x802d4e`), else, while the row `EffectMiscValueB[0]` names is slot 5 (`0x802d5c`, `0x802d7d`), it answers whether the critter guid's entry is its `EffectMiscValue` (`0x802dcc`-`0x802de9`), a zero guid included; `None` goes on to the auras.
pub(crate) fn summon_walk(
    d: &SpellDisplay,
    summons: &SummonPropertiesCatalog,
    critter: Option<u64>,
    own_vehicle: Option<u32>,
) -> Option<bool> {
    let slot_5 = u32::try_from(d.effect_misc_value_b[0])
        .ok()
        .and_then(|row| summons.slot(row))
        == Some(5);
    let out = crate::ui_companion::critter_entry(critter.unwrap_or(0));
    for i in 0..3 {
        if d.effects[i] != SPELL_EFFECT_SUMMON {
            continue;
        }
        let creature = u32::try_from(d.effect_misc_value[i]).ok();
        if own_vehicle.is_some() && creature == own_vehicle {
            return Some(true);
        }
        if slot_5 {
            return Some(creature == Some(out));
        }
    }
    None
}

/// The active test (`0x802cb0`) of `unit`; the caller answers false with no unit (`0x802cbf`).
pub(crate) fn is_active_spell(
    spell_id: u32,
    d: &SpellDisplay,
    unit: ActiveUnit,
    catalog: &SpellCatalog,
    summons: &SummonPropertiesCatalog,
) -> bool {
    // A nonzero `ActiveIconID` or a companion opens the walk (`0x802ccc`, `0x8009b0`).
    if d.active_icon_id == 0 && !d.is_companion(summons) {
        return false;
    }
    if let Some(active) = summon_walk(d, summons, unit.critter, unit.own_vehicle) {
        return active;
    }
    let Some(auras) = unit.auras else {
        return false;
    };
    // The walk of the unit's auras (`0x802db0`-`0x802e5a`): the first aura of the spell itself ends it unanswered while the active player's early cancel of a shapeshift stands (`0x802e16`, `0x802e22`), else answers on flag `0x10` (`0x802e45`).
    let cancelled = unit.form_cancelled && d.effect_apply_aura.contains(&SPELL_AURA_MOD_SHAPESHIFT);
    for a in auras.iter().filter(|a| a.spell_id == spell_id) {
        if cancelled {
            break;
        }
        if a.is_cancelable() {
            return true;
        }
    }
    // A mount ridden through any spell of its creature (`0x802e60`-`0x802f63`).
    d.effect_apply_aura[0] == SPELL_AURA_MOUNTED
        && auras.iter().any(|a| {
            catalog.get(a.spell_id).is_some_and(|m| {
                m.effect_apply_aura[0] == SPELL_AURA_MOUNTED
                    && m.effect_misc_value[0] == d.effect_misc_value[0]
            })
        })
}

/// The aura cancel's non-cancelable form guard (`0x803173`-`0x803225` inside `0x802f80`): while
/// the active player's form byte is nonzero and `d` carries a shapeshift aura effect (`0x24`),
/// every applied form id must resolve in `SpellShapeshiftForm.dbc` without flag `0x2`
/// (`cancelable()`); a missing row or set flag `0x2` returns without canceling.
pub(crate) fn form_cancel_blocked(
    d: &SpellDisplay,
    form_byte: u8,
    forms: &std::collections::HashMap<u32, ShapeshiftForm>,
) -> bool {
    if form_byte == 0 {
        return false;
    }
    let mut saw_effect = false;
    for i in 0..3 {
        if d.effect_apply_aura[i] == SPELL_AURA_MOD_SHAPESHIFT {
            saw_effect = true;
            let ok = u32::try_from(d.effect_misc_value[i])
                .ok()
                .filter(|&v| v != 0)
                .or(d.shapeshift_form)
                .and_then(|id| forms.get(&id))
                .is_some_and(ShapeshiftForm::cancelable);
            if !ok {
                return true;
            }
        }
    }
    if !saw_effect {
        if let Some(id) = d.shapeshift_form {
            return !forms.get(&id).is_some_and(ShapeshiftForm::cancelable);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE;

    #[test]
    fn the_macro_icon_needs_the_active_icon_and_the_flagged_aura() {
        let ghost_wolf = SpellDisplay {
            active_icon_id: 1,
            ..Default::default()
        };
        let plain = SpellDisplay::default();
        let shifted = UnitAuras::of(1, &[(0, 2645, AURA_UPDATE_FLAG_CANCELABLE | 1)]);
        assert!(macro_icon_active(2645, &ghost_wolf, Some(&shifted)));
        assert!(!macro_icon_active(2645, &plain, Some(&shifted)));
        let uncancelable = UnitAuras::of(1, &[(0, 2645, 1)]);
        assert!(!macro_icon_active(2645, &ghost_wolf, Some(&uncancelable)));
        assert!(!macro_icon_active(768, &ghost_wolf, Some(&shifted)));
        assert!(!macro_icon_active(2645, &ghost_wolf, None));
    }

    #[test]
    fn form_cancel_guard_blocks_uncancelable_or_missing_rows_while_shifted() {
        let ghost_wolf = SpellDisplay {
            shapeshift_form: Some(16),
            effect_apply_aura: [SPELL_AURA_MOD_SHAPESHIFT, 0, 0],
            effect_misc_value: [16, 0, 0],
            ..Default::default()
        };
        let battle_stance = SpellDisplay {
            shapeshift_form: Some(17),
            effect_apply_aura: [SPELL_AURA_MOD_SHAPESHIFT, 0, 0],
            effect_misc_value: [17, 0, 0],
            ..Default::default()
        };
        let forms = std::collections::HashMap::from([
            (
                16,
                ShapeshiftForm {
                    flags: 0x40,
                    ..Default::default()
                },
            ),
            (
                17,
                ShapeshiftForm {
                    flags: 0x7,
                    ..Default::default()
                },
            ),
        ]);
        assert!(!form_cancel_blocked(&ghost_wolf, 16, &forms));
        assert!(
            form_cancel_blocked(&battle_stance, 17, &forms),
            "flag 0x2 blocks cancel"
        );
        assert!(
            !form_cancel_blocked(&battle_stance, 0, &forms),
            "form byte 0 skips the form guard"
        );
        let missing = SpellDisplay {
            shapeshift_form: Some(99),
            effect_apply_aura: [SPELL_AURA_MOD_SHAPESHIFT, 0, 0],
            effect_misc_value: [99, 0, 0],
            ..Default::default()
        };
        assert!(
            form_cancel_blocked(&missing, 16, &forms),
            "missing SpellShapeshiftForm row blocks cancel"
        );
        let plain = SpellDisplay::default();
        assert!(!form_cancel_blocked(&plain, 16, &forms));
    }

    fn unit(
        auras: Option<&UnitAuras>,
        critter: Option<u64>,
        own_vehicle: Option<u32>,
    ) -> ActiveUnit<'_> {
        ActiveUnit {
            auras,
            critter,
            own_vehicle,
            form_cancelled: false,
        }
    }

    /// While the active player's early form cancel stands (`[unit+0x9f4]`, `0x802e22`), a spell with a `MOD_SHAPESHIFT` effect in any of its three (`0x802e16`) reads not active through its own flagged aura, so the next press casts; a spell with no such effect, and any unit that is not the active player (`0x802e0e`), still answer on flag `0x10` (`0x802e45`).
    #[test]
    fn a_form_reads_not_active_through_its_early_cancel() {
        let form = |auras: [u32; 3]| SpellDisplay {
            active_icon_id: 7,
            effect_apply_aura: auras,
            ..Default::default()
        };
        let catalog = SpellCatalog::from_displays([].into());
        let none = SummonPropertiesCatalog::default();
        let up = UnitAuras::of(1, &[(0, 2645, AURA_UPDATE_FLAG_CANCELABLE | 1)]);
        let active = |d: &SpellDisplay, form_cancelled| {
            let unit = ActiveUnit {
                form_cancelled,
                ..unit(Some(&up), None, None)
            };
            is_active_spell(2645, d, unit, &catalog, &none)
        };
        for d in [form([36, 0, 0]), form([0, 0, 36])] {
            assert!(active(&d, false));
            assert!(!active(&d, true), "the early cancel stands");
        }
        let plain = form([4, 0, 0]);
        assert!(
            active(&plain, true),
            "no shapeshift effect: the flag answers"
        );
        // The player's reads take the early cancel off its fields; another unit's never do.
        let mut fields = benilla_protocol::ObjectFields::default();
        fields.suppress_form();
        assert!(ActiveUnit::player(&fields, None, None).form_cancelled);
        assert!(!ActiveUnit::other(&fields, None, None).form_cancelled);
        // The walk leaves for the mount tail (`0x802ea5` -> `0x802e60`), which still answers.
        let mounted_form = || SpellDisplay {
            effect_misc_value: [800, 0, 0],
            ..form([SPELL_AURA_MOUNTED, 36, 0])
        };
        let catalog = SpellCatalog::from_displays([(2645, mounted_form())].into());
        let unit = ActiveUnit {
            form_cancelled: true,
            ..unit(Some(&up), None, None)
        };
        assert!(is_active_spell(
            2645,
            &mounted_form(),
            unit,
            &catalog,
            &none
        ));
    }

    /// Active with no `ActiveIconID` draws the spell's own icon (`0x5d5004` -> `0x5d5006`); a nonzero id whose row does not resolve draws none (`0x5d5019`).
    #[test]
    fn the_shown_icon_falls_back_on_a_zero_active_icon_alone() {
        let d = |active_icon_id, active_icon: Option<&str>| SpellDisplay {
            icon: Some("own".into()),
            active_icon_id,
            active_icon: active_icon.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(shown_icon(&d(7, Some("lit")), true).as_deref(), Some("lit"));
        assert_eq!(
            shown_icon(&d(7, Some("lit")), false).as_deref(),
            Some("own")
        );
        assert_eq!(shown_icon(&d(0, None), true).as_deref(), Some("own"));
        assert_eq!(shown_icon(&d(7, None), true), None);
    }

    fn mount(creature: i32) -> SpellDisplay {
        SpellDisplay {
            effect_apply_aura: [SPELL_AURA_MOUNTED, 0, 0],
            effect_misc_value: [creature, 0, 0],
            ..Default::default()
        }
    }

    /// A flying mount has no `ActiveIconID` and its aura need not carry the cancelable bit:
    /// the companion test (`0x8009b0`) still opens the walk, and any `MOUNTED` aura of that creature is active.
    #[test]
    fn a_mount_with_no_active_icon_is_still_an_active_spell() {
        let gryphon = mount(27655);
        let catalog = SpellCatalog::from_displays([(32242, mount(27655))].into());
        let none = SummonPropertiesCatalog::default();
        let riding = UnitAuras::of(1, &[(0, 32242, 1)]);
        let active =
            |auras| is_active_spell(32242, &gryphon, unit(auras, None, None), &catalog, &none);
        assert!(active(Some(&riding)));
        assert!(!active(None));
        assert!(
            !macro_icon_active(32242, &gryphon, Some(&riding)),
            "the macro's own icon walk does not cover a mount"
        );
    }

    /// A mount ridden through another spell of the same creature counts as active.
    #[test]
    fn a_mount_ridden_through_another_spell_is_active() {
        let book = mount(800);
        let catalog = SpellCatalog::from_displays([(20, mount(800)), (22, mount(800))].into());
        let none = SummonPropertiesCatalog::default();
        let riding = UnitAuras::of(1, &[(0, 22, 0)]);
        assert!(is_active_spell(
            20,
            &book,
            unit(Some(&riding), None, None),
            &catalog,
            &none
        ));
    }

    /// A slot-5 summon is active while its own creature is the critter out (`0x802dcc`).
    #[test]
    fn a_critter_spell_is_active_while_its_creature_is_out() {
        let critter = SpellDisplay {
            effects: [28, 0, 0],
            effect_misc_value: [7555, 0, 0],
            effect_misc_value_b: [41, 0, 0],
            ..Default::default()
        };
        let catalog = SpellCatalog::from_displays([(10673, critter)].into());
        let critter = catalog.get(10673).unwrap();
        let slots = SummonPropertiesCatalog::from_slots([(41, 5)]);
        let guid = |entry: u64| 0xF130_0000_0000_0000 | (entry << 24) | 7;
        let active = |out| is_active_spell(10673, critter, unit(None, out, None), &catalog, &slots);
        assert!(active(Some(guid(7555))));
        assert!(!active(Some(guid(7556))), "another critter is out");
        assert!(!active(None), "nothing is out");
    }

    /// A summon of the vehicle we sit in and created is active (`0x802d29`-`0x802d4e`), so a second press cancels; any other vehicle is not.
    #[test]
    fn a_summon_of_our_own_vehicle_is_active() {
        const SUIT: u32 = 54903;
        const CREATURE: i32 = 29645;
        let suit = || SpellDisplay {
            active_icon_id: 122,
            effects: [SPELL_EFFECT_SUMMON, 0, 0],
            effect_misc_value: [CREATURE, 0, 0],
            ..Default::default()
        };
        let catalog = SpellCatalog::from_displays([(SUIT, suit())].into());
        let suit = suit();
        let none = SummonPropertiesCatalog::default();
        let active =
            |vehicle| is_active_spell(SUIT, &suit, unit(None, None, vehicle), &catalog, &none);
        assert!(
            active(Some(CREATURE as u32)),
            "our own vehicle of that creature"
        );
        assert!(!active(Some(29646)), "another creature's vehicle");
        assert!(!active(None), "no vehicle, or one someone else created");
    }

    /// The walk covers the three effects in order (`0x802d20`-`0x802d94`): the slot-5 row is `EffectMiscValueB[0]`'s whichever effect summons (`0x802d5c`), the first `SUMMON` effect answers from the critter guid's entry against its own `EffectMiscValue` (`0x802d81`, `0x802dcc`), a zero guid compares as entry 0, and each effect's own-vehicle arm runs ahead of its critter arm (`0x802d29`).
    #[test]
    fn the_active_test_walks_all_three_effects() {
        let spell = |effects: [u32; 3], creatures: [i32; 3], rows: [i32; 3]| SpellDisplay {
            active_icon_id: 9,
            effects,
            effect_misc_value: creatures,
            effect_misc_value_b: rows,
            ..Default::default()
        };
        let slots = SummonPropertiesCatalog::from_slots([(41, 5), (61, 1)]);
        let catalog = SpellCatalog::from_displays([].into());
        let guid = |entry: u64| 0xF130_0000_0000_0000 | (entry << 24) | 7;
        // The spell's own cancelable aura is up throughout: only the walk can answer false.
        let own = UnitAuras::of(1, &[(0, 1, AURA_UPDATE_FLAG_CANCELABLE | 1)]);
        let active = |d: &SpellDisplay, out: Option<u64>, vehicle: Option<u32>| {
            is_active_spell(1, d, unit(Some(&own), out, vehicle), &catalog, &slots)
        };
        let second = spell([3, 28, 0], [0, 700, 0], [41, 0, 0]);
        let third = spell([3, 0, 28], [0, 0, 700], [41, 0, 0]);
        for d in [&second, &third] {
            assert!(active(d, Some(guid(700)), None));
            assert!(!active(d, Some(guid(701)), None), "another critter is out");
            assert!(!active(d, None, None), "nothing is out");
        }
        // The first summon decides: a later one of the critter out is never reached.
        let two = spell([28, 28, 0], [701, 700, 0], [41, 0, 0]);
        assert!(!active(&two, Some(guid(700)), None));
        assert!(active(&two, Some(guid(701)), None));
        // A slot-5 row in another effect's `EffectMiscValueB` is not read: the auras answer.
        let elsewhere = spell([3, 28, 0], [0, 700, 0], [61, 41, 0]);
        assert!(active(&elsewhere, Some(guid(701)), None));
        // No zero-guid test: a summon of creature 0 is active with nothing out, its own aura absent.
        let zero = spell([3, 28, 0], [0, 0, 0], [41, 0, 0]);
        let bare = |out| is_active_spell(2, &zero, unit(None, out, None), &catalog, &slots);
        assert!(bare(None));
        assert!(!bare(Some(guid(700))));
        // Effect 0's critter arm answers before effect 1's own-vehicle arm; within one effect the vehicle is first.
        assert!(!active(&two, Some(guid(700)), Some(700)));
        assert!(active(&two, Some(guid(700)), Some(701)));
    }

    /// Walks every `Spell.dbc` spell carrying a shapeshift form through the click path
    /// (`is_active_spell` + `form_cancel_blocked`, `0x80da80` -> `0x802cb0` -> `0x802f80`) and
    /// compares against the old form-byte disposition.
    #[test]
    fn every_shipped_form_spell_click_path_vs_form_byte() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
        let forms =
            benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc");
        let summons =
            benilla_formats::load_summon_properties(&mut chain).expect("SummonProperties.dbc");

        #[derive(Debug, PartialEq, Eq)]
        enum Outcome {
            Cast,
            Cancel,
            NoOp,
        }

        let mut total = 0usize;
        let mut diff_same_aura = Vec::new();
        let mut diff_other_aura = Vec::new();
        for (id, d) in catalog.iter() {
            let Some(form_id) = d.shapeshift_form else {
                continue;
            };
            let Ok(form_byte) = u8::try_from(form_id) else {
                continue;
            };
            if form_byte == 0 {
                continue;
            }
            total += 1;
            // Old form-byte disposition when the player is in `form_byte`.
            let old = match forms.get(&form_id).is_some_and(ShapeshiftForm::cancelable) {
                true => Outcome::Cancel,
                false => Outcome::NoOp,
            };
            // 12340 click path when the player's own cancelable aura of `id` is up.
            let own_aura = UnitAuras::of(1, &[(0, id, AURA_UPDATE_FLAG_CANCELABLE | 1)]);
            let click_own =
                if is_active_spell(id, d, unit(Some(&own_aura), None, None), &catalog, &summons) {
                    if form_cancel_blocked(d, form_byte, &forms) {
                        Outcome::NoOp
                    } else {
                        Outcome::Cancel
                    }
                } else {
                    Outcome::Cast
                };
            if click_own != old {
                diff_same_aura.push((
                    id,
                    d.name.clone(),
                    form_id,
                    d.active_icon_id,
                    old,
                    click_own,
                ));
            }
            // 12340 click path when the player is in `form_byte` via a DIFFERENT spell's aura
            // (so `id`'s own aura is absent).
            let other_aura = UnitAuras::of(
                1,
                &[(0, id.wrapping_add(999_999), AURA_UPDATE_FLAG_CANCELABLE | 1)],
            );
            let click_other = if is_active_spell(
                id,
                d,
                unit(Some(&other_aura), None, None),
                &catalog,
                &summons,
            ) {
                if form_cancel_blocked(d, form_byte, &forms) {
                    Outcome::NoOp
                } else {
                    Outcome::Cancel
                }
            } else {
                Outcome::Cast
            };
            if click_other != Outcome::Cast {
                diff_other_aura.push((id, d.name.clone(), form_id));
            }
        }
        diff_same_aura.sort_by_key(|x| x.0);
        assert!(total >= 50, "expected shipped form spells, got {total}");
        // Every form spell with its own aura absent casts under 12340 (never cancels another
        // spell's form aura), whereas the old form-byte check would cancel or no-op.
        assert!(
            diff_other_aura.is_empty(),
            "form spell with another spell's aura active must cast: {diff_other_aura:?}"
        );
        // Any form spell where own-aura click disagrees with form-byte MUST be one with
        // `active_icon_id == 0` (and not a companion/mount), where 12340 casts instead of
        // canceling/no-oping.
        assert!(
            !diff_same_aura.is_empty(),
            "expected shipped form spells with ActiveIconID == 0 where click casts"
        );
        for (id, name, form_id, active_icon_id, _old, click_own) in &diff_same_aura {
            assert_eq!(
                (*active_icon_id, click_own),
                (0, &Outcome::Cast),
                "unexpected difference on spell {id} ({name}, form {form_id})"
            );
        }
        // Key player stance/form spells: Battle Stance (2457) is non-cancelable no-op, while
        // Bear Form (5487), Cat Form (768), Ghost Wolf (2645), Shadowform (15473) cancel.
        for (id, want) in [
            (2457, Outcome::NoOp),
            (71, Outcome::NoOp),
            (2458, Outcome::NoOp),
            (5487, Outcome::Cancel),
            (768, Outcome::Cancel),
            (2645, Outcome::Cancel),
            (15473, Outcome::Cancel),
        ] {
            let d = catalog.get(id).expect("player form spell");
            let form_byte = d.shapeshift_form.expect("form id") as u8;
            let own = UnitAuras::of(1, &[(0, id, AURA_UPDATE_FLAG_CANCELABLE | 1)]);
            let got = if is_active_spell(id, d, unit(Some(&own), None, None), &catalog, &summons) {
                if form_cancel_blocked(d, form_byte, &forms) {
                    Outcome::NoOp
                } else {
                    Outcome::Cancel
                }
            } else {
                Outcome::Cast
            };
            assert_eq!(got, want, "spell {id} ({})", d.name);
        }
    }
}
