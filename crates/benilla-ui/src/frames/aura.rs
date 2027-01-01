//! The buff and debuff lists: which of a unit's auras each list holds, and the facts the getters answer
//! (`0x6147c0`).

use crate::frames::unit_auras::{AuraRank, ListRules, UnitAura};
use crate::script::{AuraFacts, AuraState};
use benilla_formats::{SpellCatalog, SpellDisplay, SpellDurationCatalog};
use benilla_protocol::messages::{
    RecordAura, AURA_UPDATE_FLAG_HARMFUL, AURA_UPDATE_FLAG_SELF_CAST,
};
use benilla_protocol::{ObjectFields, OwnerFallback};

/// What one listed aura is built from, with the spell tables and the clock offset. `expires_at` is
/// on the real clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AuraInput {
    pub spell_id: u32,
    pub stacks: u8,
    pub flags: u8,
    pub caster: u64,
    pub duration_ms: u32,
    pub expires_at: f64,
}

impl From<&UnitAura> for AuraInput {
    fn from(a: &UnitAura) -> Self {
        Self {
            spell_id: a.spell_id,
            stacks: a.stacks,
            flags: a.flags,
            caster: a.caster,
            duration_ms: a.duration_ms,
            expires_at: a.expires_at,
        }
    }
}

/// The spell tables a walk reads, the viewer its filter reads, and `GetTime()` minus the real
/// clock, which rebases an expiry.
#[derive(Clone, Copy)]
pub struct ListCtx<'a> {
    pub catalog: Option<&'a SpellCatalog>,
    pub durations: Option<&'a SpellDurationCatalog>,
    pub viewer: Viewer,
    pub clock_offset: f64,
    /// What the `RAID` list and the rank read off the book; `None` lists nothing under `RAID`.
    pub raid: Option<RaidBook<'a>>,
    /// The book's steal mask where we can attack the unit walked, else 0 (`0x53d683`, `0x53d6b5`).
    pub steal_mask: u32,
}

/// The book's side of the finder's second list (`0x72c510`): the player's spells and its pet's,
/// and the dispel types its dispel effects name.
#[derive(Clone, Copy)]
pub struct RaidBook<'a> {
    pub known: &'a std::collections::BTreeSet<u32>,
    pub pet: &'a [benilla_protocol::messages::PetActionEntry],
    pub dispel_types: &'a [i32],
}

impl RaidBook<'_> {
    /// A spell of ours or our pet's.
    fn knows(&self, spell: u32) -> bool {
        self.known.contains(&spell) || self.pet.iter().any(|e| e.action() == spell)
    }
}

/// The dispel types the book registers at learn (`0x542170`): each `SPELL_EFFECT_DISPEL` (38)
/// effect not aimed at an enemy (implicit target 6) names its misc value once.
pub fn dispel_types(known: &std::collections::BTreeSet<u32>, catalog: &SpellCatalog) -> Vec<i32> {
    let mut out = Vec::new();
    for d in known.iter().filter_map(|&id| catalog.get(id)) {
        for i in 0..3 {
            let misc = d.effect_misc_value[i];
            if d.effects[i] == 38 && d.effect_implicit_target_a[i] != 6 && !out.contains(&misc) {
                out.push(misc);
            }
        }
    }
    out
}

/// The creature entries the book registers at learn (`0x54208c`-`0x542136`): the misc value of a
/// first effect that summons (28) or summons a pet (56).
pub fn summon_entries(known: &std::collections::BTreeSet<u32>, catalog: &SpellCatalog) -> Vec<u32> {
    known
        .iter()
        .filter_map(|&id| catalog.get(id))
        .filter(|d| matches!(d.effects[0], 28 | 56))
        .filter_map(|d| u32::try_from(d.effect_misc_value[0]).ok())
        .filter(|&entry| entry != 0)
        .collect()
}

/// The steal mask a known spell registers at learn (`0x542222`-`0x542270`): its first effect steals
/// a buff (126) from an enemy (implicit target 6), naming the class mask of its misc value.
pub fn steal_mask(known: &std::collections::BTreeSet<u32>, catalog: &SpellCatalog) -> Option<u32> {
    known
        .iter()
        .filter_map(|&id| catalog.get(id))
        .filter(|d| d.effects[0] == 126 && d.effect_implicit_target_a[0] == 6)
        .map(|d| catalog.dispel_mask(d.effect_misc_value[0] as u32))
        .next_back()
}

/// The area-aura effects (`0x76bed0`'s table): persistent area aura and the area auras.
const AREA_AURA_EFFECTS: [u32; 7] = [27, 35, 65, 119, 128, 129, 143];

/// `isStealable` (`0x53d680`, from `0x614999`): a buff, on a unit we can attack, with the book's
/// steal mask naming its dispel class; never a passive (`Attributes & 0x40`), a channeled
/// (`AttributesEx & 0x44`) or a not-stealable one (`AttributesEx4 & 0x40`), nor one with an area
/// aura among the effects it holds (the flag's effect bits).
fn can_steal(mask: u32, d: Option<&SpellDisplay>, flags: u8) -> bool {
    let Some(d) = d else {
        return false;
    };
    mask != 0
        && flags & AURA_UPDATE_FLAG_HARMFUL == 0
        && d.attributes & 0x40 == 0
        && !(0..3).any(|i| flags & (1 << i) != 0 && AREA_AURA_EFFECTS.contains(&d.effects[i]))
        && d.attributes_ex & 0x44 == 0
        && d.attributes_ex4 & 0x40 == 0
        && 1u32.wrapping_shl(d.dispel) & mask != 0
}

/// Whether the finder's second list holds this aura (`0x72c510`): a buff whose exact spell the
/// player or its pet knows and could cast on another (`0x53d8a0`: `AttributesExC & 0x4000` clear,
/// a first implicit target other than self, no area-aura or persistent-area effect), or a debuff
/// whose dispel type the book's dispels name (`0x53bdf0`).
pub fn in_raid_list(
    book: Option<RaidBook>,
    d: Option<&SpellDisplay>,
    spell_id: u32,
    harmful: bool,
) -> bool {
    let (Some(book), Some(d)) = (book, d) else {
        return false;
    };
    if harmful {
        return i32::try_from(d.dispel).is_ok_and(|t| book.dispel_types.contains(&t));
    }
    book.knows(spell_id)
        && d.attributes_ex3 & 0x4000 == 0
        && d.effect_implicit_target_a[0] != 1
        && !d.effects.iter().any(|e| AREA_AURA_EFFECTS.contains(e))
}

/// What the aura-show check (`0x53d580`) reads off the active player: the casters its caster-only
/// leg admits, the player and its pet, and the aura vision byte (`PLAYER_FIELD_BYTES2` byte 3).
#[derive(Clone, Copy, Debug, Default)]
pub struct Viewer {
    pub player: u64,
    pub pet: u64,
    pub vision: u8,
}

/// One aura as `0x6147c0` pushes it: helpful unless flagged harmful (`0x72ca9e`), cancelable by
/// its flag (`0x72cad0`), and a timed aura's duration and expiry in seconds on the `GetTime()`
/// clock (`0x61493d`), both 0 for an untimed one.
pub fn aura_state(ctx: ListCtx, a: &AuraInput) -> AuraState {
    let catalog = ctx.catalog;
    let display = catalog.and_then(|cat| cat.get(a.spell_id));
    let cancelable = a.flags & benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE != 0;
    let (duration, expiration_time) = if a.expires_at > 0.0 {
        (
            f64::from(a.duration_ms) / 1000.0,
            a.expires_at + ctx.clock_offset,
        )
    } else {
        (0.0, 0.0)
    };
    AuraState {
        spell_id: a.spell_id,
        name: display.map(|d| d.name.clone()),
        icon: display.and_then(|d| d.icon.clone()),
        count: a.stacks,
        debuff_type: display
            .zip(catalog)
            .and_then(|(d, cat)| cat.dispel_name(d))
            .map(str::to_string),
        duration,
        expiration_time,
        helpful: a.flags & AURA_UPDATE_FLAG_HARMFUL == 0,
        cancelable,
        until_cancelled: until_cancelled(
            display,
            display.and_then(|d| ctx.durations.and_then(|c| c.get(d.duration_index))),
            cancelable,
            expiration_time,
        ),
        channeled: display.is_some_and(|d| d.attributes_ex & SPELL_ATTR_EX_IS_CHANNELED != 0),
        rank: display.and_then(|d| d.rank.clone()),
        caster: a.caster,
        consolidate: display.is_some_and(|d| d.attributes_ex7 & 0x1000_0000 != 0),
        raid: in_raid_list(
            ctx.raid,
            display,
            a.spell_id,
            a.flags & AURA_UPDATE_FLAG_HARMFUL != 0,
        ),
        stealable: can_steal(ctx.steal_mask, display, a.flags),
    }
}

/// The facts the finder's filter and name match read off `a` (`0x72ca9e`-`0x72cae3`), with its
/// `RAID` membership and whether it is ours as the walk found them.
pub fn aura_facts<'a>(ctx: ListCtx<'a>, a: &AuraInput, raid: bool, ours: bool) -> AuraFacts<'a> {
    let display = ctx.catalog.and_then(|cat| cat.get(a.spell_id));
    AuraFacts {
        spell_id: a.spell_id,
        helpful: a.flags & AURA_UPDATE_FLAG_HARMFUL == 0,
        cancelable: a.flags & benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE != 0,
        raid,
        ours,
        name: display.map(|d| d.name.as_str()),
        rank: display.and_then(|d| d.rank.as_deref()),
    }
}

/// Whether an aura is ours (`0x53bd70`): cast by us, by a unit that charms or summons us, or by one
/// whose charmer, else creator, is us. `fields` are the caster's where we hold it as a unit.
pub fn is_ours(me: u64, caster: u64, fields: Option<&ObjectFields>) -> bool {
    me != 0
        && caster != 0
        && (caster == me
            || fields.and_then(ObjectFields::unit_pet_guid) == Some(me)
            || fields.and_then(|c| c.unit_owner(OwnerFallback::CreatedBy)) == Some(me))
}

/// The rebuild's rules on a held unit: `caster` finds a held unit's fields and `known_creature`
/// whether an entry's creature record came.
pub struct TableRules<'a, C, K> {
    pub ctx: ListCtx<'a>,
    /// The creature entries our summon spells name (`0xbe8e44`).
    pub summon_entries: &'a [u32],
    pub caster: C,
    pub known_creature: K,
}

impl<'a, C, K> TableRules<'a, C, K>
where
    C: Fn(u64) -> Option<&'a ObjectFields>,
    K: Fn(u32) -> bool,
{
    /// Whether we could apply it (`0x53d750`): a known spell of ours or our pet's with an aura
    /// effect (`0x76bd50`), or the cast of a controlled creature, its record held (`0x53d830`), of a
    /// kind our spells summon.
    fn applicable(&self, a: &UnitAura, caster: Option<&ObjectFields>) -> bool {
        let book = self.ctx.raid.as_ref();
        let known = book.is_some_and(|b| b.knows(a.spell_id));
        let applies = known
            && self
                .ctx
                .catalog
                .and_then(|c| c.get(a.spell_id))
                .is_some_and(|d| {
                    d.effects
                        .iter()
                        .any(|&e| e == 6 || AREA_AURA_EFFECTS.contains(&e))
                });
        applies
            || caster
                .filter(|c| c.unit_owner(OwnerFallback::CreatedBy).is_some())
                .and_then(ObjectFields::object_entry)
                .is_some_and(|e| self.summon_entries.contains(&e) && (self.known_creature)(e))
    }
}

impl<'a, C, K> ListRules for TableRules<'a, C, K>
where
    C: Fn(u64) -> Option<&'a ObjectFields>,
    K: Fn(u32) -> bool,
{
    fn shown(&self, a: &UnitAura) -> bool {
        shown_in_aura_ui(self.ctx, a.spell_id, a.flags, a.caster)
    }

    fn raid(&self, a: &UnitAura) -> bool {
        let display = self.ctx.catalog.and_then(|c| c.get(a.spell_id));
        in_raid_list(self.ctx.raid, display, a.spell_id, a.is_harmful())
    }

    fn rank(&self, a: &UnitAura) -> AuraRank {
        let caster = (self.caster)(a.caster);
        if is_ours(self.ctx.viewer.player, a.caster, caster) {
            AuraRank::Ours
        } else if self.applicable(a, caster) {
            AuraRank::Applicable
        } else {
            AuraRank::Other
        }
    }
}

/// A roster record's aura block as `UnitAura`'s record walk reads it (`0x614a80`-`0x614b9c`):
/// slots from 0 up to the first empty one (`0x614a83`), the display filter alone, no unit gate,
/// and no caster, so a caster-only aura is never listed. Each aura's own flags byte says harmful
/// (`0x80`) and cancelable (`0x10`); the stack count is always 1 and nothing is timed (`0x614bab`).
pub fn record_inputs<'a>(
    auras: impl Iterator<Item = RecordAura> + 'a,
    ctx: ListCtx<'a>,
) -> impl Iterator<Item = AuraInput> + 'a {
    auras
        .enumerate()
        .take_while(|(i, a)| usize::from(a.slot) == *i && a.spell_id != 0)
        .map(|(_, a)| a)
        .filter(move |a| shown_in_aura_ui(ctx, a.spell_id, a.flags, 0))
        .map(|a| AuraInput {
            spell_id: a.spell_id,
            stacks: 1,
            flags: a.flags,
            caster: 0,
            duration_ms: 0,
            expires_at: 0.0,
        })
}

/// Aura type 295, unnamed and on no 12340 `Spell.dbc` row: the aura-effect mask's byte 36, bit
/// `0x80` (`unit+0xf20`, built by `0x727e70`), that `UnitAura`'s unit gate tests (`0x6147f3`).
pub const AURA_TYPE_HIDES_AURAS: u32 = 295;

/// `AttributesEx & 0x4` (vmangos `SpellDefines.h:834`), the cancel gate's DBC arm.
const SPELL_ATTR_EX_IS_CHANNELED: u32 = 0x4;

/// `GetPlayerBuff`'s second return, cache record `+0xc`, set by the buff record's build when
/// `DurationIndex` names an infinite `SpellDuration.dbc` row, base < 0 and per level <= 0, or no
/// row; or when the aura is not cancelable and an effect is an area aura, `0x23`, `0x77`, `0x80` or
/// `0x81`. `BuffFrame.lua:124` then shows no countdown. Deviation: on a catalog miss the reference
/// keeps the record's stale value; this answers from the joined expiry, because a stale value is no
/// mechanism to reproduce.
fn until_cancelled(
    display: Option<&benilla_formats::SpellDisplay>,
    duration_row: Option<&benilla_formats::SpellDuration>,
    cancelable: bool,
    expiration_time: f64,
) -> bool {
    let Some(d) = display else {
        return expiration_time == 0.0;
    };
    let permanent = match duration_row {
        Some(row) => row.base_ms < 0 && row.per_level_ms <= 0,
        // A negative, out-of-range or empty `DurationIndex`: all three reach.
        None => true,
    };
    permanent
        || (!cancelable
            && d.effects
                .iter()
                .any(|e| matches!(e, 0x23 | 0x77 | 0x80 | 0x81)))
}

/// The filter of every aura display, the player's bar and other units' rows alike, as the display
/// index rebuild admits a slot (`0x72c510`): an id with no `Spell.dbc` row is never indexed
/// (`0x72c73d`-`0x72c75f`), so a server-only spell takes no `UnitAura` index; then the aura-show
/// check (`0x53d580`) on the aura's self-cast flag (`0x08`) and caster: the spell's own legs, a
/// caster-only aura cast by the player or its pet, and the aura vision bit (`0x4f72e0`). With no
/// catalog at all every aura stays listed.
pub fn shown_in_aura_ui(ctx: ListCtx, spell_id: u32, flags: u8, caster: u64) -> bool {
    let Some(catalog) = ctx.catalog else {
        return true;
    };
    let Some(d) = catalog.get(spell_id) else {
        return false;
    };
    let viewer = ctx.viewer;
    d.shows_aura(flags & AURA_UPDATE_FLAG_SELF_CAST != 0)
        && (!d.only_visible_to_caster()
            || (caster != 0 && (caster == viewer.player || caster == viewer.pet)))
        && (d.required_aura_vision == 0
            || u32::from(viewer.vision) & 1u32.wrapping_shl(d.required_aura_vision - 1) != 0)
}

/// What a walk reads off the book: the player's known spells, the dispel types and the summoned
/// creatures the book update registered, and its pet's guid and spells.
pub struct AuraBook<'a> {
    pub known: Option<&'a std::collections::BTreeSet<u32>>,
    pub dispel_types: &'a [i32],
    pub summon_entries: &'a [u32],
    pub steal_mask: u32,
    pub pet: u64,
    pub pet_spells: &'a [benilla_protocol::messages::PetActionEntry],
}

/// The aura vision bits a spell's aura answers to (`0x7fe3e0`): its required vision's bit, a
/// 32-bit shift as the display filter's (`0x7fe3f8`), `0x20` for a stealth-detect effect (aura
/// 17), `0x40` for an invisibility-detect one (aura 19) of misc value 0 or 10.
pub fn vision_mask(d: &SpellDisplay) -> u32 {
    let mut mask = match d.required_aura_vision {
        0 => 0,
        v => 1u32.wrapping_shl(v - 1),
    };
    for e in 0..3 {
        match d.effect_apply_aura[e] {
            17 => mask |= 0x20,
            19 if matches!(d.effect_misc_value[e], 0 | 10) => mask |= 0x40,
            _ => {}
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vision bits an aura answers to (`0x7fe3e0`): the required vision's bit, then the
    /// stealth-detect effect's `0x20` and an invisibility-detect effect's `0x40` for misc 0 or 10.
    #[test]
    fn the_vision_mask_reads_the_required_vision_and_the_detect_effects() {
        use benilla_formats::SpellDisplay;
        let spell = |vision, auras: [u32; 3], misc: [i32; 3]| SpellDisplay {
            required_aura_vision: vision,
            effect_apply_aura: auras,
            effect_misc_value: misc,
            ..Default::default()
        };
        assert_eq!(vision_mask(&spell(0, [0; 3], [0; 3])), 0);
        assert_eq!(vision_mask(&spell(3, [0; 3], [0; 3])), 0b100);
        assert_eq!(vision_mask(&spell(0, [0, 17, 0], [0; 3])), 0x20);
        assert_eq!(vision_mask(&spell(0, [0, 0, 19], [0, 0, 10])), 0x40);
        assert_eq!(
            vision_mask(&spell(1, [19, 0, 0], [3, 0, 0])),
            0b1,
            "misc 3 is no detect"
        );
    }

    /// The two clauses.
    #[test]
    fn until_cancelled_follows_the_duration_row_and_the_area_aura_override() {
        use benilla_formats::{SpellDisplay, SpellDuration};

        let row = |base_ms: i32, per_level_ms: i32| SpellDuration {
            base_ms,
            per_level_ms,
            max_ms: base_ms,
        };
        // Real `SpellDuration.dbc` rows: 21 `{-1, 0}` permanent, 30 `{1_800_000, 0}` 30 minutes,
        // 427 `{-600_000, 60_000}`, whose negative base alone is not permanence.
        let permanent_row = row(-1, 0);
        let timed_row = row(1_800_000, 0);
        let scaling_row = row(-600_000, 60_000);

        let spell = |effects: [u32; 3]| SpellDisplay {
            effects,
            ..SpellDisplay::default()
        };
        let ordinary = spell([6, 0, 0]);
        // 0x23 is `SPELL_EFFECT_APPLY_AREA_AURA_PARTY`, one of the four in the override set.
        let area = spell([0x23, 0, 0]);

        // Clause 1: the duration row decides, cancelable or not.
        assert!(!until_cancelled(
            Some(&ordinary),
            Some(&timed_row),
            true,
            0.0
        ));
        assert!(!until_cancelled(
            Some(&ordinary),
            Some(&timed_row),
            false,
            0.0
        ));
        assert!(until_cancelled(
            Some(&ordinary),
            Some(&permanent_row),
            true,
            0.0
        ));
        assert!(
            !until_cancelled(Some(&ordinary), Some(&scaling_row), true, 0.0),
            "a negative base with a positive per-level term is a SCALING duration, not permanence"
        );
        // No row: permanent.
        assert!(until_cancelled(Some(&ordinary), None, true, 0.0));

        // Clause 2: the area-aura override applies only to a non-cancelable aura.
        assert!(until_cancelled(Some(&area), Some(&timed_row), false, 0.0));
        assert!(
            !until_cancelled(Some(&area), Some(&timed_row), true, 0.0),
            "a CANCELABLE aura skips the effect scan entirely"
        );

        // A catalog miss answers from the joined expiry.
        assert!(until_cancelled(None, None, false, 0.0));
        assert!(!until_cancelled(None, None, false, 1234.0));
    }
}
