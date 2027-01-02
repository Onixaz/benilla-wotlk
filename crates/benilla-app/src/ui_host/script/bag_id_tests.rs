//! The bag verbs' slot reads by bag id with the world lent (`0x5d7380`, then the slot's item read
//! `0x754390`), read through each verb.

use super::inventory_cooldown_tests::{item_fields, template, Rig, ME, SPELL};

/// The bank's first slot, player slot 39 (Lua bag -1, slot 1).
const BANK_SLOT: u8 = 39;
/// The bank's last slot, player slot 66 (Lua bag -1, slot 28).
const BANK_SLOT_LAST: u8 = 66;

/// A rig with an item on a 30 s cooldown in player slot `slot`.
fn rig_at(slot: u8) -> Rig {
    let mut rig = Rig::new(
        ME,
        slot,
        Some(template(0, SPELL, 0, 0)),
        item_fields(&[], &[]),
    );
    rig.arm(SPELL);
    rig
}

/// What the verbs answer for `bag, slot`: `GetContainerItemCooldown`'s duration and enable,
/// whether `GetContainerItemID` answers an item (1) or none (0), and `GetContainerItemInfo`'s
/// value count. The ID's count is not read: its second registration answers one nil for an empty
/// slot, where 12340 answers no value, and that is a change of its own.
fn reads(rig: &mut Rig, bag: i64, slot: u32) -> ((f64, i64), i64, i64) {
    let (n, d, e) = rig.values(&format!("GetContainerItemCooldown({bag}, {slot})"));
    assert_eq!(n, 3, "three values");
    let (_, id, _) = rig.values(&format!(
        "0, GetContainerItemID({bag}, {slot}) ~= nil and 1 or 0"
    ));
    let id = id as i64;
    let (info, _, _) = rig.values(&format!("GetContainerItemInfo({bag}, {slot})"));
    ((d, e), id, info)
}

/// Bag -1's slots hold no item without a banker set (`0x75439c`-`0x7543ba`): the cooldown reads
/// `0, 0, 0` and the item verbs answer nothing, though the player's bank fields hold the item.
/// With a banker they read it.
#[test]
fn the_bank_container_reads_its_items_only_with_a_banker() {
    for (slot, lua) in [(BANK_SLOT, 1), (BANK_SLOT_LAST, 28)] {
        let mut rig = rig_at(slot);
        assert_eq!(
            reads(&mut rig, -1, lua),
            ((0.0, 0), 0, 0),
            "no banker, slot {lua}"
        );
        rig.open_bank();
        assert_eq!(
            reads(&mut rig, -1, lua),
            ((30.0, 1), 1, 7),
            "a banker, slot {lua}"
        );
    }
}

/// The gate is the bank's alone: the backpack reads with no banker.
#[test]
fn the_backpack_reads_without_a_banker() {
    let mut rig = rig_at(23);
    assert_eq!(reads(&mut rig, 0, 1), ((30.0, 1), 1, 7));
}

/// `PickupContainerItem` refuses bag -1's slots as a whole while no banker is set, before it reads
/// the cursor (`0x5d8086`-`0x5d80ae`): the backpack's item held over the bank's empty first slot
/// stays on the cursor, where with a banker the swap goes out and the cursor clears.
#[test]
fn placing_a_held_item_in_the_bank_needs_a_banker() {
    let held_after = |rig: &mut Rig| {
        rig.values(
            "(function() ClearCursor() PickupContainerItem(0, 1) PickupContainerItem(-1, 1) \
             local h = CursorHasItem() and 1 or 0 ClearCursor() return 0, h end)()",
        )
        .1
    };
    let mut rig = rig_at(23);
    rig.ready_moves();
    assert_eq!(held_after(&mut rig), 1.0, "no banker: nothing done");
    let mut rig = rig_at(23);
    rig.ready_moves();
    rig.open_bank();
    assert_eq!(held_after(&mut rig), 0.0, "a banker: the swap goes out");
}
