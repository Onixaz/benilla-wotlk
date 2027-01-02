//! The talent spell-modifier tables: two `i32[96][31]` tables, filled by `0x7fdc60` from
//! `SMSG_SET_FLAT_SPELL_MODIFIER` / `SMSG_SET_PCT_SPELL_MODIFIER` and read by the modifier pass
//! (`0x7fd970`).
//!
//! The cell index is `mask_bit * 31 + op` on both sides: the first wire byte is the
//! `SpellFamilyFlags` bit (0..95), the second the SpellModOp (0..30), then the `u32` value. A
//! transposed index makes writer and reader touch disjoint cells, silently dropping every
//! modifier. Each packet carries the absolute total for its cell: nothing accumulates or expires.
//!
//! The read gates on `SpellFamilyName` nonzero and equal to the player's class family and on
//! `AttributesEx3` bit 29 clear, then sums one cell per set bit of all 96 family bits. Trap: the
//! reference's nothing-matched exit leaves pct 0 and relies on its callers testing the returned
//! boolean, so a bare `(flat, pct)` pair would zero every unmodified spell; hence
//! [`SpellModifiers::modifiers`] returns `Option` and [`SpellMod`] is private.

use bevy::prelude::*;

use benilla_formats::{SpellDisplay, SpellRange};

use crate::host::chr_classes::ChrClassTable;
use crate::items::{Items, EQUIPMENT_SLOT_MAINHAND};
use crate::net::Objects;
use benilla_session::net::{ObjectStore, SelfPlayer};

/// SpellModOps per row: the index stride.
const OPS: usize = 31;
/// `SpellFamilyFlags` bits: the row count, three dwords' worth.
const BITS: usize = 96;
const CELLS: usize = BITS * OPS;

/// `SPELLMOD_DURATION`, applied by `GetResSicknessDuration` (`0x6119a0`).
pub(crate) const OP_DURATION: u8 = 1;
/// `SPELLMOD_COST`, read by [`crate::spell::usable::power_cost`] (the power-cost lookup,
/// `0x8012f0`).
pub(crate) const OP_COST: u8 = 14;
/// `SPELLMOD_CASTING_TIME`, applied by the cast-time lookup (`0x7ff180`).
pub(crate) const OP_CAST_TIME: u8 = 10;
/// The range lookup (`0x7ff480`) applies op 5 to its maximum.
pub(crate) const OP_RANGE: u8 = 5;
/// The ranged equipment slot, 0-based (`0x7ff6c3`).
const EQUIPMENT_SLOT_RANGED: u8 = 17;
/// `AttributesEx6` bit 31: op 11 leaves the category cooldown alone (`0x7ff046`).
const ATTR_EX6_NO_CATEGORY_COOLDOWN_MODS: u32 = 0x8000_0000;
/// The radius lookup (`0x8019c0`) applies op 6 before the reticle's 20-yard cap.
pub(crate) const OP_RADIUS: u8 = 6;
/// The cooldown start (`0x805d70`) applies op 21 to `startRecoveryTime`.
pub(crate) const OP_GCD: u8 = 21;
/// Op 11 applies to both recovery columns, the category one through `0x7fef60`.
pub(crate) const OP_COOLDOWN: u8 = 11;

/// `AttributesEx3` bit 29: a spell carrying it takes no modifier (`0x7fd970`).
const ATTR_EX3_IGNORE_CASTER_MODIFIERS: u32 = 0x2000_0000;

/// A cell's offset in either table; the one expression writer and reader share. Callers
/// range-check both arguments.
fn index(mask_bit: u8, op: u8) -> usize {
    usize::from(mask_bit) * OPS + usize::from(op)
}

/// What a talent does to one number, `(value + flat) * pct / 100`; spent only through
/// [`Self::apply`]. [`Default`] is the identity `(0, 100)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpellMod {
    flat: i32,
    /// `max(0, 100 + sum)`, the `+100` added once in the reader (`0x7fd970`): 100 is unchanged.
    pct: i32,
}

impl Default for SpellMod {
    fn default() -> Self {
        SpellMod { flat: 0, pct: 100 }
    }
}

impl SpellMod {
    /// The integer applier `0x7fdb50`: flat first, then the percentage, the division truncating
    /// toward zero. Saturates where the reference's 32-bit `imul` wraps; no real modifier comes
    /// near the boundary.
    fn apply(self, value: i32) -> i32 {
        let scaled = (i64::from(value) + i64::from(self.flat)) * i64::from(self.pct) / 100;
        scaled.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

/// What the power-cost lookup reads past the unit's fields, kept with the tables its readers hold.
#[derive(Clone, Default, PartialEq)]
struct CostInputs {
    /// The active player's guid, the one caster the weapon term applies to.
    active_player: u64,
    /// The weapon term's main-hand and off-hand speed in ms.
    weapon_speed: [u32; 2],
    /// `gtNPCManaCostScaler` column 0 by row, empty until the table loads.
    npc_scaler: std::sync::Arc<[f32]>,
}

/// The wire's two tables, read live and cleared at world-enter, the class family and cost inputs.
#[derive(Clone, Resource)]
pub(crate) struct SpellModifiers {
    flat: [i32; CELLS],
    pct: [i32; CELLS],
    /// The local player's class spell-family (`ChrClasses.dbc` field 15); 0 until the avatar
    /// resolves, which the reader's `SpellFamilyName != 0` gate covers.
    class_family: u32,
    cost: CostInputs,
    /// The `RangedModRange` of the ranged-slot item, its template cached (`0x7ff6c3`).
    ranged_mod_range: Option<f32>,
    /// The delay in ms of the main-hand item, broken or disarmed too, its template cached
    /// (`0x7fef60`).
    main_hand_delay_ms: Option<u32>,
}

impl Default for SpellModifiers {
    fn default() -> Self {
        SpellModifiers {
            flat: [0; CELLS],
            pct: [0; CELLS],
            class_family: 0,
            cost: CostInputs::default(),
            ranged_mod_range: None,
            main_hand_delay_ms: None,
        }
    }
}

impl SpellModifiers {
    /// Store one cell absolutely (`0x7fdc60`). Deviation: an out-of-range byte drops the packet,
    /// because the reference's unchecked write overruns the table.
    pub(crate) fn set(&mut self, flat: bool, mask_bit: u8, op: u8, value: i32) {
        if usize::from(mask_bit) >= BITS || usize::from(op) >= OPS {
            warn!(
                "spell_mods: dropping an out-of-range {} modifier — mask bit {mask_bit} \
                 (0..=95), op {op} (0..=30), value {value}",
                if flat { "flat" } else { "pct" }
            );
            return;
        }
        let cell = index(mask_bit, op);
        if flat {
            self.flat[cell] = value;
        } else {
            self.pct[cell] = value;
        }
    }

    /// Set the gate's class family (`0x8007a0`).
    pub(crate) fn set_class_family(&mut self, family: u32) {
        self.class_family = family;
    }

    /// The player's class family the family masks match (`0x8007a0`).
    pub(crate) fn class_family(&self) -> u32 {
        self.class_family
    }

    /// Set the active player and the weapon term's hand speeds.
    pub(crate) fn set_weapon_speed(&mut self, active_player: u64, speed: [u32; 2]) {
        self.cost.active_player = active_player;
        self.cost.weapon_speed = speed;
    }

    /// Bind `gtNPCManaCostScaler`'s column 0.
    pub(crate) fn set_npc_cost_scaler(&mut self, values: impl IntoIterator<Item = f32>) {
        self.cost.npc_scaler = values.into_iter().collect();
    }

    /// The hand speed the weapon term reads for `caster`, `None` for any caster but the player.
    pub(crate) fn weapon_speed(&self, caster: Option<u64>, off_hand: bool) -> Option<u32> {
        (caster == Some(self.cost.active_player))
            .then(|| self.cost.weapon_speed[usize::from(off_hand)])
    }

    /// `gtNPCManaCostScaler`'s value for `level`, 0 outside the table (`0x7f6990`).
    pub(crate) fn npc_cost_scaler(&self, level: u32) -> f32 {
        level
            .checked_sub(1)
            .and_then(|row| self.cost.npc_scaler.get(row as usize))
            .copied()
            .unwrap_or(0.0)
    }

    /// Zero both tables and the class family, the set `0x8100e0` zeroes.
    pub(crate) fn clear(&mut self) {
        self.flat = [0; CELLS];
        self.pct = [0; CELLS];
        self.class_family = 0;
    }

    /// The two family gates of the modifier pass, `0x7fd970` (`SpellFamilyName` nonzero and the
    /// class's, `AttributesEx3` bit 29 clear).
    fn gates_pass(&self, d: &SpellDisplay) -> bool {
        d.spell_family != 0
            && d.spell_family == self.class_family
            && d.attributes_ex3 & ATTR_EX3_IGNORE_CASTER_MODIFIERS == 0
    }

    /// The modifier pass (`0x7fd970`) for one spell and op. `None` covers all four of its false
    /// exits: the three gates and both sums zero. The op range check is ours; the reference's call
    /// sites all pass a literal.
    fn modifiers(&self, d: &SpellDisplay, op: u8) -> Option<SpellMod> {
        if !self.gates_pass(d) || usize::from(op) >= OPS {
            return None;
        }
        // All 96 bits, no early break; the accumulators wrap, as the reference's do.
        let (mut flat, mut pct) = (0i32, 0i32);
        for bit in 0..BITS as u8 {
            if d.spell_family_flags >> bit & 1 == 0 {
                continue;
            }
            let cell = index(bit, op);
            flat = flat.wrapping_add(self.flat[cell]);
            pct = pct.wrapping_add(self.pct[cell]);
        }
        if flat == 0 && pct == 0 {
            return None;
        }
        // The `+100` and the clamp at 0, once, here.
        Some(SpellMod {
            flat,
            pct: pct.wrapping_add(100).max(0),
        })
    }

    /// The summed percentage alone for `op`, `None` where no modifier matches; the per-second
    /// cost multiplies by it without the flat term (`0x7ff100`).
    pub(crate) fn pct_of(&self, d: &SpellDisplay, op: u8) -> Option<i32> {
        self.modifiers(d, op).map(|m| m.pct)
    }

    /// Apply a spell's modifier for `op` to `value`: the applier with its `test al,al` gate.
    pub(crate) fn apply(&self, d: &SpellDisplay, op: u8, value: i32) -> i32 {
        self.modifiers(d, op).map_or(value, |m| m.apply(value))
    }

    /// The player's own `(recovery, category recovery)` for a spell: op 11 on the recovery, and
    /// on the category time the adjustment `0x7fef60`. A `SpellCategory` flag-1 category scales
    /// by the main-hand delay / 1000, then `ranged_ms` adds, then op 11 unless `AttributesEx6`
    /// bit 31.
    pub(crate) fn spell_cooldowns(&self, d: &SpellDisplay, ranged_ms: u32) -> (u32, u32) {
        let mut category = d.category_recovery_ms as i32;
        if let Some(delay) = self.main_hand_delay_ms.filter(|_| d.category_weapon_speed) {
            category = category.wrapping_mul(delay as i32) / 1000;
        }
        self.op_11_cooldowns(d, category.saturating_add_unsigned(ranged_ms))
    }

    /// The pet's pair: the adjustment's pet flag skips the weapon and ranged legs (`0x7fef97`).
    pub(crate) fn pet_cooldowns(&self, d: &SpellDisplay) -> (u32, u32) {
        self.row_cooldowns(d)
    }

    /// The row's two recovery columns through op 11 alone, with neither leg of `0x7fef60`: the pet's
    /// pair, and an item tooltip's (`0x62c101`-`0x62c135`, `0x62c69a`-`0x62c6ce`).
    pub(crate) fn row_cooldowns(&self, d: &SpellDisplay) -> (u32, u32) {
        self.op_11_cooldowns(d, d.category_recovery_ms as i32)
    }

    fn op_11_cooldowns(&self, d: &SpellDisplay, category: i32) -> (u32, u32) {
        let recovery = self.apply(d, OP_COOLDOWN, d.recovery_ms as i32);
        let category = if d.attributes_ex6 & ATTR_EX6_NO_CATEGORY_COOLDOWN_MODS == 0 {
            self.apply(d, OP_COOLDOWN, category)
        } else {
            category
        };
        (recovery.max(0) as u32, category.max(0) as u32)
    }

    /// The reference's float applier `0x7fdba0`: add the flat integer, then multiply by the
    /// summed percentage and its stored single-precision 0.01 constant.
    pub(crate) fn apply_float(&self, d: &SpellDisplay, op: u8, value: f32) -> f32 {
        self.modifiers(d, op).map_or(value, |m| {
            ((f64::from(value) + f64::from(m.flat)) * f64::from(m.pct) * f64::from(0.01f32)) as f32
        })
    }

    /// The software-float applier `0x7fdbe0` that the effect-points lookup calls
    /// ([`benilla_formats::soft_modify`]).
    pub(crate) fn apply_soft(&self, d: &SpellDisplay, op: u8, value: f32) -> f32 {
        self.modifiers(d, op).map_or(value, |m| {
            benilla_formats::soft_modify(value, m.flat, m.pct)
        })
    }

    /// The range lookup modifies only the row's maximum, before the reach and the moving bonus add
    /// (`0x7ff737`). The on-next-swing `Attributes & 0x404` arm returns before that tail.
    pub(crate) fn min_max_range(
        &self,
        d: &SpellDisplay,
        row: Option<&SpellRange>,
        caster: benilla_formats::RangeUnit,
        targets: benilla_formats::RangeTargets,
    ) -> Option<(f32, f32)> {
        let caster = benilla_formats::RangeUnit {
            ranged_mod_range: self.ranged_mod_range.filter(|_| caster.player),
            ..caster
        };
        benilla_formats::min_max_range_with(d, row, caster, targets, |max| {
            self.apply_float(d, OP_RANGE, max)
        })
    }
}

/// The description expander's view of the tables.
impl benilla_formats::SpellMods for SpellModifiers {
    fn apply_int(&self, d: &SpellDisplay, op: u8, value: i32) -> i32 {
        self.apply(d, op, value)
    }
    fn apply_float(&self, d: &SpellDisplay, op: u8, value: f32) -> f32 {
        SpellModifiers::apply_float(self, d, op, value)
    }
    fn apply_soft(&self, d: &SpellDisplay, op: u8, value: f32) -> f32 {
        SpellModifiers::apply_soft(self, d, op, value)
    }
}

/// Entering the world clears the tables and class family (`0x8100e0`); there is no talent-change
/// clear.
pub(super) fn clear_on_world_enter(mut mods: ResMut<SpellModifiers>) {
    mods.clear();
}

/// Keep the class family in step with the avatar (`0x8007a0`: byte 1, the class, of
/// `UNIT_FIELD_BYTES_0` into the `ChrClasses` spell class set). An absent avatar keeps the last
/// value, as a cross-map worldport drops the entity mid-session; only world-enter zeroes it.
pub(super) fn track_class_family(
    mut mods: ResMut<SpellModifiers>,
    classes: Option<Res<ChrClassTable>>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
) {
    let Some(classes) = classes else { return };
    let Some(class) = self_q.iter().next().and_then(|s| s.0.unit_class()) else {
        return;
    };
    let family = classes.0.spell_family(u32::from(class));
    // Guarded: the tooltip feed diffs the tables whenever the resource is marked changed.
    if mods.class_family != family {
        mods.set_class_family(family);
    }
}

/// Keep the cost inputs in step with the player and the tables, written only when they move.
pub(crate) fn track_cost_inputs(
    mut mods: ResMut<SpellModifiers>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    objects: Objects,
    items: Option<Res<Items>>,
    spells: Option<Res<crate::windows::action::Spells>>,
    tables: Option<Res<crate::windows::char::SheetTables>>,
) {
    if let Some(tables) = tables.filter(|t| t.is_changed()) {
        let id = benilla_formats::GameTableId::NpcManaCostScaler;
        let rows = tables.gt.rows(id) as i32;
        mods.set_npc_cost_scaler((0..rows).map(|row| tables.gt.lookup(id, row, 0)));
    }
    // Ahead of the early return: with no player object the adjustment scales nothing.
    let main_hand_delay_ms = self_q.iter().next().and_then(|store| {
        let guid = store
            .0
            .player_inv_slot(EQUIPMENT_SLOT_MAINHAND)
            .filter(|&g| g != 0)?;
        let entry = objects.object(guid)?.object_entry()?;
        Some(items.as_deref()?.template_cached(entry)?.delay_ms)
    });
    if mods.main_hand_delay_ms != main_hand_delay_ms {
        mods.main_hand_delay_ms = main_hand_delay_ms;
    }
    let (Some(store), Some(items)) = (self_q.iter().next(), items) else {
        return;
    };
    let forms = spells.as_deref().map(|s| &s.forms);
    let speed = [false, true].map(|off_hand| {
        crate::spell::usable::weapon_cost_speed(store, &objects, &items, forms, off_hand)
    });
    let ranged_mod_range = store
        .0
        .player_inv_slot(EQUIPMENT_SLOT_RANGED)
        .filter(|&g| g != 0)
        .and_then(|g| objects.object(g)?.object_entry())
        .and_then(|entry| items.template_cached(entry))
        .map(|t| t.ranged_mod_range);
    if mods.ranged_mod_range != ranged_mod_range {
        mods.ranged_mod_range = ranged_mod_range;
    }
    let guid = store.0.object_guid().unwrap_or(0);
    // Guarded: every cost reader rebuilds whenever the resource is marked changed.
    if mods.cost.active_player != guid || mods.cost.weapon_speed != speed {
        mods.set_weapon_speed(guid, speed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_session::char_select::ClientState;

    /// A mage spell (family 3) with the given bits set, against a mage player.
    fn mage(bits: &[u8]) -> SpellDisplay {
        SpellDisplay {
            spell_family: 3,
            spell_family_flags: bits.iter().fold(0u128, |m, b| m | 1 << b),
            ..Default::default()
        }
    }

    fn mage_tables() -> SpellModifiers {
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods
    }

    /// A mage spell with a 2 s recovery and a 10 s category cooldown in a weapon-delay category.
    fn weapon_category_spell() -> SpellDisplay {
        SpellDisplay {
            recovery_ms: 2_000,
            category_recovery_ms: 10_000,
            category_weapon_speed: true,
            ..mage(&[5])
        }
    }

    fn armed(delay_ms: u32) -> SpellModifiers {
        SpellModifiers {
            main_hand_delay_ms: Some(delay_ms),
            ..mage_tables()
        }
    }

    #[test]
    fn a_weapon_category_scales_by_the_main_hand_delay_for_us_alone() {
        let d = weapon_category_spell();
        let mods = armed(2_600);
        assert_eq!(mods.spell_cooldowns(&d, 0), (2_000, 26_000));
        assert_eq!(mods.pet_cooldowns(&d), (2_000, 10_000));
        // The ranged pad adds after the scale.
        assert_eq!(mods.spell_cooldowns(&d, 1_500), (2_000, 27_500));
        // An unflagged category is not scaled.
        let plain = SpellDisplay {
            category_weapon_speed: false,
            ..d
        };
        assert_eq!(mods.spell_cooldowns(&plain, 0), (2_000, 10_000));
    }

    #[test]
    fn a_weapon_category_with_no_main_hand_keeps_its_time() {
        let d = weapon_category_spell();
        assert_eq!(mage_tables().spell_cooldowns(&d, 0), (2_000, 10_000));
    }

    #[test]
    fn the_ranged_pad_is_ours_and_not_the_pets() {
        let d = SpellDisplay {
            category_recovery_ms: 10_000,
            ..Default::default()
        };
        let mods = SpellModifiers::default();
        assert_eq!(mods.spell_cooldowns(&d, 1_500), (0, 11_500));
        assert_eq!(mods.pet_cooldowns(&d), (0, 10_000));
    }

    #[test]
    fn attributes_ex6_bit_31_keeps_op_11_off_the_category_alone() {
        let mut d = SpellDisplay {
            category_weapon_speed: false,
            ..weapon_category_spell()
        };
        let mut mods = mage_tables();
        mods.set(false, 5, OP_COOLDOWN, -50);
        assert_eq!(mods.spell_cooldowns(&d, 0), (1_000, 5_000));
        assert_eq!(mods.pet_cooldowns(&d), (1_000, 5_000));
        d.attributes_ex6 = 0x8000_0000;
        assert_eq!(mods.spell_cooldowns(&d, 0), (1_000, 10_000));
        assert_eq!(mods.pet_cooldowns(&d), (1_000, 10_000));
    }

    /// The item in slot 15 gives the delay, a disarmed one too; no player object, no delay.
    #[test]
    fn the_main_hand_delay_follows_the_equipped_item() {
        use benilla_protocol::field;
        use benilla_protocol::ObjectFields;
        use bevy::ecs::system::RunSystemOnce;

        const INV_MAINHAND: u16 = field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
        let mut deps = crate::items::TestDeps::new();
        deps.spawn_item(
            0x2a,
            ObjectFields::from_pairs(&[(field::FIELD_OBJECT_ENTRY, 500)]),
        );
        deps.items.insert_template(
            500,
            Some(benilla_protocol::messages::ItemInfo {
                delay_ms: 2_600,
                ..crate::items::test_template("Sword")
            }),
        );
        let mut world = deps.world;
        world.insert_resource(deps.items);
        world.init_resource::<SpellModifiers>();
        let me = world
            .spawn((
                SelfPlayer,
                ObjectStore(ObjectFields::from_pairs(&[
                    (field::FIELD_UNIT_FLAGS, 0x0020_0000),
                    (INV_MAINHAND, 0x2a),
                ])),
            ))
            .id();
        world.run_system_once(track_cost_inputs).expect("track");
        let delay = |w: &World| w.resource::<SpellModifiers>().main_hand_delay_ms;
        assert_eq!(delay(&world), Some(2_600));

        world.despawn(me);
        world.run_system_once(track_cost_inputs).expect("track");
        assert_eq!(delay(&world), None);
    }

    /// Uses the asymmetric pair (5, 14): a transposed index would serve bit 14's spell instead.
    #[test]
    fn the_index_is_mask_bit_times_31_plus_op() {
        assert_eq!(index(5, 14), 5 * 31 + 14);
        assert_ne!(
            index(5, 14),
            14 * 31 + 5,
            "the transposed form is a different cell"
        );

        let mut mods = mage_tables();
        mods.set(true, 5, OP_COST, -30);

        assert_eq!(mods.apply(&mage(&[5]), OP_COST, 100), 70);
        assert_eq!(
            mods.apply(&mage(&[14]), OP_COST, 100),
            100,
            "bit 14 is not bit 5 — a transposed index would have crossed them"
        );
    }

    /// The pct-0 trap: no bits, zero cells and each gate failure all leave the value unchanged.
    #[test]
    fn nothing_applying_leaves_the_value_exactly_alone() {
        let mut mods = mage_tables();
        // A live cell elsewhere, so the tables are not empty.
        mods.set(false, 30, OP_COST, -100);

        assert_eq!(mods.apply(&mage(&[]), OP_COST, 100), 100, "no family bits");
        assert_eq!(
            mods.apply(&mage(&[5]), OP_COST, 100),
            100,
            "bit 5's cells are zero"
        );
        assert_eq!(
            mods.apply(&mage(&[30]), OP_COST, 100),
            0,
            "and the live cell really is live — a −100% cost, not an inert table"
        );

        // Gate 1: SpellFamilyName == 0.
        let mut d = mage(&[30]);
        d.spell_family = 0;
        assert_eq!(mods.apply(&d, OP_COST, 100), 100);
        // Gate 2: another class's spell.
        let mut d = mage(&[30]);
        d.spell_family = 4;
        assert_eq!(mods.apply(&d, OP_COST, 100), 100);
        // Gate 3: IGNORE_CASTER_MODIFIERS.
        let mut d = mage(&[30]);
        d.attributes_ex3 = ATTR_EX3_IGNORE_CASTER_MODIFIERS;
        assert_eq!(mods.apply(&d, OP_COST, 100), 100);
        assert_eq!(mods.apply(&mage(&[30]), 0, 100), 100);
    }

    #[test]
    fn every_set_bit_contributes_and_flat_lands_before_pct() {
        let mut mods = mage_tables();
        mods.set(true, 5, OP_COST, -10);
        mods.set(true, 67, OP_COST, -15);
        mods.set(false, 5, OP_COST, -20);
        mods.set(false, 67, OP_COST, -30);

        // Bit 67 is in the third dword.
        assert_eq!(
            mods.apply(&mage(&[67]), OP_COST, 100),
            (100 - 15) * 70 / 100
        );
        assert_eq!(
            mods.apply(&mage(&[5, 67]), OP_COST, 100),
            (100 - 25) * 50 / 100
        );
        // `value * pct / 100 + flat` would give 25.
        assert_eq!(mods.apply(&mage(&[5, 67]), OP_COST, 100), 37);
    }

    #[test]
    fn the_division_truncates_toward_zero() {
        let mut mods = mage_tables();
        mods.set(false, 5, OP_COST, -50);
        assert_eq!(mods.apply(&mage(&[5]), OP_COST, 99), 49);

        // A floor would give -50.
        assert_eq!(SpellMod { flat: 0, pct: 50 }.apply(-99), -49);
        assert_eq!(SpellMod::default().apply(-7), -7);
    }

    /// The signed percentage sum clamps at 0 (`0x7fd970`).
    #[test]
    fn a_percentage_below_minus_one_hundred_clamps_to_zero() {
        let mut mods = mage_tables();
        mods.set(false, 5, OP_COST, -150);
        assert_eq!(mods.apply(&mage(&[5]), OP_COST, 200), 0);
    }

    #[test]
    fn an_out_of_range_packet_is_dropped() {
        let mut mods = mage_tables();
        // Past the 96 rows and the 31 ops, each overruns the table in the reference.
        mods.set(true, 96, 0, 999);
        mods.set(true, 0, 31, 999);
        mods.set(true, 255, 255, 999);

        assert_eq!(mods.class_family, 3, "the class family is untouched");
        assert!(
            mods.flat.iter().chain(mods.pct.iter()).all(|&v| v == 0),
            "not one cell was written"
        );
    }

    #[test]
    fn world_enter_clears_both_tables_and_the_family() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::Login)
            .init_resource::<SpellModifiers>()
            .add_systems(OnEnter(ClientState::InWorld), clear_on_world_enter);

        {
            let mut mods = app.world_mut().resource_mut::<SpellModifiers>();
            mods.set_class_family(3);
            mods.set(true, 5, OP_COST, -30);
            mods.set(false, 67, OP_COST, -50);
            assert_eq!(mods.apply(&mage(&[5]), OP_COST, 100), 70);
        }

        app.world_mut()
            .resource_mut::<NextState<ClientState>>()
            .set(ClientState::InWorld);
        app.update();

        let mods = app.world().resource::<SpellModifiers>();
        assert_eq!(mods.class_family, 0);
        assert!(mods.flat.iter().chain(mods.pct.iter()).all(|&v| v == 0));
    }

    /// Real `Spell.dbc` family masks: Fireball 133 sets bits 0 and 67, the low and the third
    /// dword, so both cells sum; Cure Toxins 526 is a shaman spell the mage's family gate refuses.
    #[test]
    fn real_spells_sum_their_own_family_bits() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = benilla_formats::load_spell_catalog(&mut chain).expect("load Spell.dbc");

        let mut mods = mage_tables();
        mods.set(true, 0, OP_COST, -5);
        mods.set(true, 67, OP_COST, -7);
        mods.set(false, 67, OP_COST, -25);
        let fireball = cat.get(133).expect("Fireball");
        assert_eq!(
            mods.apply(fireball, OP_COST, 100),
            (100 - 12) * 75 / 100,
            "the low and the third dword contribute"
        );
        let toxins = cat.get(526).expect("Cure Toxins");
        assert_eq!(toxins.spell_family, 11);
        mods.set(true, 35, OP_COST, -50);
        assert_eq!(mods.apply(toxins, OP_COST, 100), 100);

        // Frostbolt 116 sets bit 5 alone.
        mods.set(true, 5, OP_COST, -1);
        assert_eq!(
            mods.apply(cat.get(116).expect("Frostbolt"), OP_COST, 100),
            99
        );
    }

    /// The cast-time lookup applies op 10 after resolving the DBC row; an instant modifier lifts
    /// the moving-cast refusal for Frostbolt, while another class's spell keeps its cast time.
    #[test]
    fn cast_time_uses_the_live_modifier() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("load Spell.dbc");
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        spells.cast_times =
            benilla_formats::load_spell_cast_times(&mut chain).expect("load SpellCastTimes.dbc");
        let frostbolt = catalog.get(116).expect("Frostbolt");
        let mut mods = mage_tables();
        let facts = crate::spell::CastTimeCaster {
            level: 60,
            cast_speed: 1.0,
            ranged_attack_time: 0,
            ranged_item_delay: 0,
            is_pet: false,
        };
        let base = spells.cast_time(frostbolt, &mods, &facts, false);
        assert!(base > 0);
        mods.set(false, 5, OP_CAST_TIME, -100);
        assert_eq!(spells.cast_time(frostbolt, &mods, &facts, false), 0);
    }

    #[test]
    fn range_modifier_changes_only_the_maximum_after_reach() {
        let mut mods = mage_tables();
        let d = mage(&[5]);
        let row = SpellRange {
            min: 8.0,
            max: 35.0,
            friendly_min: 8.0,
            friendly_max: 35.0,
            flags: 0,
        };
        mods.set(false, 5, OP_RANGE, 20);
        let caster = benilla_formats::RangeUnit::still(1.5);
        let target = benilla_formats::RangeTargets {
            target: Some(benilla_formats::RangeUnit::still(1.5)),
            attack_target: None,
        };
        let (min, max) = mods.min_max_range(&d, Some(&row), caster, target).unwrap();
        assert_eq!(min, 11.0);
        assert!(
            (max - 45.0).abs() < 0.001,
            "35 yards +20%, then the 3 yards of reach"
        );
        assert_eq!(mods.min_max_range(&d, None, caster, target), None);

        let on_next_swing = SpellDisplay {
            attributes: 0x404,
            ..d
        };
        assert_eq!(
            mods.min_max_range(&on_next_swing, Some(&row), caster, target),
            benilla_formats::min_max_range(&on_next_swing, Some(&row), caster, target),
            "the reference's early return bypasses op 5"
        );
    }

    /// The melee arm's reach sum and the moving bonus add after op 5: a +20% talent on the melee
    /// row of two running units leaves 5 + 2.6667.
    #[test]
    fn range_modifier_leaves_the_melee_reach_and_the_moving_bonus() {
        let mut mods = mage_tables();
        let d = mage(&[5]);
        let melee = SpellRange {
            min: 0.0,
            max: 5.0,
            friendly_min: 0.0,
            friendly_max: 5.0,
            flags: 1,
        };
        mods.set(false, 5, OP_RANGE, 20);
        let runner = benilla_formats::RangeUnit {
            motion: benilla_formats::UnitMotion {
                flags: 1,
                speed: 7.0,
                walk_speed: 2.5,
            },
            ..benilla_formats::RangeUnit::still(1.5)
        };
        let targets = benilla_formats::RangeTargets {
            target: Some(runner),
            attack_target: None,
        };
        let (_, max) = mods
            .min_max_range(&d, Some(&melee), runner, targets)
            .unwrap();
        let bonus = benilla_formats::MOVING_RANGE_BONUS;
        assert!(
            (max - (5.0 + bonus)).abs() < 1e-4,
            "the modifier runs on the row's max, which the melee arm leaves at 0: {max}"
        );
    }
}
