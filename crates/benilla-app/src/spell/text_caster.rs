//! The active player as the spell-text parser reads it ([`benilla_formats::Caster`]): its known
//! spells, its auras, the expression operands off its fields ([`Operands`]), its power costs and
//! its cast speed.

use std::collections::BTreeSet;

use benilla_formats::{PlayerValue, SpellDisplay};

use crate::items::Items;
use crate::net::ObjectStore;
use crate::unit_auras::UnitAuras;

use super::SpellModifiers;

const OPERANDS: usize = PlayerValue::ALL.len();

/// Every [`PlayerValue`] as the player's fields give it, in [`PlayerValue::ALL`] order; all 0
/// without a player.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Operands(
    [f32; OPERANDS],
    /// The spell cost runs, which a cost token reads.
    [u32; 14],
);

impl Default for Operands {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Operands {
    /// No player's operands.
    pub(crate) const ZERO: Self = Self([0.0; OPERANDS], [0; 14]);

    pub(crate) fn of(store: Option<&ObjectStore>, items: &Items) -> Self {
        match store {
            Some(store) => Self(
                PlayerValue::ALL.map(|v| operand(store, items, v)),
                store.0.unit_power_cost_words(),
            ),
            None => Self::default(),
        }
    }

    pub(crate) fn get(&self, v: PlayerValue) -> f32 {
        self.0[v.index()]
    }
}

/// The two-handed test's weapon subclasses (`0x714c80`): two-handed axe, mace and sword, polearm,
/// staff, the second exotic, spear and fishing pole.
fn two_handed(class: u32, subclass: u32) -> bool {
    class == 2 && matches!(subclass, 1 | 5 | 6 | 8 | 10 | 12 | 17 | 20)
}

/// The tooltip variable's value (`0x5782d0`) for a value off the player's fields.
fn operand(store: &ObjectStore, items: &Items, v: PlayerValue) -> f32 {
    let p = &store.0;
    let stat = |i: u8| p.unit_stat(i).unwrap_or(0) as i32;
    let weapon = |hand: u8| {
        // The visible weapon of slot 15 + hand, and its first damage range when physical.
        p.player_visible_item_entry(15 + hand)
            .and_then(|entry| items.template_cached(entry))
            .filter(|t| t.dmg_type == 0)
    };
    let school_power = |s: u8| {
        p.player_mod_damage_done_pos(s).unwrap_or(0) + p.player_mod_damage_done_neg(s).unwrap_or(0)
    };
    let (armor, armor_pos, armor_neg) = (
        p.unit_resistance(0).unwrap_or(0),
        p.player_resistance_buff_pos(0).unwrap_or(0),
        p.player_resistance_buff_neg(0).unwrap_or(0),
    );
    match v {
        PlayerValue::Stat(i) => stat(i).max(0) as f32,
        PlayerValue::BaseStat(i) => {
            stat(i) as f32
                - p.player_posstat(i).unwrap_or(0) as f32
                - p.player_negstat(i).unwrap_or(0) as f32
        }
        PlayerValue::AttackPower => (p.unit_attack_power().unwrap_or(0) as f32).max(0.0),
        PlayerValue::AttackPowerTotal => {
            let (pos, neg) = p.unit_attack_power_mods();
            let sum = p.unit_attack_power().unwrap_or(0) + i32::from(pos) + i32::from(neg);
            ((p.unit_attack_power_multiplier().unwrap_or(0.0) + 1.0) * sum as f32).max(0.0)
        }
        PlayerValue::RangedAttackPower => {
            (p.unit_ranged_attack_power().unwrap_or(0) as f32).max(0.0)
        }
        PlayerValue::RangedAttackPowerTotal => {
            let (pos, neg) = p.unit_ranged_attack_power_mods();
            let sum = p.unit_ranged_attack_power().unwrap_or(0) + i32::from(pos) + i32::from(neg);
            ((p.unit_ranged_attack_power_multiplier().unwrap_or(0.0) + 1.0) * sum as f32).max(0.0)
        }
        PlayerValue::WeaponMin(hand) => weapon(hand).map_or(0.0, |t| t.dmg_min),
        PlayerValue::WeaponMax(hand) => weapon(hand).map_or(0.0, |t| t.dmg_max),
        PlayerValue::DamageMin(hand) => {
            let d = match hand {
                0 => p.unit_min_damage(),
                1 => p.unit_min_offhand_damage(),
                _ => p.unit_min_ranged_damage(),
            };
            d.unwrap_or(0.0).floor().max(1.0)
        }
        PlayerValue::DamageMax(hand) => {
            let d = match hand {
                0 => p.unit_max_damage(),
                1 => p.unit_max_offhand_damage(),
                _ => p.unit_max_ranged_damage(),
            };
            d.unwrap_or(0.0).ceil().max(1.0)
        }
        // The resistance read for school 0: the base less both buffs, the effective clamped.
        PlayerValue::BaseArmor => (armor - armor_pos - armor_neg) as f32,
        PlayerValue::Armor => armor.max(0) as f32,
        PlayerValue::AttackSpeed(hand) => {
            let ms = match hand {
                0 | 1 => p.unit_base_attack_time(hand),
                _ => p.unit_ranged_attack_time(),
            };
            (f64::from(ms.unwrap_or(0)) * 0.001) as f32
        }
        PlayerValue::Level => p.unit_level().unwrap_or(0) as i32 as f32,
        // The main hand's virtual item (`0x71f440`), hidden while a disarm holds a weapon.
        PlayerValue::Hands => {
            let main = p
                .player_visible_item_entry(15)
                .and_then(|entry| items.template_cached(entry));
            let held = main.filter(|t| !(crate::items::is_disarmed(store) && t.class == 2));
            if held.is_some_and(|t| two_handed(t.class, t.subclass)) {
                2.0
            } else {
                1.0
            }
        }
        PlayerValue::SpellPower => (2..=6).map(school_power).fold(school_power(1), i32::min) as f32,
        PlayerValue::SchoolSpellPower(s) => school_power(s) as f32,
        PlayerValue::HealingPower => p.player_mod_healing_done_pos().unwrap_or(0) as f32,
        // The multipliers the server starts at 1.0, read so before they stream.
        PlayerValue::SchoolDamagePct(s) => p.player_mod_damage_done_pct(s).unwrap_or(1.0),
        PlayerValue::HealingPct => p.player_mod_healing_pct().unwrap_or(1.0),
        PlayerValue::HealingDonePct => p.player_mod_healing_done_pct().unwrap_or(1.0),
    }
}

/// The active player for one parse.
pub(crate) struct TextCaster<'a> {
    pub(crate) store: &'a ObjectStore,
    /// The known spells (`SMSG_INITIAL_SPELLS` and its learns).
    pub(crate) known: &'a BTreeSet<u32>,
    pub(crate) auras: Option<&'a UnitAuras>,
    /// The spell catalog, for the duration read's aura test (`0x800b51`).
    pub(crate) catalog: Option<&'a benilla_formats::SpellCatalog>,
    pub(crate) operands: &'a Operands,
    pub(crate) mods: &'a SpellModifiers,
    /// The player's skill in a spell's line, the per-level cost term's level.
    pub(crate) skill: &'a dyn Fn(u32) -> u32,
    /// The view's resolved power cost, the player's or its pet's.
    pub(crate) power_cost: &'a dyn Fn(&SpellDisplay) -> i32,
}

impl benilla_formats::Caster for TextCaster<'_> {
    fn knows_spell(&self, spell: u32) -> bool {
        self.known.contains(&spell)
    }

    fn has_aura(&self, spell: u32) -> bool {
        self.auras
            .is_some_and(|a| a.iter().any(|aura| aura.spell_id == spell))
    }

    fn value(&self, value: PlayerValue) -> f32 {
        self.operands.get(value)
    }

    fn power_cost(&self, d: &SpellDisplay) -> i32 {
        (self.power_cost)(d)
    }

    /// The per-second cost lookup (`0x7ff100`): the per-second cost plus its per-level term at the
    /// spell's level less `baseLevel`, then op 14's percentage alone when positive.
    fn power_cost_per_second(&self, d: &SpellDisplay) -> i32 {
        let level = d.skill_level((self.skill)(d.id)) as i32;
        let cost = (d.mana_per_second as i32).wrapping_add(
            (d.mana_per_second_per_level as i32)
                .wrapping_mul(level.wrapping_sub(d.base_level as i32)),
        );
        match self.mods.pct_of(d, super::OP_COST) {
            Some(pct) if cost > 0 => cost.wrapping_mul(pct) / 100,
            _ => cost,
        }
    }

    fn cast_speed(&self) -> f32 {
        self.store.0.unit_mod_cast_speed().unwrap_or(1.0)
    }

    fn affected_by_aura(&self, aura_type: u32, d: &SpellDisplay) -> bool {
        self.catalog.is_some_and(|catalog| {
            super::aura_waiver::affected_by_aura(self.auras, catalog, aura_type, d)
        })
    }
}

/// A [`TextCaster`] that tracks nothing, its cost the player's own.
pub(crate) fn untracked<'a>(
    store: &'a ObjectStore,
    sources: (&'a BTreeSet<u32>, Option<&'a UnitAuras>),
    catalog: Option<&'a benilla_formats::SpellCatalog>,
    operands: &'a Operands,
    mods: &'a SpellModifiers,
    skill: &'a dyn Fn(u32) -> u32,
    power_cost: &'a dyn Fn(&SpellDisplay) -> i32,
) -> TextCaster<'a> {
    TextCaster {
        store,
        known: sources.0,
        auras: sources.1,
        catalog,
        operands,
        mods,
        skill,
        power_cost,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::SpellCatalog;

    /// `TextCaster` answers the duration read's aura test through [`affected_by_aura`]
    /// (`0x800b51`): present, absent, and a mask that does not name the spell.
    #[test]
    fn the_caster_context_answers_the_aura_316_duration_haste_test() {
        const AURA: u32 = 500;
        let asked = SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let aura = |mask: u32| {
            let mut d = SpellDisplay {
                spell_family: 7,
                ..Default::default()
            };
            d.effect_apply_aura[0] = 316;
            d.effect_spell_class_mask[0] = [mask, 0, 0];
            d
        };
        let catalog = SpellCatalog::from_displays([(AURA, aura(1 << 5))].into_iter().collect());
        let disjoint = SpellCatalog::from_displays([(AURA, aura(1 << 6))].into_iter().collect());
        let held = UnitAuras::of(1, &[(0, AURA, 1)]);
        let store = ObjectStore(benilla_protocol::ObjectFields::default());
        let known = BTreeSet::new();
        let operands = Operands::ZERO;
        let mods = SpellModifiers::default();
        let skill = |_: u32| 0;
        let cost = |d: &SpellDisplay| d.mana_cost as i32;
        let answers = |catalog: Option<&SpellCatalog>, auras: Option<&UnitAuras>| {
            let caster = TextCaster {
                store: &store,
                known: &known,
                auras,
                catalog,
                operands: &operands,
                mods: &mods,
                skill: &skill,
                power_cost: &cost,
            };
            benilla_formats::Caster::affected_by_aura(&caster, 316, &asked)
        };
        assert!(answers(Some(&catalog), Some(&held)));
        assert!(!answers(Some(&catalog), None));
        assert!(!answers(Some(&disjoint), Some(&held)));
        assert!(!answers(None, Some(&held)));
    }
}
