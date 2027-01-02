//! The pet paper-doll: `PetPaperDollFrame`'s combat stats, read at the call off the `"pet"` token's
//! unit through the character sheet's descriptor-only core (`PetPaperDollFrame.lua:12-20`,
//! `:73-81`), and its model booth; the stat events fire from the unit's field watches (`0x614190`),
//! `PET_UI_CLOSE` from [`crate::frames::pet::set_pet_tail`] and `PET_UI_UPDATE` from the pet
//! number's field handler; nothing fires the page's `UNIT_DEFENSE`.

use benilla_ui::script::UiScript;
use bevy::prelude::*;

use crate::frames::pet::PetUnit;
use crate::game_loop::RenderStep;
use crate::ui_host::portrait::PetDollBooth;

pub(crate) struct UiPetDollPlugin;

impl Plugin for UiPetDollPlugin {
    fn build(&self, app: &mut App) {
        // The model frame's render (`0x960240`), in the UI render after every `OnUpdate`.
        app.add_systems(
            PostUpdate,
            sync_pet_booth
                .in_set(crate::ui_host::portrait::PaneFeed)
                .in_set(RenderStep::UiRender)
                .run_if(crate::ui_host::script::ingame_ui_up),
        );
    }
}

/// The booth `PetModelFrame` draws, read each frame as the model frame renders (`0x960240`): its facing, which the rotate buttons write (`0x9606e0`), and the pet's model.
pub(crate) fn sync_pet_booth(
    script: Option<NonSend<UiScript>>,
    pet: PetUnit,
    mut booth: ResMut<PetDollBooth>,
) {
    let Some(script) = script else {
        return;
    };
    // Written every frame, pet or not, so a new pet does not snap to a stale yaw.
    let yaw = script.model_pane_facing("PetModelFrame");
    // The "pet" token's unit, our charm else our summon (`0x60acc3`-`0x60acd3`).
    let pet_guid = pet.token_guid().unwrap_or(0);
    // A guid whose object never streamed is no pet: `None` empties the booth.
    let unit = (pet_guid != 0).then(|| pet.entity(pet_guid)).flatten();
    if booth.yaw != yaw || booth.unit != unit {
        debug!("pet booth: yaw {yaw:.4} unit {unit:?}");
    }
    booth.yaw = yaw;
    booth.unit = unit;
}

/// The unit's health and power modifiers (`0x71b8d0`, `0x71b960`) for our pet: 1.0
/// under a hunter (`0x71b99e`, class 3), else its creature record's multipliers, 0.0 uncached.
pub(crate) fn pet_modifiers(
    pet: &benilla_session::net::ObjectStore,
    owner_class: Option<u8>,
    names: &crate::units::names::NameCache,
) -> (f32, f32) {
    const CLASS_HUNTER: u8 = 3;
    if pet.0.unit_is_pet_or_charm() && owner_class == Some(CLASS_HUNTER) {
        return (1.0, 1.0);
    }
    pet.0
        .object_entry()
        .and_then(|e| names.creature_record(e))
        .map_or((0.0, 0.0), |r| (r.health_modifier, r.power_modifier))
}

#[cfg(test)]
mod tests {
    use crate::frames::char::unit_combat_stats;
    use benilla_protocol::messages::{ObjectFields, ObjectType};

    use benilla_session::net::ObjectStore;

    // The UNIT-block field indices the core reads (`benilla_protocol`'s `fields::FIELD_UNIT_*`).
    const BASEATTACKTIME: u16 = benilla_protocol::field::FIELD_UNIT_BASEATTACKTIME;
    const MINDAMAGE: u16 = benilla_protocol::field::FIELD_UNIT_MINDAMAGE;
    const MAXDAMAGE: u16 = benilla_protocol::field::FIELD_UNIT_MAXDAMAGE;
    const STAT0: u16 = benilla_protocol::field::FIELD_UNIT_STAT0;
    const RESISTANCES0: u16 = benilla_protocol::field::FIELD_UNIT_RESISTANCES;
    const ATTACK_POWER: u16 = benilla_protocol::field::FIELD_UNIT_ATTACK_POWER;
    const ATTACK_POWER_MODS: u16 = benilla_protocol::field::FIELD_UNIT_ATTACK_POWER_MODS;

    /// A boar's descriptor: the UNIT block alone, built as a create block, because a live pet
    /// arrives as one and a create reads an absent field as 0, not unknown.
    fn boar() -> ObjectStore {
        ObjectStore(
            ObjectFields::from_pairs(&[
                (STAT0, 63),     // strength
                (STAT0 + 1, 45), // agility
                (STAT0 + 2, 68), // stamina
                (STAT0 + 3, 32), // intellect
                (STAT0 + 4, 42), // spirit
                (RESISTANCES0, 1810),
                (RESISTANCES0 + 2, 15), // fire
                (BASEATTACKTIME, 2000),
                (MINDAMAGE, 30.5f32.to_bits()),
                (MAXDAMAGE, 44.5f32.to_bits()),
                (ATTACK_POWER, 178),
                // The MODS field is a packed signed pair: pos in the low word, neg in the high.
                (ATTACK_POWER_MODS, (((-4i16) as u16 as u32) << 16) | 12),
            ])
            .into_created(ObjectType::Unit),
        )
    }

    /// PLAYER-block values keep their defaults: the reference's pet sheet shows no buff split.
    #[test]
    fn the_core_reads_a_creatures_unit_block_and_defaults_the_rest() {
        let s = unit_combat_stats(&boar(), None);
        assert_eq!(s.stats, [63, 45, 68, 32, 42]);
        assert_eq!(s.resistances, [1810, 0, 15, 0, 0, 0, 0]);
        assert_eq!(s.min_damage, 30.5);
        assert_eq!(s.max_damage, 44.5);
        assert_eq!(s.main_attack_time_ms, 2000);
        assert_eq!(
            (s.attack_power, s.attack_power_pos, s.attack_power_neg),
            (178, 12, -4)
        );
        assert_eq!(s.stat_pos, [0; 5]);
        assert_eq!(s.stat_neg, [0; 5]);
        assert_eq!(s.resistance_pos, [0; 7]);
        assert_eq!(s.resistance_neg, [0; 7]);
        assert_eq!((s.physical_bonus_pos, s.physical_bonus_neg), (0, 0));
        // `damage_percent` stays 1.0: the stock Lua divides the damage range by it.
        assert_eq!(s.damage_percent, 1.0);
        assert!(!s.has_offhand && !s.has_wand);
        assert_eq!(s.main_weapon_skill, (0, 0));
        assert_eq!(s.ranged_weapon_skill, (0, 0));
        assert_eq!(
            s.defense_skill,
            (0, 0),
            "a pet's snapshot has no defense pair; `UnitDefense(\"pet\")` answers level × 5 itself"
        );
    }

    #[test]
    fn an_unstreamed_pet_reads_the_absent_shape() {
        let s = unit_combat_stats(&ObjectStore(ObjectFields::from_pairs(&[])), None);
        assert_eq!(s.stats, [0; 5]);
        assert_eq!(s.resistances, [0; 7]);
        assert_eq!(s.damage_percent, 1.0);
        // Zero swing time passes through as zero (`0x610a00`, `0x610550`); no 2000 ms default.
        assert_eq!(s.main_attack_time_ms, 0);
    }

    #[test]
    fn the_feeds_composition_answers_the_pet_bindings() {
        let mut s = benilla_ui::script::UiScript::new().unwrap();
        s.set_pet_combat_stats(Some(unit_combat_stats(&boar(), None)));

        // `PetPaperDollFrame.lua:149`'s read; stamina is the third, 1-based.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitStat("pet", 3)"#)
                .unwrap(),
            (68, 68, 0, 0)
        );
        // `PetPaperDollFrame.lua:112`'s read; fire is school 2.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(r#"return UnitResistance("pet", 2)"#)
                .unwrap(),
            (15, 15, 0, 0)
        );
        // `PaperDollFrame_SetArmor("pet", "Pet")`'s.
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("pet")"#)
                .unwrap(),
            (1810, 1810, 1810, 0, 0)
        );
        // `PaperDollFrame_SetDamage`'s, and the `/ percent` divisor it feeds.
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, i64, i64, f64)>(r#"return UnitDamage("pet")"#)
                .unwrap(),
            (30.5, 44.5, 0.0, 0.0, 0, 0, 1.0)
        );
        // `PaperDollFrame_SetAttackPower`'s.
        assert_eq!(
            s.eval::<(i64, i64, i64)>(r#"return UnitAttackPower("pet")"#)
                .unwrap(),
            (178, 12, -4)
        );

        // Dismissing the pet pushes `None`: every line falls back to the absent shape.
        s.set_pet_combat_stats(None);
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, i64)>(r#"return UnitArmor("pet")"#)
                .unwrap(),
            (0, 0, 0, 0, 0)
        );
    }
}
