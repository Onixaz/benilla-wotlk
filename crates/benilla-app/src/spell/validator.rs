//! The requirement validator: the press-time gates the cast attempt runs between the target bind
//! and the commit, plus the range compare, the range check, that the unit-target check runs before
//! it. Pure predicates answering the reference's reason codes, called by [`super::cast_send`]'s
//! ladder in its order. Only the cast attempt reaches, never the greying walk.

use super::SpellModifiers;
use crate::creature_anim::move_flags::MoveFlags;
use benilla_formats::{RangeUnit, SpellDisplay, SpellRange};

/// The range refusals the unit-target check emits: "Out of range." and "Target too close".
pub(super) const ERR_OUT_OF_RANGE: u8 = 0x59;
pub(super) const ERR_TOO_CLOSE: u8 = 0x76;

/// The range refusal, before the target resolve and the cast send, so an out-of-range press never
/// runs the commit tail (the ranged sheath snap included): squared 3D distance against
/// [`benilla_formats::min_max_range`], beyond max² out of range, inside a nonzero min² too close.
/// `target` is the bound unit, the target the range check hands the range lookup: its reach pads a
/// ranged row and its motion, with the caster's, earns the moving bonus. The function looks the
/// auto-attack target up only when that target is no unit, which a bound unit never is, so none is
/// passed. No range row or no distance passes; the server judges.
pub(super) fn cast_range_refusal(
    spell: &SpellDisplay,
    row: Option<&SpellRange>,
    caster: RangeUnit,
    target: Option<RangeUnit>,
    dist_sq: Option<f32>,
    mods: &SpellModifiers,
) -> Option<u8> {
    let targets = benilla_formats::RangeTargets {
        target,
        attack_target: None,
    };
    let (min, max) = mods.min_max_range(spell, row, caster, targets)?;
    let d2 = dist_sq?;
    if d2 > max * max {
        return Some(ERR_OUT_OF_RANGE);
    }
    if min > 0.0 && d2 < min * min {
        return Some(ERR_TOO_CLOSE);
    }
    None
}

/// `PreventionType` (`Spell.dbc` column 165): 1 silence, 2 pacify, 0 neither.
const PREVENTION_SILENCE: u32 = 1;
const PREVENTION_PACIFY: u32 = 2;

/// The crowd-control leg (`0x739650`), above its mounted block, so a stunned mounted caster is
/// told about the stun. Six arms in the reference's order, first match wins:
///
/// | # | arm | gate | attribute skips | reason |
/// |---|---|---|---|---|
/// | 1 | CHARMED | `UNIT_FIELD_CHARMEDBY != 0` and not us (`0x739ae2`) | — | `0x14` |
/// | 2 | STUNNED | `UNIT_FIELD_FLAGS & 0x40000` (`0x739b39`) | `Ex5 & 0x8` (`0x739b45`) or `Ex7 & 0x100000` (`0x739b4b`) | `0x64` |
/// | 3 | SILENCED | `UNIT_FIELD_FLAGS & 0x2000` and `PreventionType == 1` (`0x739bba`) | — | `0x60` |
/// | 4 | PACIFIED | `UNIT_FIELD_FLAGS & 0x20000` and `PreventionType == 2` (`0x739c31`) | — | `0x5a` |
/// | 5 | FLEEING | `UNIT_FIELD_FLAGS & 0x800000` (`0x739c9c`) | `Ex5 & 0x20000` (`0x739ca4`) or `Ex7 & 0x100000` (`0x739ca9`) | `0x1e` |
/// | 6 | CONFUSED | `UNIT_FIELD_FLAGS & 0x400000` (`0x739d15`) | `Ex5 & 0x40000` (`0x739d1d`) or `Ex7 & 0x100000` (`0x739d26`) | `0x16` |
///
/// A dead caster skips all six. Only the cast attempt calls this, so stun, silence and pacify
/// refuse on the press without greying a button.
///
/// Each arm scans the caster's auras (`0x804430`) for auras of its own types (charm `{6, 177, 2}`
/// `0x8046c0`, stun `{12}` `0x804590`, silence `{27, 12, 60}` `0x8045c0`, pacify `{25, 12, 60}`
/// `0x804610`, fear `{7}` `0x804660`, confuse `{5}` `0x804690`) and asks
/// [`benilla_formats::grants_immunity`] of each: a hit lifts the refusal; a named blocking
/// mechanic turns the reason into `0x8d`.
pub(crate) fn cast_cc_refusal(
    unit_flags: u32,
    health: Option<u32>,
    charmed_by_other: bool,
    spell: Option<&SpellDisplay>,
    exempt: &mut impl FnMut(&[u32]) -> benilla_formats::CcExemption,
) -> Option<(u8, Option<u32>)> {
    use crate::player::UNIT_FLAG_STUNNED;
    /// `UNIT_FIELD_FLAGS` bits 13, 17, 22 and 23 (`0x739bba`, `0x739c31`, `0x739d15`, `0x739c9c`).
    const UNIT_FLAG_SILENCED: u32 = 0x0000_2000;
    const UNIT_FLAG_PACIFIED: u32 = 0x0002_0000;
    const UNIT_FLAG_CONFUSED: u32 = 0x0040_0000;
    const UNIT_FLAG_FLEEING: u32 = 0x0080_0000;
    /// `AttributesEx5` skips on stun (`0x739b45`), fear (`0x739ca4`) and confuse (`0x739d1d`).
    const ATTR_EX5_USABLE_WHILE_STUNNED: u32 = 0x0000_0008;
    const ATTR_EX5_USABLE_WHILE_FEARED: u32 = 0x0002_0000;
    const ATTR_EX5_USABLE_WHILE_CONFUSED: u32 = 0x0004_0000;
    /// `AttributesEx7` skip shared by stun (`0x739b4b`), fear (`0x739ca9`) and confuse (`0x739d26`).
    const ATTR_EX7_USABLE_WHILE_CC: u32 = 0x0010_0000;

    // A dead caster skips the leg; an earlier rung refuses a corpse.
    if health == Some(0) {
        return None;
    }
    let prevention = spell.map_or(0, |d| d.prevention_type);
    let ex5 = spell.map_or(0, |d| d.attributes_ex5);
    let ex7 = spell.map_or(0, |d| d.attributes_ex7);
    let skip_cc = ex7 & ATTR_EX7_USABLE_WHILE_CC != 0;
    // An exempt scan skips the arm; otherwise `0x8d` when it named a mechanic, else the arm's own
    // reason.
    let mut arm = |name: &str, aura_types: &[u32], own_reason: u8| -> Option<(u8, Option<u32>)> {
        let scan = exempt(aura_types);
        if scan.exempt {
            return None;
        }
        bevy::log::debug!(
            "spell: crowd-control refusal arm={name} flags={unit_flags:#010x} mechanic={} blocking={:?}",
            scan.mechanic,
            scan.blocking
        );
        Some(if scan.mechanic != 0 {
            // The mechanic is the message's `%s`, the one local refusal with an argument word.
            (REASON_PREVENTED_BY_MECHANIC, Some(scan.mechanic))
        } else {
            (own_reason, None)
        })
    };

    if charmed_by_other {
        if let Some(r) = arm("charm", &[6, 177, 2], 0x14) {
            return Some(r);
        }
    }
    if unit_flags & UNIT_FLAG_STUNNED != 0 && !skip_cc && ex5 & ATTR_EX5_USABLE_WHILE_STUNNED == 0 {
        if let Some(r) = arm("stun", &[12], 0x64) {
            return Some(r);
        }
    }
    if unit_flags & UNIT_FLAG_SILENCED != 0 && prevention == PREVENTION_SILENCE {
        if let Some(r) = arm("silence", &[27, 12, 60], 0x60) {
            return Some(r);
        }
    }
    if unit_flags & UNIT_FLAG_PACIFIED != 0 && prevention == PREVENTION_PACIFY {
        if let Some(r) = arm("pacify", &[25, 12, 60], 0x5a) {
            return Some(r);
        }
    }
    if unit_flags & UNIT_FLAG_FLEEING != 0 && !skip_cc && ex5 & ATTR_EX5_USABLE_WHILE_FEARED == 0 {
        if let Some(r) = arm("fear", &[7], 0x1e) {
            return Some(r);
        }
    }
    if unit_flags & UNIT_FLAG_CONFUSED != 0 && !skip_cc && ex5 & ATTR_EX5_USABLE_WHILE_CONFUSED == 0
    {
        if let Some(r) = arm("confuse", &[5], 0x16) {
            return Some(r);
        }
    }
    None
}

/// `0x739650`'s caster aura legs (`0x73a169`-`0x73a2a1`): the only-out-of-combat attribute under
/// the caster's combat flag (wire reason 1, `0x73a185`), then the caster's required and excluded
/// aura states and aura spells (wire reason `0x16`), each waived by the caster's aura 262
/// (`0x72aaf0`).
pub(super) fn cast_aura_refusal(
    spell: &SpellDisplay,
    spells: &crate::ui_action::Spells,
    caster: &benilla_protocol::ObjectFields,
    caster_auras: Option<&crate::unit_auras::UnitAuras>,
    mut waived: impl FnMut() -> bool,
) -> Option<u8> {
    if spell.attributes & benilla_formats::ATTR_NOT_IN_COMBAT != 0
        && caster.unit_flags() & crate::player::UNIT_FLAG_IN_COMBAT != 0
        && !waived()
    {
        return Some(benilla_protocol::messages::wotlk_cast_fail_shared(1));
    }
    let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x16);
    let state = caster.unit_aura_state();
    if spell.caster_aura_state != 0
        && !super::usable::holds_aura_state(state, spell.caster_aura_state)
        && !waived()
    {
        return Some(reason);
    }
    if spell.exclude_caster_aura_state != 0
        && super::usable::holds_aura_state(state, spell.exclude_caster_aura_state)
        && !waived()
    {
        return Some(reason);
    }
    if !super::usable::caster_aura_spells_met(spell, spells, caster_auras, &mut waived) {
        return Some(reason);
    }
    None
}

/// `0x803500`: the send's bound-target check. The units are the cast's object target and, when
/// any implicit target A or B is 1 (`0x80ae35`'s flag), the caster, which the target-leg loop
/// skips (`0x80357a`). A unit dropped by a target aura state (waived by the caster's aura 262,
/// `0x8035ab`, `0x8035d7`) or a target aura spell (no waiver, `0x8035e7`, `0x8035fa`) leaves no
/// valid unit, wire reason 0x6f; AttributesEx 0x100 (`0x80362a`) needs a bound unit out of
/// combat, wire reason 0x6e.
pub(super) fn cast_target_refusal(
    spell: &SpellDisplay,
    spells: &crate::ui_action::Spells,
    target_bound: bool,
    target: Option<(
        &crate::net::ObjectStore,
        Option<&crate::unit_auras::UnitAuras>,
    )>,
    caster: Option<(
        &crate::net::ObjectStore,
        Option<&crate::unit_auras::UnitAuras>,
    )>,
    mut waived: impl FnMut() -> bool,
) -> Option<u8> {
    // `0x80ae35`: the caster joins the list when any implicit target is 1 (the unit itself).
    let cast_self = spell
        .effect_implicit_target_a
        .iter()
        .chain(spell.effect_implicit_target_b.iter())
        .any(|&t| t == 1);
    let count = usize::from(target_bound) + usize::from(cast_self);
    if count == 0 {
        return None; // `0x80350c`: no bound unit passes.
    }
    let target_id = spells.for_difficulty(spell.target_aura_spell);
    let exclude_target_id = spells.for_difficulty(spell.exclude_target_aura_spell);
    if spell.target_aura_state != 0
        || spell.exclude_target_aura_state != 0
        || target_id != 0
        || exclude_target_id != 0
    {
        let mut valid = 0usize;
        if let Some((store, auras)) = target.filter(|(s, _)| target_bound && s.0.is_unit()) {
            let state = store.0.unit_aura_state();
            let mut ok = true;
            if spell.target_aura_state != 0
                && !super::usable::holds_aura_state(state, spell.target_aura_state)
                && !waived()
            {
                ok = false;
            }
            if ok
                && spell.exclude_target_aura_state != 0
                && super::usable::holds_aura_state(state, spell.exclude_target_aura_state)
                && !waived()
            {
                ok = false;
            }
            if ok && target_id != 0 && !auras.is_some_and(|t| super::usable::has_aura(t, target_id))
            {
                ok = false;
            }
            if ok
                && exclude_target_id != 0
                && auras.is_some_and(|t| super::usable::has_aura(t, exclude_target_id))
            {
                ok = false;
            }
            if ok {
                valid += 1;
            }
        }
        if valid == 0 {
            return Some(benilla_protocol::messages::wotlk_cast_fail_shared(0x6f));
        }
    }
    if spell.attributes_ex & 0x100 != 0 {
        let out_of_combat = |unit: Option<(
            &crate::net::ObjectStore,
            Option<&crate::unit_auras::UnitAuras>,
        )>| {
            unit.is_some_and(|(store, _)| {
                store.0.is_unit() && store.0.unit_flags() & crate::player::UNIT_FLAG_IN_COMBAT == 0
            })
        };
        let mut valid = 0usize;
        if target_bound && out_of_combat(target) {
            valid += 1;
        }
        if cast_self && out_of_combat(caster) {
            valid += 1;
        }
        if valid == 0 {
            return Some(benilla_protocol::messages::wotlk_cast_fail_shared(0x6e));
        }
    }
    None
}

/// `SPELL_FAILED_NOT_IN_ARENA` and `_ONLY_IN_ARENA` in 3.3.5a's numbering (`0x7396bb`, `0x7396e9`).
const REASON_NOT_IN_ARENA: u8 = 0x97;
const REASON_ONLY_IN_ARENA: u8 = 0xa8;

/// The cast attempt's arena legs (`0x739650`), its first: on an arena map a spell refuses unless
/// `AttributesEx4 & 0x20000` waives it when its cooldown or category cooldown passes 15 minutes,
/// compared signed, or `AttributesEx4 & 0x10000` bars it (`0x719980`); off one, a spell with
/// `AttributesEx6 & 0x2` refuses. Both read the current map, not the caster.
pub(crate) fn cast_arena_refusal(spell: &SpellDisplay, in_arena: bool) -> Option<u8> {
    const COOLDOWN_CAP_MS: i32 = 900_000;
    let wire = if in_arena {
        let ex4 = spell.attributes_ex4;
        let long = spell.recovery_ms as i32 > COOLDOWN_CAP_MS
            || spell.category_recovery_ms as i32 > COOLDOWN_CAP_MS;
        (ex4 & 0x2_0000 == 0 && (long || ex4 & 0x1_0000 != 0)).then_some(REASON_NOT_IN_ARENA)
    } else {
        (spell.attributes_ex6 & 0x2 != 0).then_some(REASON_ONLY_IN_ARENA)
    };
    wire.map(benilla_protocol::messages::wotlk_cast_fail_shared)
}

/// `SPELL_FAILED_PREVENTED_BY_MECHANIC`, "Can't do that while %s" with the blocking aura's
/// `SpellMechanic.dbc` name.
const REASON_PREVENTED_BY_MECHANIC: u8 = 0x8d;

/// `SPELL_FAILED_NOT_HERE`, `_NO_MOUNTS_ALLOWED`, `_ONLY_INDOORS` and `_ONLY_OUTDOORS` in 3.3.5a's numbering, as the place legs pass them to the spell-failure display (`0x73a42c`).
const REASON_NOT_HERE: u8 = 60;
const REASON_NO_MOUNTS_ALLOWED: u8 = 83;
const REASON_ONLY_INDOORS: u8 = 90;
const REASON_ONLY_OUTDOORS: u8 = 93;

/// The cast attempt's place legs (`0x739650`, after the area leg): an indoors-only spell refuses
/// outdoors (`ONLY_INDOORS`), an outdoors-only one indoors (`NO_MOUNTS_ALLOWED` for a spell that
/// applies `SPELL_AURA_MOUNTED`, else `ONLY_OUTDOORS`), then a flyable-zone spell outside a
/// flyable zone (`NOT_HERE`).
pub(crate) fn cast_place_refusal(
    spell: &SpellDisplay,
    place: crate::spell::usable::UsablePlace,
) -> Option<u8> {
    place_refusal_wire(spell, place).map(benilla_protocol::messages::wotlk_cast_fail_shared)
}

/// [`cast_place_refusal`] in 3.3.5a's numbering.
fn place_refusal_wire(
    spell: &SpellDisplay,
    place: crate::spell::usable::UsablePlace,
) -> Option<u8> {
    use crate::spell::usable::{ATTR_EX4_ONLY_FLYABLE_ZONE, ATTR_INDOORS_ONLY, ATTR_OUTDOORS_ONLY};
    if place.outdoors {
        if spell.attributes & ATTR_INDOORS_ONLY != 0 {
            return Some(REASON_ONLY_INDOORS);
        }
    } else if spell.attributes & ATTR_OUTDOORS_ONLY != 0 {
        let mount = spell
            .effect_apply_aura
            .contains(&benilla_formats::SPELL_AURA_MOUNTED);
        return Some(if mount {
            REASON_NO_MOUNTS_ALLOWED
        } else {
            REASON_ONLY_OUTDOORS
        });
    }
    if spell.attributes_ex4 & ATTR_EX4_ONLY_FLYABLE_ZONE != 0 && !place.flyable_zone {
        return Some(REASON_NOT_HERE);
    }
    None
}

/// The mounted block of the inhibit check (`0x739e8f`): a live `UNIT_FIELD_MOUNTDISPLAYID` meets it
/// unless Attributes bit 24 (`0x01000000`, `SPELL_ATTR_ALLOW_WHILE_MOUNTED`) is set; a spell with
/// no record has no exemption. A caster [`can_auto_dismount`] refuses is told `0x39` "You are
/// mounted", any other dismounts at the send (the pending send, `0x80af40`). The mount-required
/// gate (`0x53`) is not built.
pub(crate) fn cast_mounted_refusal(mounted: bool, spell: Option<&SpellDisplay>) -> bool {
    mounted && spell.is_none_or(|d| d.attributes & 0x0100_0000 == 0)
}

/// The auto-dismount check (`0x71b0c0`) for the active player: never on a taxi
/// (`UNIT_FLAG_TAXI_FLIGHT`), only with `autoDismount` on, and in flight only with
/// `autoDismountFlying` on too.
pub(crate) fn can_auto_dismount(
    unit_flags: u32,
    move_flags: MoveFlags,
    auto_dismount: bool,
    auto_dismount_flying: bool,
) -> bool {
    unit_flags & crate::player::UNIT_FLAG_TAXI_FLIGHT == 0
        && auto_dismount
        && (!move_flags.intersects(crate::creature_anim::move_flags::FLYING)
            || auto_dismount_flying)
}

/// The auto-unshift check (`0x71b130`) for the active player: never on a taxi, only with
/// `autoUnshift` on, in flight only with `autoDismountFlying` on too, and not in a form flagged
/// `0x100`.
pub(crate) fn can_auto_unshift(
    unit_flags: u32,
    move_flags: MoveFlags,
    auto_unshift: bool,
    auto_dismount_flying: bool,
    form_flags: u32,
) -> bool {
    unit_flags & crate::player::UNIT_FLAG_TAXI_FLIGHT == 0
        && auto_unshift
        && (!move_flags.intersects(crate::creature_anim::move_flags::FLYING)
            || auto_dismount_flying)
        && form_flags & 0x100 == 0
}

/// Whether a form counts as shapeshifted (`0x721ca0`): any but a stance, flag `0x1`.
pub(crate) fn is_shapeshifted(form: u8, form_flags: u32) -> bool {
    form != 0 && form_flags & 0x1 == 0
}

/// Whether a use or an NPC click must leave this form first: shapeshifted, without flag `0x8`.
pub(crate) fn form_blocks_interact(form: u8, form_flags: u32) -> bool {
    is_shapeshifted(form, form_flags) && form_flags & 0x8 == 0
}

/// The attack gates' mounted leg (`0x729a70`, `0x72bdb0`), by who is attacking. The client flag
/// `0x10000000` is not kept: it spans a dismount's server round trip, which benilla has no local
/// teardown to shorten.
#[derive(Clone, Copy)]
pub(crate) enum MountedGate {
    /// The active player: the auto-dismount check (`0x71b0c0`) decides.
    Player {
        move_flags: MoveFlags,
        auto_dismount: super::cast_target::AutoDismount,
    },
    /// Any other unit never auto-dismounts; a creature with type flag `0x800` fights mounted.
    Creature { type_flags: u32 },
}

impl MountedGate {
    pub(crate) fn player(
        move_flags: MoveFlags,
        auto_dismount: Option<&super::cast_target::AutoDismount>,
    ) -> Self {
        Self::Player {
            move_flags,
            auto_dismount: auto_dismount.copied().unwrap_or_default(),
        }
    }

    /// A non-player actor, its type flags read from the creature record (`0x715f70`).
    pub(crate) fn creature(
        store: &crate::net::ObjectStore,
        names: Option<&crate::names::NameCache>,
    ) -> Self {
        Self::Creature {
            type_flags: store
                .0
                .object_entry()
                .and_then(|e| names?.creature_record(e))
                .map_or(0, |r| r.type_flags),
        }
    }

    /// Whether `own`, this actor's descriptor, is refused for being mounted.
    pub(crate) fn refuses(self, own: &crate::net::ObjectStore) -> bool {
        own.0.unit_mount_display_id() > 0
            && match self {
                Self::Player {
                    move_flags,
                    auto_dismount,
                } => !can_auto_dismount(
                    own.0.unit_flags(),
                    move_flags,
                    auto_dismount.ground,
                    auto_dismount.flying,
                ),
                Self::Creature { type_flags } => {
                    type_flags & crate::names::type_flags::MOUNTED_COMBAT == 0
                }
            }
    }
}

/// The interrupt-flag water pair: `0x80` cancels an aura on entering water, `0x100` on leaving it
/// (vmangos `AURA_INTERRUPT_UNDER_WATER_CANCELS` / `AURA_INTERRUPT_ABOVE_WATER_CANCELS`). The
/// validator refuses a cast whose aura could not survive the caster's current side.
const INTERRUPT_UNDER_WATER: u32 = 0x80;
const INTERRUPT_ABOVE_WATER: u32 = 0x100;

/// `AttributesEx & (IS_CHANNELED 0x4 | IS_SELF_CHANNELED 0x40)`, the gate on arm B: only a
/// channeled spell has its channel column read, which keeps Summon Baby Shark 25849
/// (`Channel 0x100`, `AttributesEx 0`) out.
const ATTR_EX_CHANNELED: u32 = 0x44;

/// `SPELL_FAILED_ONLY_ABOVEWATER`, "Cannot use while swimming".
pub(super) const ERR_ONLY_ABOVEWATER: u8 = 0x50;
/// `SPELL_FAILED_ONLY_UNDERWATER`, "Can only use while swimming".
pub(super) const ERR_ONLY_UNDERWATER: u8 = 0x58;

/// The water refusal, the reference's environment block: after the mounted, posture and day/night
/// legs, before the moving gate, so a druid on land is refused before the form gate runs. Each face
/// reads its bit in two columns, `AuraInterruptFlags` (arm A) and `ChannelInterruptFlags` (arm B):
///
/// | reason | bit |
/// |---|---|
/// | [`ERR_ONLY_UNDERWATER`] `0x58` | `0x100` |
/// | [`ERR_ONLY_ABOVEWATER`] `0x50` | `0x80` |
///
/// Swimming is `[[caster+0xd8]+0x44] & 0x200000`, the movement word the moving gate reads. Arm B
/// matters: Fishing ranks 2-4 (7731/7732/18248) carry the bit only in `ChannelInterruptFlags
/// 0x3cac`. No exemption skips this block. It must be local: vmangos gates water only for
/// `SPELL_AURA_MOUNTED` (`Spell.cpp:6379`) and grants Aquatic Form on dry land. An uncataloged
/// spell passes.
pub(super) fn cast_water_refusal(
    move_flags_word: MoveFlags,
    spell: Option<&SpellDisplay>,
) -> Option<u8> {
    let d = spell?;
    let swimming = move_flags_word.intersects(crate::creature_anim::move_flags::SWIMMING);
    // Arm A always; arm B only for a channeled spell.
    let requires = |bit: u32| {
        d.aura_interrupt_flags & bit != 0
            || (d.attributes_ex & ATTR_EX_CHANNELED != 0 && d.channel_interrupt_flags & bit != 0)
    };
    if !swimming && requires(INTERRUPT_ABOVE_WATER) {
        return Some(ERR_ONLY_UNDERWATER);
    }
    if swimming && requires(INTERRUPT_UNDER_WATER) {
        return Some(ERR_ONLY_ABOVEWATER);
    }
    None
}

/// The MOVING|TURNING interrupt bits, tested on both `AuraInterruptFlags` (+0x58) and
/// `ChannelInterruptFlags` (+0x5c).
const AURA_INTERRUPT_MOVING_TURNING: u32 = 0x18;

/// The moving refusal, the reference's moving block, the only local emitter of `0x2e` "Can't do
/// that while moving": no packet, no cast bar, no GCD. vmangos accepts the cast (its moving reject
/// covers only autorepeat and sit-still spells, `Spell.cpp:5437`) and then interrupts it. It
/// refuses when all hold:
///
/// - `InterruptFlags & 0x1`;
/// - the wire `MovementFlags` (`[unit+0xd8]+0x44`) carry any of `0x100f`, forward, backward,
///   strafe or FALLING; turning, pitch and FALLING_FAR are outside it, with no falling exemption;
/// - the spell is not auto-repeat (`AttributesEx2 & 0x20`);
/// - a nonzero resolved cast time, or the [`AURA_INTERRUPT_MOVING_TURNING`] bits in either
///   interrupt column, which refuses a zero-cast-time channel.
///
/// An uncataloged spell passes. It sits after the mounted block and before the shapeshift-form leg.
pub(super) fn cast_moving_refusal(
    move_flags_word: MoveFlags,
    cast_time_ms: u32,
    spell: Option<&SpellDisplay>,
) -> bool {
    use crate::creature_anim::move_flags;
    // `0x200f`: ANY_MOVE (0xf) | FALLING (0x2000), the wire layout.
    const MOVING_MASK: MoveFlags = move_flags::ANY_MOVE.union(move_flags::FALLING);
    let Some(d) = spell else { return false };
    d.interrupt_flags & crate::spell::SPELL_INTERRUPT_MOVEMENT != 0
        && move_flags_word.intersects(MOVING_MASK)
        && !d.auto_repeat()
        && (cast_time_ms != 0
            || d.aura_interrupt_flags & AURA_INTERRUPT_MOVING_TURNING != 0
            || d.channel_interrupt_flags & AURA_INTERRUPT_MOVING_TURNING != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arena legs: a long cooldown or the bar refuses in an arena unless waived, the arena-only
    /// bit refuses out of one.
    #[test]
    fn the_arena_legs_refuse_by_the_map_and_the_attributes() {
        use benilla_protocol::messages::wotlk_cast_fail_shared as shared;
        let spell = |ex4, ex6, recovery_ms| SpellDisplay {
            attributes_ex4: ex4,
            attributes_ex6: ex6,
            recovery_ms,
            ..Default::default()
        };
        assert_eq!(cast_arena_refusal(&spell(0, 0, 0), true), None);
        assert_eq!(
            cast_arena_refusal(&spell(0, 0, 900_001), true),
            Some(shared(REASON_NOT_IN_ARENA))
        );
        assert_eq!(cast_arena_refusal(&spell(0, 0, 900_000), true), None);
        assert_eq!(
            cast_arena_refusal(&spell(0x1_0000, 0, 0), true),
            Some(shared(REASON_NOT_IN_ARENA))
        );
        assert_eq!(cast_arena_refusal(&spell(0x3_0000, 0, 900_001), true), None);
        assert_eq!(
            cast_arena_refusal(&spell(0, 0x2, 0), false),
            Some(shared(REASON_ONLY_IN_ARENA))
        );
        assert_eq!(cast_arena_refusal(&spell(0, 0x2, 0), true), None);
    }

    /// The place legs' reasons on Brown Horse's and Golden Gryphon's attributes (458, 32235).
    #[test]
    fn cast_place_refusal_names_the_mount_and_the_flyable_zone() {
        use crate::spell::usable::UsablePlace;
        // The shared reason the failure display keys each line on: a flying mount in a no-fly zone reads "You can't do that here", not a cooldown line (`0x73a42c` passes 3.3.5a's `0x3c`).
        let key = |name: &str| {
            crate::ui_action::cast_fail::CAST_FAIL_KEYS
                .iter()
                .position(|k| *k == name)
                .expect("a shared key") as u8
        };
        let mount = |attributes_ex4| SpellDisplay {
            attributes: 0x1015_8110,
            attributes_ex4,
            effect_apply_aura: [benilla_formats::SPELL_AURA_MOUNTED, 0, 0],
            ..Default::default()
        };
        let (horse, gryphon) = (mount(0), mount(0x0400_0000));
        let at = |outdoors, flyable_zone| UsablePlace {
            outdoors,
            flyable_zone,
        };
        assert_eq!(cast_place_refusal(&gryphon, at(true, true)), None);
        assert_eq!(cast_place_refusal(&horse, at(true, false)), None);
        assert_eq!(
            cast_place_refusal(&gryphon, at(true, false)),
            Some(key("SPELL_FAILED_NOT_HERE"))
        );
        // Indoors the mount reason comes first, even outside a flyable zone.
        assert_eq!(
            cast_place_refusal(&gryphon, at(false, false)),
            Some(key("SPELL_FAILED_NO_MOUNTS_ALLOWED"))
        );
        let outdoors_only = SpellDisplay {
            attributes: 0x8000,
            ..Default::default()
        };
        assert_eq!(
            cast_place_refusal(&outdoors_only, at(false, true)),
            Some(key("SPELL_FAILED_ONLY_OUTDOORS"))
        );
        let indoors_only = SpellDisplay {
            attributes: 0x4000,
            ..Default::default()
        };
        assert_eq!(
            cast_place_refusal(&indoors_only, at(true, true)),
            Some(key("SPELL_FAILED_ONLY_INDOORS"))
        );
        assert_eq!(cast_place_refusal(&indoors_only, at(false, true)), None);
    }

    #[test]
    fn auto_unshift_follows_its_cvar_the_taxi_flight_and_the_form() {
        use crate::creature_anim::move_flags::FLYING;
        let taxi = crate::player::UNIT_FLAG_TAXI_FLIGHT;
        assert!(can_auto_unshift(0, MoveFlags::empty(), true, false, 0));
        assert!(
            !can_auto_unshift(0, MoveFlags::empty(), false, false, 0),
            "the CVar"
        );
        assert!(
            !can_auto_unshift(taxi, MoveFlags::empty(), true, true, 0),
            "on a taxi"
        );
        assert!(!can_auto_unshift(0, FLYING, true, false, 0), "airborne");
        assert!(can_auto_unshift(0, FLYING, true, true, 0));
        assert!(
            !can_auto_unshift(0, MoveFlags::empty(), true, false, 0x100),
            "form flag"
        );
    }

    #[test]
    fn a_stance_is_not_shapeshifted_and_flag_8_keeps_interact() {
        assert!(!is_shapeshifted(0, 0));
        assert!(!is_shapeshifted(17, 0x1));
        assert!(is_shapeshifted(1, 0));
        assert!(form_blocks_interact(1, 0));
        assert!(!form_blocks_interact(1, 0x8));
        assert!(!form_blocks_interact(17, 0x1));
    }

    /// A creature never auto-dismounts, and only type flag `0x800` lets it fight mounted.
    #[test]
    fn the_mounted_gate_exempts_only_a_creature_that_fights_mounted() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let own = crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            FIELD_UNIT_MOUNTDISPLAYID,
            1147,
        )]));
        assert!(MountedGate::Creature { type_flags: 0 }.refuses(&own));
        assert!(!MountedGate::Creature { type_flags: 0x800 }.refuses(&own));
        assert!(
            !MountedGate::player(MoveFlags::empty(), None).refuses(&own),
            "grounded"
        );
        let airborne = crate::creature_anim::move_flags::FLYING;
        assert!(MountedGate::player(airborne, None).refuses(&own));
    }

    fn spell_with_range(range_index: u32, attributes: u32) -> SpellDisplay {
        SpellDisplay {
            range_index,
            attributes,
            ..Default::default()
        }
    }

    /// The range check's two compares, on Auto Shot's {8, 35} row plus the reach pad.
    #[test]
    fn cast_range_refusal_follows_the_two_compares() {
        let mods = SpellModifiers::default();
        let d = spell_with_range(114, 0);
        let auto_shot = SpellRange {
            min: 8.0,
            max: 35.0,
            friendly_min: 8.0,
            friendly_max: 35.0,
            flags: 0,
        };
        let me = RangeUnit::still(1.5);
        let reach = Some(RangeUnit::still(1.5));
        // Both bounds carry the bare reach pad (self 1.5 + target 1.5): min = 11, max = 38.
        let refuse = |d2: f32| cast_range_refusal(&d, Some(&auto_shot), me, reach, Some(d2), &mods);
        assert_eq!(refuse(3.0 * 3.0), Some(ERR_TOO_CLOSE));
        assert_eq!(refuse(20.0 * 20.0), None);
        assert_eq!(refuse(60.0 * 60.0), Some(ERR_OUT_OF_RANGE));

        // A min-0 ranged row (Fireball) passes point-blank: its min takes no reach pad.
        let fireball = SpellRange {
            min: 0.0,
            max: 35.0,
            friendly_min: 0.0,
            friendly_max: 35.0,
            flags: 0,
        };
        let refuse = |d2: f32| cast_range_refusal(&d, Some(&fireball), me, reach, Some(d2), &mods);
        assert_eq!(refuse(0.1), None);
        assert_eq!(refuse(60.0 * 60.0), Some(ERR_OUT_OF_RANGE));
        // The bound target is the pad's second reach: 35 + 1.5 + 1.5 = 38.
        assert_eq!(refuse(37.0 * 37.0), None);
        assert_eq!(refuse(39.0 * 39.0), Some(ERR_OUT_OF_RANGE));
        // With no unit bound the row stands as it is: 35.
        assert_eq!(
            cast_range_refusal(&d, Some(&fireball), me, None, Some(37.0 * 37.0), &mods),
            Some(ERR_OUT_OF_RANGE)
        );

        // A melee row has min 0: never too close.
        let melee = SpellRange {
            min: 0.0,
            max: 5.0,
            friendly_min: 0.0,
            friendly_max: 5.0,
            flags: 1,
        };
        let melee_spell = spell_with_range(2, 0);
        assert_eq!(
            cast_range_refusal(&melee_spell, Some(&melee), me, reach, Some(0.1), &mods),
            None
        );
        assert_eq!(
            cast_range_refusal(
                &melee_spell,
                Some(&melee),
                me,
                reach,
                Some(15.0 * 15.0),
                &mods
            ),
            Some(ERR_OUT_OF_RANGE)
        );

        // No row or no distance passes.
        assert_eq!(
            cast_range_refusal(&d, None, me, reach, Some(1.0), &mods),
            None
        );
        assert_eq!(
            cast_range_refusal(&d, Some(&auto_shot), me, reach, None, &mods),
            None
        );
    }

    /// A warrior running after a running mob presses Hamstring (the melee row) at 7 yards: the
    /// range lookup adds the moving bonus to the 5.0 floor, so the press goes out to 7.667, and a
    /// standing pair is refused at the same distance.
    #[test]
    fn cast_range_refusal_lets_two_running_units_reach_the_moving_bonus() {
        let mods = SpellModifiers::default();
        let hamstring = spell_with_range(2, 0);
        let melee = SpellRange {
            min: 0.0,
            max: 5.0,
            friendly_min: 0.0,
            friendly_max: 5.0,
            flags: 1,
        };
        let running = RangeUnit {
            motion: benilla_formats::UnitMotion {
                flags: 1,
                speed: 7.0,
                walk_speed: 2.5,
            },
            ..RangeUnit::still(1.5)
        };
        let press = |caster, target, yards: f32| {
            cast_range_refusal(
                &hamstring,
                Some(&melee),
                caster,
                Some(target),
                Some(yards * yards),
                &mods,
            )
        };
        let standing = RangeUnit::still(1.5);
        assert_eq!(press(running, running, 7.0), None);
        assert_eq!(press(running, running, 7.5), None);
        assert_eq!(press(running, running, 8.0), Some(ERR_OUT_OF_RANGE));
        assert_eq!(press(standing, standing, 7.0), Some(ERR_OUT_OF_RANGE));
        assert_eq!(press(running, standing, 7.0), Some(ERR_OUT_OF_RANGE));
        assert_eq!(press(standing, running, 7.0), Some(ERR_OUT_OF_RANGE));
        assert_eq!(press(standing, standing, 5.0), None);
    }

    /// The auto-dismount check (`0x71b0c0`): the taxi bit, `autoDismount`, then
    /// `autoDismountFlying` only while flying.
    #[test]
    fn auto_dismount_needs_the_flying_cvar_only_in_flight() {
        use crate::creature_anim::move_flags::FLYING;
        use crate::player::UNIT_FLAG_TAXI_FLIGHT;
        assert!(
            can_auto_dismount(0, MoveFlags::empty(), true, false),
            "the ground default"
        );
        assert!(
            !can_auto_dismount(0, FLYING, true, false),
            "the flying default"
        );
        assert!(can_auto_dismount(0, FLYING, true, true));
        assert!(!can_auto_dismount(0, MoveFlags::empty(), false, true));
        assert!(!can_auto_dismount(0, FLYING, false, true));
        assert!(!can_auto_dismount(
            UNIT_FLAG_TAXI_FLIGHT,
            MoveFlags::empty(),
            true,
            true
        ));
    }

    /// The mounted block and its bit-24 exemption.
    #[test]
    fn cast_mounted_refusal_honors_the_bit24_exemption() {
        let plain = SpellDisplay::default();
        let exempt = SpellDisplay {
            attributes: 0x0100_0000,
            ..Default::default()
        };
        assert!(cast_mounted_refusal(true, Some(&plain)));
        assert!(!cast_mounted_refusal(true, Some(&exempt)));
        assert!(!cast_mounted_refusal(false, Some(&plain)));
        assert!(!cast_mounted_refusal(false, None));
        assert!(cast_mounted_refusal(true, None), "no record, no exemption");
    }

    /// The water refusal's two faces and both arms of each, on the real rows' column values.
    #[test]
    fn cast_water_refusal_reads_both_sides_of_the_surface() {
        use crate::creature_anim::move_flags as mf;
        // Aquatic Form 1066: AuraInterruptFlags 0x100, so the cast needs water.
        let aquatic = SpellDisplay {
            aura_interrupt_flags: 0x100,
            ..Default::default()
        };
        assert_eq!(
            cast_water_refusal(MoveFlags::empty(), Some(&aquatic)),
            Some(ERR_ONLY_UNDERWATER)
        );
        assert_eq!(cast_water_refusal(mf::SWIMMING, Some(&aquatic)), None);
        // Travel Form 783 and every mount: 0x80, refused in water.
        let travel = SpellDisplay {
            aura_interrupt_flags: 0x80,
            ..Default::default()
        };
        assert_eq!(
            cast_water_refusal(mf::SWIMMING, Some(&travel)),
            Some(ERR_ONLY_ABOVEWATER)
        );
        assert_eq!(cast_water_refusal(MoveFlags::empty(), Some(&travel)), None);
        // Food 433: 0x40080, STANDING_CANCELS | UNDER_WATER_CANCELS.
        let food = SpellDisplay {
            aura_interrupt_flags: 0x4_0080,
            ..Default::default()
        };
        assert_eq!(
            cast_water_refusal(mf::SWIMMING, Some(&food)),
            Some(ERR_ONLY_ABOVEWATER)
        );
        assert_eq!(cast_water_refusal(MoveFlags::empty(), Some(&food)), None);
        // Arm B: Fishing ranks 2-4, AuraInterruptFlags 0, ChannelInterruptFlags 0x3cac (with
        // 0x80), AttributesEx 0x21004004 (IS_CHANNELED).
        let fishing_r2 = SpellDisplay {
            aura_interrupt_flags: 0,
            channel_interrupt_flags: 0x3cac,
            attributes_ex: 0x2100_4004,
            ..Default::default()
        };
        assert_eq!(
            cast_water_refusal(mf::SWIMMING, Some(&fishing_r2)),
            Some(ERR_ONLY_ABOVEWATER),
            "arm A is empty here — only the channel column refuses it"
        );
        assert_eq!(
            cast_water_refusal(MoveFlags::empty(), Some(&fishing_r2)),
            None
        );
        // Summon Baby Shark 25849 carries the channel bit but does not channel.
        let not_channeled = SpellDisplay {
            channel_interrupt_flags: 0x100,
            attributes_ex: 0,
            ..Default::default()
        };
        assert_eq!(
            cast_water_refusal(MoveFlags::empty(), Some(&not_channeled)),
            None
        );
        assert_eq!(cast_water_refusal(mf::SWIMMING, Some(&not_channeled)), None);
        // Cat Form 768 and Bear Form 5487 carry neither bit.
        let cat = SpellDisplay::default();
        assert_eq!(cast_water_refusal(MoveFlags::empty(), Some(&cat)), None);
        assert_eq!(cast_water_refusal(mf::SWIMMING, Some(&cat)), None);
        // No record passes.
        assert_eq!(cast_water_refusal(MoveFlags::empty(), None), None);
        assert_eq!(cast_water_refusal(mf::SWIMMING, None), None);
    }

    /// The shipped `Spell.dbc`: exactly seven rows need water, Aquatic Form among them, while the
    /// water-forbidden bit marks food, drink and the campfire, and Fishing's channel.
    #[test]
    fn the_water_bits_split_the_shipped_data_the_way_the_gate_assumes() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");

        // Every spell refused out of water.
        let mut needs_water: Vec<u32> = catalog
            .iter()
            .filter(|(_, d)| d.aura_interrupt_flags & INTERRUPT_ABOVE_WATER != 0)
            .map(|(id, _)| id)
            .collect();
        needs_water.sort_unstable();
        assert_eq!(
            needs_water,
            vec![1066, 16455, 16456, 24347, 44270, 48720, 58998],
            "the water-required set: Aquatic Form, the Lava/Slime swim auras, Master Angler, \
             Breathing Tube, a Food and Despawn Above Water"
        );

        let forbids_water = |id: u32| {
            catalog
                .get(id)
                .is_some_and(|d| d.aura_interrupt_flags & INTERRUPT_UNDER_WATER != 0)
        };
        assert!(forbids_water(433), "Food");
        assert!(forbids_water(430), "Drink");
        assert!(forbids_water(818), "Basic Campfire");
        // 12340's Travel Form and riding horse carry neither bit, so the gate passes them mid-swim.
        let swim = crate::creature_anim::move_flags::SWIMMING;
        for (id, name) in [(783, "Travel Form"), (458, "Brown Horse")] {
            let d = catalog.get(id).unwrap_or_else(|| panic!("{name} missing"));
            assert!(!forbids_water(id), "{name}");
            assert_eq!(cast_water_refusal(swim, Some(d)), None, "{name} swimming");
        }

        // Every Fishing rank carries the bit in the channel column alone.
        for rank in [7620, 7731, 7732, 18248, 33095, 51294] {
            let d = catalog
                .get(rank)
                .unwrap_or_else(|| panic!("Fishing {rank} missing"));
            assert_eq!(d.aura_interrupt_flags, 0, "Fishing {rank}: arm A is empty");
            assert!(d.attributes_ex & ATTR_EX_CHANNELED != 0, "and it channels");
            assert_eq!(
                cast_water_refusal(swim, Some(d)),
                Some(ERR_ONLY_ABOVEWATER),
                "Fishing {rank} still refuses mid-swim, through the channel column"
            );
            assert_eq!(
                cast_water_refusal(MoveFlags::empty(), Some(d)),
                None,
                "and fishes on shore"
            );
        }

        // Forms carrying neither bit.
        for (id, name) in [(768, "Cat Form"), (5487, "Bear Form"), (2645, "Ghost Wolf")] {
            let d = catalog.get(id).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!(d.aura_interrupt_flags & 0x180, 0, "{name} is side-agnostic");
            assert_eq!(
                cast_water_refusal(MoveFlags::empty(), Some(d)),
                None,
                "{name} on land"
            );
            assert_eq!(cast_water_refusal(swim, Some(d)), None, "{name} swimming");
        }

        // Aquatic Form on land.
        let aquatic = catalog.get(1066).expect("Aquatic Form");
        assert_eq!(
            cast_water_refusal(MoveFlags::empty(), Some(aquatic)),
            Some(ERR_ONLY_UNDERWATER),
            "on land, Aquatic Form refuses: it is underwater-only"
        );
        assert_eq!(
            cast_water_refusal(crate::creature_anim::move_flags::SWIMMING, Some(aquatic)),
            None,
            "swimming, it goes through"
        );
    }

    /// Every condition of the moving refusal.
    #[test]
    fn cast_moving_refusal_follows_the_validator_condition() {
        use crate::creature_anim::move_flags as mf;
        // Fireball's shape: interrupt 0xf, a timed cast.
        let timed = SpellDisplay {
            interrupt_flags: 0xf,
            ..Default::default()
        };
        assert!(cast_moving_refusal(mf::FORWARD, 1500, Some(&timed)));
        assert!(!cast_moving_refusal(MoveFlags::empty(), 1500, Some(&timed)));
        // Strafe and FALLING are in `0x100f`; turn and FALLING_FAR are not.
        assert!(cast_moving_refusal(mf::STRAFE_LEFT, 1500, Some(&timed)));
        assert!(cast_moving_refusal(mf::FALLING, 1500, Some(&timed)));
        assert!(!cast_moving_refusal(mf::LEFT, 1500, Some(&timed)));
        assert!(!cast_moving_refusal(mf::FALLING_FAR, 1500, Some(&timed)));
        // An instant without the movement interrupt bit passes (Fire Blast's shape).
        let instant = SpellDisplay {
            interrupt_flags: 0xe,
            ..Default::default()
        };
        assert!(!cast_moving_refusal(mf::FORWARD, 0, Some(&instant)));
        // With it, a zero cast time passes unless an 0x18 bit is set.
        assert!(!cast_moving_refusal(mf::FORWARD, 0, Some(&timed)));
        // Arcane Missiles' shape: zero cast time, channel column 0x7c0c carries 0x18.
        let channel = SpellDisplay {
            interrupt_flags: 0xf,
            channel_interrupt_flags: 0x7c0c,
            ..Default::default()
        };
        assert!(cast_moving_refusal(mf::FORWARD, 0, Some(&channel)));
        // The aura-column arm (food and drink).
        let sit_still = SpellDisplay {
            interrupt_flags: 0x1,
            aura_interrupt_flags: 0x18,
            ..Default::default()
        };
        assert!(cast_moving_refusal(mf::FORWARD, 0, Some(&sit_still)));
        // Auto-repeat (AttributesEx2 & 0x20) is always exempt.
        let auto_shot = SpellDisplay {
            interrupt_flags: 0x1,
            attributes_ex2: 0x20,
            aura_interrupt_flags: 0x18,
            ..Default::default()
        };
        assert!(!cast_moving_refusal(mf::FORWARD, 0, Some(&auto_shot)));
        // No record passes.
        assert!(!cast_moving_refusal(mf::FORWARD, 1500, None));
    }
}

#[cfg(test)]
mod cc_refusal_tests {
    use super::*;

    const STUNNED: u32 = 0x0004_0000;
    const SILENCED: u32 = 0x0000_2000;
    const PACIFIED: u32 = 0x0002_0000;
    const CONFUSED: u32 = 0x0040_0000;
    const FLEEING: u32 = 0x0080_0000;

    fn spell(prevention_type: u32) -> SpellDisplay {
        SpellDisplay {
            prevention_type,
            ..Default::default()
        }
    }

    /// A scan that finds no aura: every arm answers its own reason.
    fn no_auras() -> impl FnMut(&[u32]) -> benilla_formats::CcExemption {
        |_: &[u32]| benilla_formats::CcExemption::default()
    }

    /// The reason alone, dropping the mechanic.
    fn reason_of(v: Option<(u8, Option<u32>)>) -> Option<u8> {
        v.map(|(r, _)| r)
    }

    /// A live caster, nobody else at the reins, no auras.
    fn cc(flags: u32, d: &SpellDisplay) -> Option<u8> {
        cast_cc_refusal(flags, Some(100), false, Some(d), &mut no_auras()).map(|(r, _)| r)
    }

    /// Stun, fear, charm and confuse refuse every spell; silence and pacify only the rows whose
    /// `PreventionType` names them.
    #[test]
    fn crowd_control_refuses_by_prevention_type_except_the_unconditional_arms() {
        // Fireball's shape (silence), Heroic Strike's (pacify), auto-attack's (neither).
        let cast = spell(1);
        let melee = spell(2);
        let neither = spell(0);

        // The arms with no per-spell gate refuse every row.
        for (flags, reason) in [(STUNNED, 0x64), (FLEEING, 0x1e), (CONFUSED, 0x16)] {
            for d in [&cast, &melee, &neither] {
                assert_eq!(cc(flags, d), Some(reason), "flags {flags:#x}");
            }
        }
        // Charm: somebody else holds the reins.
        assert_eq!(
            reason_of(cast_cc_refusal(
                0,
                Some(100),
                true,
                Some(&neither),
                &mut no_auras()
            )),
            Some(0x14)
        );

        assert_eq!(cc(SILENCED, &cast), Some(0x60));
        assert_eq!(cc(SILENCED, &melee), None);
        assert_eq!(cc(SILENCED, &neither), None);

        assert_eq!(cc(PACIFIED, &melee), Some(0x5a));
        assert_eq!(cc(PACIFIED, &cast), None);

        // No record claims no prevention.
        assert_eq!(cc(0, &cast), None);
        assert_eq!(
            reason_of(cast_cc_refusal(
                SILENCED,
                Some(100),
                false,
                None,
                &mut no_auras()
            )),
            None
        );
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(100),
                false,
                None,
                &mut no_auras()
            )),
            Some(0x64),
            "the stun needs no record"
        );
    }

    /// The reference's order, first match wins.
    #[test]
    fn the_arms_are_tried_in_the_references_order() {
        let cast = spell(1);
        // Charm (1) beats a stun.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED | SILENCED,
                Some(100),
                true,
                Some(&cast),
                &mut no_auras()
            )),
            Some(0x14)
        );
        // Stun (2) beats everything below it.
        assert_eq!(
            cc(STUNNED | SILENCED | PACIFIED | FLEEING | CONFUSED, &cast),
            Some(0x64)
        );
        // Silence (3) beats fear (5) and confuse (6).
        assert_eq!(cc(SILENCED | FLEEING | CONFUSED, &cast), Some(0x60));
        // Out of silence's reach, fear takes it before confuse.
        assert_eq!(cc(SILENCED | FLEEING | CONFUSED, &spell(0)), Some(0x1e));
    }

    /// The exemption's three outcomes at an arm.
    #[test]
    fn the_exemption_skips_an_arm_or_renames_its_refusal() {
        let cast = spell(1);
        let scan = |exempt: bool, mechanic: u32| {
            move |_: &[u32]| benilla_formats::CcExemption {
                exempt,
                mechanic,
                blocking: None,
            }
        };

        // No aura of the arm's type: its own reason.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(100),
                false,
                Some(&cast),
                &mut scan(false, 0)
            )),
            Some(0x64)
        );
        // A blocking aura the cast does not counter: renamed to `0x8d`.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(100),
                false,
                Some(&cast),
                &mut scan(false, 12)
            )),
            Some(0x8d)
        );
        // The cast grants immunity (Ice Block while stunned): the arm is skipped.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(100),
                false,
                Some(&cast),
                &mut scan(true, 0)
            )),
            None
        );
        // Skipping the stun arm still leaves silence below it.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED | SILENCED,
                Some(100),
                false,
                Some(&cast),
                &mut |types: &[u32]| {
                    // Exempt from the stun arm `{12}` only.
                    benilla_formats::CcExemption {
                        exempt: types == [12],
                        mechanic: 0,
                        blocking: None,
                    }
                }
            )),
            Some(0x60)
        );
    }

    /// Only the renamed refusal carries the mechanic.
    #[test]
    fn the_renamed_refusal_carries_the_mechanic_and_the_others_carry_nothing() {
        let cast = spell(1);
        let scan = |exempt: bool, mechanic: u32| {
            move |_: &[u32]| benilla_formats::CcExemption {
                exempt,
                mechanic,
                blocking: None,
            }
        };

        assert_eq!(
            cast_cc_refusal(STUNNED, Some(100), false, Some(&cast), &mut scan(false, 12)),
            Some((0x8d, Some(12)))
        );
        assert_eq!(
            cast_cc_refusal(STUNNED, Some(100), false, Some(&cast), &mut scan(false, 0)),
            Some((0x64, None))
        );
        assert_eq!(
            cast_cc_refusal(STUNNED, Some(100), false, Some(&cast), &mut scan(true, 0)),
            None
        );
    }

    /// A dead caster skips all six arms (the reference's `jle` on `UNIT_FIELD_HEALTH`).
    #[test]
    fn a_dead_caster_takes_no_crowd_control_refusal() {
        let cast = spell(1);
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(0),
                false,
                Some(&cast),
                &mut no_auras()
            )),
            None
        );
        assert_eq!(
            reason_of(cast_cc_refusal(
                0,
                Some(0),
                true,
                Some(&cast),
                &mut no_auras()
            )),
            None
        );
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                Some(1),
                false,
                Some(&cast),
                &mut no_auras()
            )),
            Some(0x64)
        );
        // No health field yet is not death.
        assert_eq!(
            reason_of(cast_cc_refusal(
                STUNNED,
                None,
                false,
                Some(&cast),
                &mut no_auras()
            )),
            Some(0x64)
        );
    }

    /// `AttributesEx5` (`0x8`, `0x20000`, `0x40000`) and `AttributesEx7 & 0x100000` skip the stun,
    /// fear and confuse arms (`0x739b45`, `0x739ca4`, `0x739d1d`), and never skip charm, silence
    /// or pacify.
    #[test]
    fn cc_arms_honour_the_attributes_ex5_and_ex7_skips() {
        let with_attrs = |prevention_type, attributes_ex5, attributes_ex7| SpellDisplay {
            prevention_type,
            attributes_ex5,
            attributes_ex7,
            ..Default::default()
        };
        let check = |flags, charmed, d: &SpellDisplay| {
            reason_of(cast_cc_refusal(
                flags,
                Some(100),
                charmed,
                Some(d),
                &mut no_auras(),
            ))
        };

        // Stun: Ex5 & 0x8 or Ex7 & 0x100000.
        assert_eq!(check(STUNNED, false, &with_attrs(0, 0x8, 0)), None);
        assert_eq!(check(STUNNED, false, &with_attrs(0, 0, 0x10_0000)), None);
        assert_eq!(
            check(STUNNED, false, &with_attrs(0, 0x2_0000 | 0x4_0000, 0)),
            Some(0x64)
        );

        // Fear: Ex5 & 0x20000 or Ex7 & 0x100000.
        assert_eq!(check(FLEEING, false, &with_attrs(0, 0x2_0000, 0)), None);
        assert_eq!(check(FLEEING, false, &with_attrs(0, 0, 0x10_0000)), None);
        assert_eq!(
            check(FLEEING, false, &with_attrs(0, 0x8 | 0x4_0000, 0)),
            Some(0x1e)
        );

        // Confuse: Ex5 & 0x40000 or Ex7 & 0x100000.
        assert_eq!(check(CONFUSED, false, &with_attrs(0, 0x4_0000, 0)), None);
        assert_eq!(check(CONFUSED, false, &with_attrs(0, 0, 0x10_0000)), None);
        assert_eq!(
            check(CONFUSED, false, &with_attrs(0, 0x8 | 0x2_0000, 0)),
            Some(0x16)
        );

        // Charm, silence and pacify are not skipped by Ex7 & 0x100000.
        assert_eq!(
            check(0, true, &with_attrs(0, 0x6_0008, 0x10_0000)),
            Some(0x14)
        );
        assert_eq!(
            check(SILENCED, false, &with_attrs(1, 0x6_0008, 0x10_0000)),
            Some(0x60)
        );
        assert_eq!(
            check(PACIFIED, false, &with_attrs(2, 0x6_0008, 0x10_0000)),
            Some(0x5a)
        );
    }

    /// `0x739650`'s caster legs: combat, caster state, excluded caster state and both caster aura
    /// spells; each refuses its wire reason without the waiver and passes with it.
    #[test]
    fn cast_aura_refusal_asks_the_262_waiver_on_each_caster_leg() {
        use benilla_protocol::field::{FIELD_UNIT_AURASTATE, FIELD_UNIT_FLAGS};
        use benilla_protocol::messages::wotlk_cast_fail_shared as shared;
        let mut spells = crate::ui_action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                6788u32,
                SpellDisplay {
                    difficulty_id: 3,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        spells.difficulties =
            benilla_formats::SpellDifficultyCatalog::from_rows([(3, [6788, 6790, 0, 0])]);
        let base = || SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let fields = |pairs: &[(u16, u32)]| benilla_protocol::ObjectFields::from_pairs(pairs);
        let no = || false;
        let yes = || true;
        // Only out of combat: Attributes 0x10000000 under UNIT_FLAG_IN_COMBAT.
        let combat = SpellDisplay {
            attributes: benilla_formats::ATTR_NOT_IN_COMBAT,
            ..base()
        };
        let fighting = fields(&[(FIELD_UNIT_FLAGS, crate::player::UNIT_FLAG_IN_COMBAT)]);
        assert_eq!(
            cast_aura_refusal(&combat, &spells, &fighting, None, no),
            Some(shared(1))
        );
        assert_eq!(
            cast_aura_refusal(&combat, &spells, &fighting, None, yes),
            None
        );
        assert_eq!(
            cast_aura_refusal(&combat, &spells, &fields(&[]), None, no),
            None
        );
        // Required caster aura state missing, excluded state held.
        let need_state = SpellDisplay {
            caster_aura_state: 1,
            ..base()
        };
        assert_eq!(
            cast_aura_refusal(&need_state, &spells, &fields(&[]), None, no),
            Some(shared(0x16))
        );
        assert_eq!(
            cast_aura_refusal(&need_state, &spells, &fields(&[]), None, yes),
            None
        );
        assert_eq!(
            cast_aura_refusal(
                &need_state,
                &spells,
                &fields(&[(FIELD_UNIT_AURASTATE, 1)]),
                None,
                no
            ),
            None
        );
        let exclude_state = SpellDisplay {
            exclude_caster_aura_state: 1,
            ..base()
        };
        let defended = fields(&[(FIELD_UNIT_AURASTATE, 1)]);
        assert_eq!(
            cast_aura_refusal(&exclude_state, &spells, &defended, None, no),
            Some(shared(0x16))
        );
        assert_eq!(
            cast_aura_refusal(&exclude_state, &spells, &defended, None, yes),
            None
        );
        assert_eq!(
            cast_aura_refusal(&exclude_state, &spells, &fields(&[]), None, no),
            None
        );
        // Required and excluded caster aura spells, each waived and each through the difficulty.
        let held = crate::unit_auras::UnitAuras::of(1, &[(0, 6788, 1)]);
        let need_spell = SpellDisplay {
            caster_aura_spell: 6788,
            ..base()
        };
        assert_eq!(
            cast_aura_refusal(&need_spell, &spells, &fields(&[]), None, no),
            Some(shared(0x16))
        );
        assert_eq!(
            cast_aura_refusal(&need_spell, &spells, &fields(&[]), Some(&held), no),
            None
        );
        assert_eq!(
            cast_aura_refusal(&need_spell, &spells, &fields(&[]), None, yes),
            None
        );
        let exclude_spell = SpellDisplay {
            exclude_caster_aura_spell: 6788,
            ..base()
        };
        assert_eq!(
            cast_aura_refusal(&exclude_spell, &spells, &fields(&[]), Some(&held), no),
            Some(shared(0x16))
        );
        assert_eq!(
            cast_aura_refusal(&exclude_spell, &spells, &fields(&[]), Some(&held), yes),
            None
        );
        // Each read takes the map's difficulty variant (`0x802850`).
        spells
            .instance_difficulty
            .store(2, std::sync::atomic::Ordering::Relaxed);
        let variant = crate::unit_auras::UnitAuras::of(1, &[(0, 6790, 1)]);
        assert_eq!(
            cast_aura_refusal(&need_spell, &spells, &fields(&[]), Some(&variant), no),
            None
        );
        assert_eq!(
            cast_aura_refusal(&exclude_spell, &spells, &fields(&[]), Some(&variant), no),
            Some(shared(0x16))
        );
        assert_eq!(
            cast_aura_refusal(&need_spell, &spells, &fields(&[]), Some(&held), no),
            Some(shared(0x16))
        );
    }

    /// `0x803500`: target states are waived by the caster's 262, target aura spells are not, the
    /// implicit-target-1 flag skips the caster element, and AttributesEx 0x100 needs a unit out of
    /// combat.
    #[test]
    fn cast_target_refusal_waives_states_but_not_aura_spells_and_reads_the_flag() {
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_AURASTATE, FIELD_UNIT_FLAGS};
        use benilla_protocol::messages::wotlk_cast_fail_shared as shared;
        let spells = crate::ui_action::Spells::empty_for_tests();
        let base = || SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let unit = |pairs: &[(u16, u32)]| {
            let mut all = vec![(FIELD_OBJECT_TYPE, 0x19)];
            all.extend_from_slice(pairs);
            crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&all))
        };
        let target = unit(&[(FIELD_UNIT_AURASTATE, 0x2)]);
        let plain = unit(&[]);
        let passing = unit(&[(FIELD_UNIT_AURASTATE, 0x1)]);
        let fighting = unit(&[(FIELD_UNIT_FLAGS, crate::player::UNIT_FLAG_IN_COMBAT)]);
        let caster: Option<(
            &crate::net::ObjectStore,
            Option<&crate::unit_auras::UnitAuras>,
        )> = Some((&plain, None));
        let check = |d: &SpellDisplay,
                     bound: bool,
                     target: Option<(
            &crate::net::ObjectStore,
            Option<&crate::unit_auras::UnitAuras>,
        )>,
                     caster: Option<(
            &crate::net::ObjectStore,
            Option<&crate::unit_auras::UnitAuras>,
        )>,
                     waived: bool| {
            cast_target_refusal(d, &spells, bound, target, caster, || waived)
        };
        let need_state = SpellDisplay {
            target_aura_state: 1,
            ..base()
        };
        assert_eq!(
            check(&need_state, true, Some((&target, None)), caster, false),
            Some(shared(0x6f))
        );
        assert_eq!(
            check(&need_state, true, Some((&target, None)), caster, true),
            None
        );
        let exclude_state = SpellDisplay {
            exclude_target_aura_state: 2,
            ..base()
        };
        assert_eq!(
            check(&exclude_state, true, Some((&target, None)), caster, false),
            Some(shared(0x6f))
        );
        assert_eq!(
            check(&exclude_state, true, Some((&target, None)), caster, true),
            None
        );
        // Target aura spells carry no waiver at the send, unlike the usable walk.
        let table = crate::unit_auras::UnitAuras::of(1, &[(0, 6788, 1)]);
        let need_spell = SpellDisplay {
            target_aura_spell: 6788,
            ..base()
        };
        assert_eq!(
            check(&need_spell, true, Some((&plain, None)), caster, true),
            Some(shared(0x6f))
        );
        assert_eq!(
            check(
                &need_spell,
                true,
                Some((&plain, Some(&table))),
                caster,
                true
            ),
            None
        );
        let exclude_spell = SpellDisplay {
            exclude_target_aura_spell: 6788,
            ..base()
        };
        assert_eq!(
            check(
                &exclude_spell,
                true,
                Some((&plain, Some(&table))),
                caster,
                true
            ),
            Some(shared(0x6f))
        );
        assert_eq!(
            check(&exclude_spell, true, Some((&plain, None)), caster, true),
            None
        );
        // AttributesEx 0x100: a bound unit out of combat passes, in combat refuses wire 0x6e.
        let combat = SpellDisplay {
            attributes_ex: 0x100,
            ..base()
        };
        assert_eq!(
            check(&combat, true, Some((&plain, None)), caster, false),
            None
        );
        assert_eq!(
            check(&combat, true, Some((&fighting, None)), caster, false),
            Some(shared(0x6e))
        );
        // The 0x80ae35 flag: implicit target 1 adds the caster, skipped for target states.
        let self_state = SpellDisplay {
            target_aura_state: 1,
            effect_implicit_target_a: [1, 0, 0],
            ..base()
        };
        assert_eq!(
            check(&self_state, false, None, Some((&passing, None)), false),
            Some(shared(0x6f))
        );
        let no_target = SpellDisplay {
            target_aura_state: 1,
            ..base()
        };
        assert_eq!(check(&no_target, false, None, caster, false), None);
        assert_eq!(
            check(
                &self_state,
                true,
                Some((&passing, None)),
                Some((&plain, None)),
                false
            ),
            None
        );
        // AttributesEx 0x100 counts the caster element too when implicit target 1 is set.
        let self_combat = SpellDisplay {
            attributes_ex: 0x100,
            effect_implicit_target_a: [1, 0, 0],
            ..base()
        };
        assert_eq!(
            check(&self_combat, false, None, Some((&fighting, None)), false),
            Some(shared(0x6e))
        );
        assert_eq!(check(&self_combat, false, None, caster, false), None);
    }
}
