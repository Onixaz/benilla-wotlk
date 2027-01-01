//! `GetContainerItemCooldown` (`0x5d7d90`) through the stock verb with the world lent: the slot's
//! item object and its charges before the history read.

use super::inventory_cooldown_tests::{
    item_fields, template, Rig, ENCHANT, ENCHANT_SPELL, ITEM, ME, SPELL,
};

/// The backpack's first slot, player slot 23 (Lua bag 0, slot 1).
const PACK_SLOT: u8 = 23;
/// The first currency token slot, player slot 118 (Lua bag -4, slot 1).
const TOKEN_SLOT: u8 = 118;

impl Rig {
    /// `GetContainerItemCooldown(bag, slot)`'s `(duration, enable)`, after its three values.
    fn bag(&mut self, bag: i64, slot: u32) -> (f64, i64) {
        let (n, d, e) = self.values(&format!("GetContainerItemCooldown({bag}, {slot})"));
        assert_eq!(n, 3, "three values");
        (d, e)
    }
}

/// The slot's use spell runs its cooldown; with none running the read answers `0, 0, 1`.
#[test]
fn a_bag_items_use_spell_reads_its_cooldown_and_cold_reads_enabled() {
    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    assert_eq!(rig.bag(0, 1), (0.0, 1), "nothing running");
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (30.0, 1), "the item's cooldown");
}

/// An empty slot, or a guid with no item object behind it, reads `0, 0, 0` (`0x5d7ded`), where an
/// item with no use spell reads `0, 0, 1`.
#[test]
fn an_empty_or_unresolved_bag_slot_reads_off() {
    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 2), (0.0, 0), "an empty slot");
    rig.hold(PACK_SLOT, Some(ITEM + 1));
    assert_eq!(rig.bag(0, 1), (0.0, 0), "no object behind the guid");
    rig.hold(PACK_SLOT, None);
    assert_eq!(rig.bag(0, 1), (0.0, 0), "the slot emptied");

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[]),
    );
    assert_eq!(rig.bag(0, 1), (0.0, 1), "no use spell");
}

/// The token container's slots are refused by the slot resolver (`0x5d748c`'s first case):
/// `0, 0, 0` with an item there on cooldown.
#[test]
fn the_token_container_reads_off() {
    let mut rig = Rig::new(
        ME,
        TOKEN_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(-4, 1), (0.0, 0));
}

/// A charged item with no charge left reads `0, 0, 0` with its cooldown running; only base charges
/// above 0 count (`0x5d7e12` `jnl`), so a negative base reads on, unlike the sheet's. The charges
/// left are those at the use block's own ordinal.
#[test]
fn a_charged_bag_item_with_none_left_reads_off() {
    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(2, SPELL, 1, 0)),
        item_fields(&[(2, 0)], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (0.0, 0), "base 1, none left");

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(2, SPELL, 1, 0)),
        item_fields(&[(0, 0), (2, 1)], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(
        rig.bag(0, 1),
        (30.0, 1),
        "base 1, one left at the block's ordinal"
    );

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(2, SPELL, -1, 0)),
        item_fields(&[(2, 0)], &[]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (30.0, 1), "base -1 reads on");
}

/// A use enchant's charges come first (`0x706f40`): the row's `Charges` (2) against the enchant
/// slot's, ahead of the template's uncharged use block; the template's flag `0x2000` makes none
/// left (`0x707e41`).
#[test]
fn a_bag_items_use_enchant_charges_gate_the_read() {
    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[(0, ENCHANT, 0)]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (0.0, 0), "the enchant's charges spent");

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[(0, ENCHANT, 1)]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (30.0, 1), "one enchant charge left");

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0x2000)),
        item_fields(&[], &[(0, ENCHANT, 1)]),
    );
    rig.arm(SPELL);
    assert_eq!(rig.bag(0, 1), (0.0, 0), "flag 0x2000: none left");

    // The gate reads the enchant with no template cached; the read itself then has no spell.
    let mut rig = Rig::new(ME, PACK_SLOT, None, item_fields(&[], &[(0, ENCHANT, 0)]));
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.bag(0, 1), (0.0, 0), "no template, the enchant spent");
}

/// With no on-use spell in its template, the slot item's own use enchant names the spell of the
/// history read (`0x8090c0` -> `0x707c60`); a template's on-use spell comes first.
#[test]
fn a_bag_items_use_enchant_stands_in_for_a_missing_use_spell() {
    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, 0, 0, 0)),
        item_fields(&[], &[(0, ENCHANT, 1)]),
    );
    assert_eq!(rig.bag(0, 1), (0.0, 1), "the enchant's spell, cold");
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.bag(0, 1), (30.0, 1), "the enchant's spell's cooldown");

    let mut rig = Rig::new(
        ME,
        PACK_SLOT,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[(0, ENCHANT, 1)]),
    );
    rig.arm(ENCHANT_SPELL);
    assert_eq!(rig.bag(0, 1), (0.0, 1), "the template's on-use spell first");
}
