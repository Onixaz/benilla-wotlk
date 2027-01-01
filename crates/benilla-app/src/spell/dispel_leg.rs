//! The last leg of the send's bound-target check (`0x803500`, from `0x80368d`): a dispel or steal
//! spell with nothing to remove is refused before it is sent.

use benilla_formats::{SpellCatalog, SpellDisplay};

use crate::units::unit_auras::UnitAuras;
use benilla_session::net::ObjectStore;
use benilla_ui::frames::unit_auras::UnitAura;

/// `SPELL_EFFECT_DISPEL`, `_DISPEL_MECHANIC` and `_STEAL_BENEFICIAL_BUFF` (`0x80369b`-`0x8036b0`).
const EFFECT_DISPEL: u32 = 38;
const EFFECT_DISPEL_MECHANIC: u32 = 108;
const EFFECT_STEAL: u32 = 126;
/// The area-aura effects, whose auras no dispel counts (`0x76bed0`).
const AREA_AURA_EFFECTS: [u32; 7] = [27, 35, 65, 119, 128, 129, 143];
/// The effects a charmed unit's aura needs one of (`0x7286c6`-`0x72879d`).
const CHARMED_EFFECTS: [u32; 3] = [6, 177, 2];
/// `AttributesEx & 0x10000`: any aura counts, on any unit (`0x803770`).
const ATTR_EX_ANY_AURA: u32 = 0x1_0000;
/// `Attributes & 0x40`, passive: never removable (`0x728675`).
const ATTR_PASSIVE: u32 = 0x40;
/// `AttributesEx & 0x44`, channeled: never stolen (`0x7287ad`).
const ATTR_EX_CHANNELED: u32 = 0x44;
/// `AttributesEx4 & 0x40`: never stolen (`0x7287b6`).
const ATTR_EX4_NOT_STEALABLE: u32 = 0x40;
/// `AttributesEx4 & (0x20000000 << effect)`: that effect finding nothing refuses the cast whatever
/// its other effects (`0x8037bf`).
const ATTR_EX4_EFFECT_MUST_REMOVE: u32 = 0x2000_0000;
/// `SPELL_FAILED_NOTHING_TO_DISPEL` and `_STEAL` in 3.3.5a's numbering (`0x803823`-`0x803833`).
const REASON_NOTHING_TO_DISPEL: u8 = 0x56;
const REASON_NOTHING_TO_STEAL: u8 = 0x57;

/// What the caster may do to a unit, which picks the auras that count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stance {
    /// May attack it: helpful auras only (`0x7285e3`).
    Attack,
    /// May assist it: any aura.
    Assist,
    /// Neither: the effect finds nothing on it and marks nothing (`0x8037a5`).
    Neither,
    /// Not known here: the server judges.
    Unknown,
}

/// A bound unit and whether it is listed as the caster.
pub(super) type BoundUnit<'a> = ((&'a ObjectStore, Option<&'a UnitAuras>), bool);

/// The refusal, in 3.3.5a's numbering, of a spell with a dispel or steal effect that finds no aura
/// it could remove on any bound unit. It still goes when it has an effect of another kind, unless
/// an empty-handed effect is marked in `AttributesEx4`.
pub(super) fn dispel_refusal(
    spell: &SpellDisplay,
    catalog: &SpellCatalog,
    units: &[Option<BoundUnit>],
    mut stance: impl FnMut(&ObjectStore, bool) -> Stance,
) -> Option<u8> {
    let is_removal = |e| matches!(e, EFFECT_DISPEL | EFFECT_DISPEL_MECHANIC | EFFECT_STEAL);
    if !spell.effects.iter().any(|&e| is_removal(e)) || units.iter().all(Option::is_none) {
        return None;
    }
    let mut marked = false;
    for &((store, auras), is_caster) in units.iter().flatten() {
        if !store.0.is_unit() {
            continue;
        }
        for (i, &effect) in spell.effects.iter().enumerate() {
            if !is_removal(effect) {
                continue;
            }
            let stance = if spell.attributes_ex & ATTR_EX_ANY_AURA != 0 {
                None
            } else {
                match stance(store, is_caster) {
                    Stance::Neither => continue,
                    Stance::Unknown => return None,
                    stance => Some(stance),
                }
            };
            let removal = Removal {
                misc: spell.effect_misc_value[i] as u32,
                effect,
            };
            // One removable aura on one unit passes the whole leg (`0x8037f7`).
            if removal.finds(catalog, store, auras, stance) {
                return None;
            }
            marked |= spell.attributes_ex4 & (ATTR_EX4_EFFECT_MUST_REMOVE << i) != 0;
        }
    }
    if !marked && spell.effects.iter().any(|&e| e != 0 && !is_removal(e)) {
        return None;
    }
    let dispels = spell
        .effects
        .iter()
        .any(|&e| matches!(e, EFFECT_DISPEL | EFFECT_DISPEL_MECHANIC));
    Some(if dispels {
        REASON_NOTHING_TO_DISPEL
    } else {
        REASON_NOTHING_TO_STEAL
    })
}

/// One removal effect: its kind and its misc value, a dispel class or a mechanic.
struct Removal {
    misc: u32,
    effect: u32,
}

impl Removal {
    /// `0x728500`: whether the unit holds an aura this effect could remove. `stance` is `None` for
    /// a spell that reads every aura. A unit with no aura table holds none: 3.3.5a's aura array
    /// fills from `SMSG_AURA_UPDATE` alone.
    fn finds(
        &self,
        catalog: &SpellCatalog,
        unit: &ObjectStore,
        auras: Option<&UnitAuras>,
        mut stance: Option<Stance>,
    ) -> bool {
        // A charmed unit, vehicles aside (`0x728550`-`0x728593`): nothing on one we may assist, and
        // on one we may attack any aura with one of [`CHARMED_EFFECTS`].
        let vehicle = unit
            .0
            .object_guid()
            .is_some_and(|g| (g >> 32) as u32 & 0xF0F0_0000 == 0xF050_0000);
        let mut charmed = false;
        if unit.0.unit_charmed_by().is_some() && !vehicle {
            match stance {
                Some(Stance::Assist) => return false,
                Some(Stance::Attack) => {
                    stance = None;
                    charmed = true;
                }
                _ => {}
            }
        }
        auras.is_some_and(|t| {
            t.all_slots().any(|aura| {
                !(stance == Some(Stance::Attack) && aura.is_harmful())
                    && catalog
                        .get(aura.spell_id)
                        .is_some_and(|d| self.removes(catalog, aura, d, charmed))
            })
        })
    }

    fn removes(
        &self,
        catalog: &SpellCatalog,
        aura: &UnitAura,
        d: &SpellDisplay,
        charmed: bool,
    ) -> bool {
        // The effects this aura applies, by its wire flags.
        let applied =
            |of: &[u32]| (0..3).any(|i| aura.flags & (1 << i) != 0 && of.contains(&d.effects[i]));
        if d.attributes & ATTR_PASSIVE != 0
            || applied(&AREA_AURA_EFFECTS)
            || charmed && !applied(&CHARMED_EFFECTS)
        {
            return false;
        }
        if self.effect == EFFECT_STEAL
            && (d.attributes_ex & ATTR_EX_CHANNELED != 0
                || d.attributes_ex4 & ATTR_EX4_NOT_STEALABLE != 0)
        {
            return false;
        }
        if self.effect == EFFECT_DISPEL_MECHANIC {
            // The spell's mechanic, or any of its effects', applied or not (`0x7287c5`-`0x728811`).
            d.mechanic == self.misc
                || (0..3).any(|i| d.effects[i] != 0 && d.effect_mechanic[i] == self.misc)
        } else {
            catalog.dispel_mask(self.misc) & 1u32.wrapping_shl(d.dispel) != 0
        }
    }
}

#[cfg(test)]
mod tests;
