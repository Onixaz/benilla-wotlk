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

/// Bag -3, and every id below -4, reads player slot `slot - 1` as it is (`0x5d746f`): `-3, 1` is
/// the head item, with its cooldown.
#[test]
fn the_player_array_bags_read_the_players_own_slots() {
    let mut rig = rig_at(0);
    for bag in [-3, -5, -100, -2_147_483_647] {
        assert_eq!(
            reads(&mut rig, bag, 1),
            ((30.0, 1), 1, 7),
            "bag {bag}, the head"
        );
        assert_eq!(
            reads(&mut rig, bag, 2),
            ((0.0, 0), 0, 0),
            "bag {bag}, the neck: empty"
        );
        assert_eq!(
            reads(&mut rig, bag, 0),
            ((0.0, 0), 0, 0),
            "bag {bag}, slot 0"
        );
    }
    // -4 stays the token container's, refused (`0x5d748c`'s first case).
    assert_eq!(reads(&mut rig, -4, 1), ((0.0, 0), 0, 0), "bag -4");
}

/// The array holds 150 slots (`0x6e6c64`, `0x5d747e`): slot 150 is the last currency token's.
#[test]
fn the_player_array_ends_at_its_150th_slot() {
    let mut rig = rig_at(149);
    assert_eq!(reads(&mut rig, -3, 150), ((30.0, 1), 1, 7), "slot 150");
    assert_eq!(reads(&mut rig, -3, 151), ((0.0, 0), 0, 0), "slot 151");
}

/// `i32::MIN`'s `bag - 1` wraps past the bags (`0x5d73d7`, `0x5d742e`), and so does a bag below
/// the i32 range, which truncates to it (`0x88b9c0`).
#[test]
fn the_lowest_bag_id_is_refused() {
    let mut rig = rig_at(0);
    assert_eq!(
        reads(&mut rig, -2_147_483_648, 1),
        ((0.0, 0), 0, 0),
        "i32::MIN"
    );
    assert_eq!(
        reads(&mut rig, -10_000_000_000, 1),
        ((0.0, 0), 0, 0),
        "below the range"
    );
}

/// Through the array the bank bands need the banker too (`0x75439c`-`0x7543ba`): player slots 39
/// and 73 hold no item without one; 38, the backpack's last, and 74, the first buyback slot, do.
#[test]
fn the_player_arrays_bank_bands_read_only_with_a_banker() {
    for (slot, banked) in [
        (38, false),
        (39, true),
        (66, true),
        (67, true),
        (73, true),
        (74, false),
    ] {
        let mut rig = rig_at(slot);
        let lua = u32::from(slot) + 1;
        let closed = if banked {
            ((0.0, 0), 0, 0)
        } else {
            ((30.0, 1), 1, 7)
        };
        assert_eq!(
            reads(&mut rig, -3, lua),
            closed,
            "player slot {slot}, no banker"
        );
        rig.open_bank();
        assert_eq!(
            reads(&mut rig, -3, lua),
            ((30.0, 1), 1, 7),
            "player slot {slot}, a banker"
        );
    }
}

/// The verbs that move or use the item still find a player-array slot empty: picking up or
/// splitting `-3, 1` leaves the cursor empty, where the backpack's item goes up.
#[test]
fn picking_up_or_splitting_a_player_array_slot_takes_nothing() {
    let held = |rig: &mut Rig, call: &str| {
        rig.values(&format!(
            "(function() {call} local h = CursorHasItem() and 1 or 0 ClearCursor() return 0, h end)()"
        ))
        .1
    };
    let mut rig = rig_at(0);
    assert_eq!(
        held(&mut rig, "PickupContainerItem(-3, 1)"),
        0.0,
        "pick up -3, 1"
    );
    assert_eq!(
        held(&mut rig, "SplitContainerItem(-3, 1, 1)"),
        0.0,
        "split -3, 1"
    );
    let mut rig = rig_at(23);
    assert_eq!(
        held(&mut rig, "PickupContainerItem(0, 1)"),
        1.0,
        "the backpack's item"
    );
}

/// `GameTooltip:SetBagItem` resolves its own bags, the backpack and bags 1-11 (`0x62f4a1`-
/// `0x62f4b1`): a player-array bag answers nothing, where the backpack's item shows.
#[test]
fn the_tooltip_answers_nothing_for_a_player_array_bag() {
    let count = |rig: &mut Rig, bag: i64| {
        rig.values(&format!(
            "(function() local t = TT or CreateFrame(\"GameTooltip\", \"TT\") \
             t:SetOwner(UIParent or CreateFrame(\"Frame\"), \"ANCHOR_NONE\") \
             return 0, select(\"#\", t:SetBagItem({bag}, 1)) end)()"
        ))
        .1
    };
    let mut rig = rig_at(0);
    assert_eq!(count(&mut rig, -3), 0.0, "bag -3");
    assert_eq!(count(&mut rig, -5), 0.0, "bag -5");
    let mut rig = rig_at(23);
    assert!(count(&mut rig, 0) > 0.0, "the backpack's item");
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
