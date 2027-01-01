//! The client's equip slot check (`0x7082b0`) and the inventory-type slot table it reads
//! (`0xa2d288`).

use super::item_stats::{player_req, ItemTemplateView, ReqFields};

/// Inventory type to 0-based slot bits (`0xa2d288`): bit `slot` is set for each slot the type
/// fits.
pub const INVENTORY_TYPE_SLOTS: [u32; 29] = [
    0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 3072, 12288, 98304, 65536, 131072, 16384, 98304,
    7864320, 262144, 16, 98304, 98304, 65536, 0, 131072, 131072, 0, 131072,
];

/// One item's slot-check facts (`0x7082b0`): class, subclass and `InventoryType` off its
/// `Item.dbc` row (`0x7082dc`-`0x7082f6`), flags off its cached record (`0x708364`, `0x70838e`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EquipFacts {
    pub class: u32,
    pub subclass: u32,
    pub inventory_type: u32,
    pub flags: u32,
    /// Both the `Item.dbc` row and the cached record are present; either missing answers no slot
    /// (`0x7082d8`, `0x7082e4`, `0x7082ec`, `0x7082fe`).
    pub known: bool,
    /// The item object is a container holding at least one item (`0x6d4a2f`-`0x6d4a64`).
    pub container_items: bool,
}

impl EquipFacts {
    /// Stand-in for the slot table's every non-weapon class: an inventory type with class,
    /// subclass and flags 0.
    pub const fn inventory(inventory_type: u32) -> Self {
        Self {
            class: 0,
            subclass: 0,
            inventory_type,
            flags: 0,
            known: true,
            container_items: false,
        }
    }

    /// Facts a test or fixture states directly: the `Item.dbc` row's three values and the cached
    /// record's flags.
    pub const fn new(class: u32, subclass: u32, inventory_type: u32, flags: u32) -> Self {
        Self {
            class,
            subclass,
            inventory_type,
            flags,
            known: true,
            container_items: false,
        }
    }

    /// Set whether the item object is a non-empty container (`0x6d4a2f`-`0x6d4a64`).
    pub const fn container_with_items(mut self, yes: bool) -> Self {
        self.container_items = yes;
        self
    }
}

/// One equip-bypass spell's fields (`0x7083f7`-`0x708485`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EquipBypass {
    pub item_class: i32,
    pub subclass_mask: u32,
    pub inventory_type_mask: u32,
}

/// Whether an equip-bypass spell's fields allow item `class`/`subclass` in 0-based `slot`
/// (`0x7083f7`-`0x708485`): its class matches, its subclass bit is set, and one inventory type it
/// names carries `slot` in the table.
pub fn equip_bypass_matches(spell: EquipBypass, class: u32, subclass: u32, slot: u32) -> bool {
    if i64::from(spell.item_class) != i64::from(class) {
        return false;
    }
    if spell.subclass_mask & 1u32.wrapping_shl(subclass) == 0 {
        return false;
    }
    (0..INVENTORY_TYPE_SLOTS.len()).any(|inv| {
        spell.inventory_type_mask & 1u32.wrapping_shl(inv as u32) != 0
            && INVENTORY_TYPE_SLOTS[inv] & 1u32.wrapping_shl(slot) != 0
    })
}

/// `0x5e9250`'s mask walk: `single` is chosen once for both masks (`0x5e92ef`, `0x5e92fd`), a race
/// row with flags bit 0 is skipped (`0x5e9320`); a one-bit mask refuses a named row of another id
/// (`0x5e9349`, `0x5e93a1`), else a many-bit mask passes when every considered row is named or the
/// player's own is (`0x5e945d`, `0x5e94d2`, `0x5e9535`).
fn mask_admits(
    mask: u32,
    player: u32,
    single: bool,
    rows: impl Iterator<Item = (u32, bool)>,
) -> bool {
    let (mut all_named, mut matched, mut mismatched) = (true, false, false);
    for (id, considered) in rows {
        if !considered {
            continue;
        }
        let named = mask & 1u32.wrapping_shl(id.wrapping_sub(1)) != 0;
        if single {
            if named && id != player {
                mismatched = true;
            }
        } else if !named {
            all_named = false;
        } else if id == player {
            matched = true;
        }
    }
    if single {
        !mismatched
    } else {
        all_named || matched
    }
}

/// [`mask_admits`] over `ChrRaces.dbc` rows `(id, flags)` (`0x5e9303`, `0x5e9463`).
pub fn race_mask_admits(
    mask: u32,
    player: u32,
    single: bool,
    rows: impl Iterator<Item = (u32, u32)>,
) -> bool {
    mask_admits(
        mask,
        player,
        single,
        rows.map(|(id, flags)| (id, flags & 1 == 0)),
    )
}

/// [`mask_admits`] over `ChrClasses.dbc` row ids (`0x5e935c`, `0x5e94db`).
pub fn class_mask_admits(
    mask: u32,
    player: u32,
    single: bool,
    classes: impl Iterator<Item = u32>,
) -> bool {
    mask_admits(mask, player, single, classes.map(|id| (id, true)))
}

/// The equip-slot usability check (`0x5e9250`) for the cached record `v` in 0-based `slot`: the
/// active player, level, proficiency, the off-hand dual-wield test for types 13 and 22, the race
/// and class masks and reputation; required skill, spell, honor rank and city rank are not read.
pub fn can_equip_in_slot(v: &ItemTemplateView, slot: u32, req: &impl ReqFields) -> bool {
    if !req.has_player() {
        return false;
    }
    // `0x5e9284`-`0x5e9298`: a required level of 2 or more over the player's refuses.
    if v.required_level > 1 && v.required_level > req.level() {
        return false;
    }
    // `0x5e929a`-`0x5e92b7`: a class below 17's known proficiency must carry the subclass bit.
    if v.class < 17 {
        if let Some(mask) = req.proficiency(v.class) {
            if mask != 0 && mask & 1u32.wrapping_shl(v.subclass) == 0 {
                return false;
            }
        }
    }
    // `0x5e92b9`-`0x5e92d5`: one-handers and off-hand weapons need Dual Wield in the off hand.
    if slot == 0x10 && matches!(v.inventory_type, 13 | 22) && !req.can_dual_wield() {
        return false;
    }
    // `0x5e92df`-`0x5e9539`: the one-bit walk runs only when both masks are zero or one bit
    // (`0x5e92ef`, `0x5e92fd`), else both take the many-bit walk (`0x5e93b9`).
    let (race_mask, class_mask) = (v.allowable_race as u32, v.allowable_class as u32);
    let single =
        race_mask & race_mask.wrapping_sub(1) == 0 && class_mask & class_mask.wrapping_sub(1) == 0;
    if !req.race_admits(race_mask, req.race_id(), single) {
        return false;
    }
    if !req.class_admits(class_mask, req.class_id(), single) {
        return false;
    }
    // `0x5e953b`-`0x5e9555`: reputation alone; no required-skill, spell, honor or city-rank leg.
    if v.required_rep_faction != 0
        && u32::from(req.rep_rank(v.required_rep_faction)) < v.required_rep_rank
    {
        return false;
    }
    true
}

/// The equip slot check (`0x7082b0`): 0-based `slot` (-1 is the ammo slot), `has_relic_slot` the
/// class's `ChrClasses` flag `0x8`, and `bypass` whether a known equip-bypass spell allows
/// `class`/`subclass` in that slot.
pub fn can_go_in_slot(
    facts: EquipFacts,
    slot: i32,
    has_relic_slot: bool,
    bypass: &dyn Fn(u32, u32, u32) -> bool,
) -> bool {
    if !facts.known {
        return false;
    }
    let table = INVENTORY_TYPE_SLOTS
        .get(facts.inventory_type as usize)
        .copied()
        .unwrap_or(0);
    if slot == -1 {
        return facts.class == 6;
    }
    if slot == 0x11 {
        if has_relic_slot != (facts.inventory_type == 28) {
            return false;
        }
        return table & 1u32.wrapping_shl(0x11) != 0;
    }
    if (slot == 0x0f || slot == 0x10) && facts.class == 2 {
        if slot == 0x10 {
            if facts.inventory_type != 17 && facts.inventory_type != 21 {
                return table & 1u32.wrapping_shl(0x10) != 0;
            }
        } else if facts.inventory_type != 22 {
            return table & 1u32.wrapping_shl(0x0f) != 0;
        }
        if facts.flags & 0x4000_0000 != 0 || facts.subclass == 13 {
            return false;
        }
        return bypass(facts.class, facts.subclass, slot as u32);
    }
    if slot >= 0x17 {
        return true;
    }
    table & 1u32.wrapping_shl(slot as u32) != 0
}

/// [`can_go_in_slot`] for `facts` in 0-based `slot`, reading the live player's class relic flag
/// and known bypass spells (`0x7082b0`).
pub(crate) fn item_can_go_in_slot(facts: EquipFacts, slot: i32) -> bool {
    let req = player_req();
    let has_relic_slot = req.class_flags() & 0x8 != 0;
    can_go_in_slot(facts, slot, has_relic_slot, &|class, subclass, slot| {
        req.equip_bypass(class, subclass, slot)
    })
}

/// The slot validation (`0x6d4a00`): a non-empty container fits only the bag slots (0-based
/// 19..=22) and the bank-bag slots (67..=73), then [`item_can_go_in_slot`].
pub(crate) fn item_fits_slot(facts: EquipFacts, slot: i32) -> bool {
    if facts.container_items && !(19..=22).contains(&slot) && !(67..=73).contains(&slot) {
        return false;
    }
    item_can_go_in_slot(facts, slot)
}

/// A cursor item's facts for the slot validation: the `Item.dbc` row and cached record read by
/// entry at the call (`0x7082d3`, `0x7082dc`-`0x7082f6`) and its object's contents counted at the
/// call (`0x6d4a54`, `0x6d4a25`); with no view lent the item's carried facts stand.
fn cursor_facts(model: &super::Model, item: &super::CursorItem) -> EquipFacts {
    let stored = item.equip;
    let mut facts = match super::read_live(|l| l.item_equip_facts(item.item_id)) {
        Some(Some(Some(f))) => f,
        Some(Some(None)) => fixture_template(model, item.item_id).unwrap_or_default(),
        _ => fixture_template(model, item.item_id).unwrap_or(stored),
    };
    facts.container_items = if item.guid == 0 {
        stored.container_items
    } else {
        match super::read_live(|l| l.item_object_container_items(item.guid)) {
            Some(Some(Some(has))) => has,
            // The held item's object is not in the world: no slot validation (`0x6d4a25`-`0x6d4a2c`).
            Some(Some(None)) => return EquipFacts::default(),
            _ => stored.container_items,
        }
    };
    facts
}

/// The item record `entry`'s four equip fields a fixture staged, `None` outside test builds.
#[cfg(any(test, feature = "fixtures"))]
fn fixture_template(model: &super::Model, entry: u32) -> Option<EquipFacts> {
    model
        .item_templates
        .get(&entry)
        .map(|v| EquipFacts::new(v.class, v.subclass, v.inventory_type, v.flags))
}

#[cfg(not(any(test, feature = "fixtures")))]
fn fixture_template(_model: &super::Model, _entry: u32) -> Option<EquipFacts> {
    None
}

/// The slot validation (`0x6d4a00`) for the cursor item `item` in 0-based `slot`, its record and object read at the call.
pub(crate) fn cursor_fits_slot(model: &super::Model, item: &super::CursorItem, slot: i32) -> bool {
    item_fits_slot(cursor_facts(model, item), slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::PlayerReqState;

    /// Titan's Grip (`0x7082b0` bypass list): class 2, subclass mask `0xa1b3`, inventory types
    /// 21 and 22 whose table rows carry both hands.
    fn titans_grip() -> EquipBypass {
        EquipBypass {
            item_class: 2,
            subclass_mask: 0xa1b3,
            inventory_type_mask: (1 << 21) | (1 << 22),
        }
    }

    fn fits(facts: EquipFacts, slot: i32, spells: Option<EquipBypass>) -> bool {
        let bypass = |class: u32, subclass: u32, slot: u32| {
            spells.is_some_and(|s| equip_bypass_matches(s, class, subclass, slot))
        };
        can_go_in_slot(facts, slot, false, &bypass)
    }

    #[test]
    fn the_equip_slot_check_matches_the_reference_matrix() {
        let sword = EquipFacts::new(2, 7, 13, 0);
        let sword_main = EquipFacts::new(2, 7, 21, 0);
        let sword_off = EquipFacts::new(2, 7, 22, 0);
        let two_hand = EquipFacts::new(2, 8, 17, 0);
        let polearm = EquipFacts::new(2, 6, 17, 0);
        let staff = EquipFacts::new(2, 10, 17, 0);
        let fist_main = EquipFacts::new(2, 13, 21, 0);
        let fist_off = EquipFacts::new(2, 13, 22, 0);
        let flagged = EquipFacts::new(2, 8, 17, 0x4000_0000);
        let shield = EquipFacts::new(4, 6, 14, 0);
        let held = EquipFacts::new(4, 0, 23, 0);
        let tg = Some(titans_grip());
        // Every item for both hands: without the spell, with it, and with it unlearned.
        for (name, facts, plain, grip) in [
            ("one-hander", sword, (true, true), (true, true)),
            ("two-handed sword", two_hand, (true, false), (true, true)),
            (
                "main-hand sword (type 21)",
                sword_main,
                (true, false),
                (true, true),
            ),
            (
                "off-hand weapon (type 22)",
                sword_off,
                (false, true),
                (true, true),
            ),
            ("polearm", polearm, (true, false), (true, false)),
            ("staff", staff, (true, false), (true, false)),
            (
                "fist weapon (type 21)",
                fist_main,
                (true, false),
                (true, false),
            ),
            (
                "fist weapon (type 22)",
                fist_off,
                (false, true),
                (false, true),
            ),
            ("flag 0x40000000", flagged, (true, false), (true, false)),
            ("shield", shield, (false, true), (false, true)),
            ("held off-hand", held, (false, true), (false, true)),
        ] {
            let main = 0x0f;
            let off = 0x10;
            assert_eq!(
                (fits(facts, main, None), fits(facts, off, None)),
                plain,
                "{name} without the spell"
            );
            assert_eq!(
                (fits(facts, main, tg), fits(facts, off, tg)),
                grip,
                "{name} with Titan's Grip"
            );
            assert_eq!(
                (fits(facts, main, None), fits(facts, off, None)),
                plain,
                "{name} after unlearning it"
            );
        }
    }

    /// A bypass spell counts only when its first effect is 155, its class and subclass fit, and
    /// one inventory type it names carries a hand in the table.
    #[test]
    fn a_bypass_spell_that_names_no_hand_or_another_class_opens_nothing() {
        let two_hand = EquipFacts::new(2, 8, 17, 0);
        let no_hand = EquipBypass {
            item_class: 2,
            subclass_mask: 0xa1b3,
            inventory_type_mask: 1 << 5,
        };
        let other_class = EquipBypass {
            item_class: 4,
            subclass_mask: 0xa1b3,
            inventory_type_mask: (1 << 21) | (1 << 22),
        };
        let other_subclass = EquipBypass {
            item_class: 2,
            subclass_mask: 1 << 6,
            inventory_type_mask: (1 << 21) | (1 << 22),
        };
        for (name, spell) in [
            ("no hand named", no_hand),
            ("another class", other_class),
            ("another subclass", other_subclass),
        ] {
            assert!(!fits(two_hand, 0x10, Some(spell)), "{name} opens nothing");
        }
    }

    /// `0x5e9250`'s dual-wield leg: one-handers (type 13) and off-hand weapons (type 22) need a
    /// dual-wield spell in the off-hand slot alone (`0x5e92b9`-`0x5e92d5`).
    #[test]
    fn the_equip_usable_check_gates_one_and_off_hand_weapons_on_dual_wield() {
        let item = |inv| ItemTemplateView {
            class: 2,
            subclass: 7,
            inventory_type: inv,
            allowable_class: -1,
            allowable_race: -1,
            ..Default::default()
        };
        let req = |dual| PlayerReqState {
            level: 60,
            class_id: 1,
            race_id: 1,
            can_dual_wield: dual,
            ..Default::default()
        };
        for inv in [13u32, 22] {
            assert!(
                !can_equip_in_slot(&item(inv), 0x10, &req(false)),
                "type {inv} off hand without Dual Wield"
            );
            assert!(
                can_equip_in_slot(&item(inv), 0x10, &req(true)),
                "type {inv} off hand with Dual Wield"
            );
            assert!(
                can_equip_in_slot(&item(inv), 0x0f, &req(false)),
                "type {inv} main hand needs no spell"
            );
        }
        for inv in [14u32, 17, 21, 23] {
            assert!(
                can_equip_in_slot(&item(inv), 0x10, &req(false)),
                "type {inv} takes no dual-wield gate"
            );
        }
    }

    /// `0x5e9250` reads level, proficiency, race/class masks and reputation; required skill,
    /// spell, honor rank and city rank are not among its legs (`0x5e956b` ends it).
    #[test]
    fn the_equip_usable_check_ignores_skill_spell_and_rank_requirements() {
        let item = ItemTemplateView {
            class: 2,
            subclass: 7,
            inventory_type: 13,
            allowable_class: -1,
            allowable_race: -1,
            required_level: 60,
            required_skill: 197,
            required_skill_rank: 300,
            required_spell: 1234,
            required_honor_rank: 5,
            required_city_rank: 3,
            ..Default::default()
        };
        let req = PlayerReqState {
            level: 60,
            class_id: 1,
            race_id: 1,
            can_dual_wield: true,
            ..Default::default()
        };
        assert!(
            can_equip_in_slot(&item, 0x10, &req),
            "the four unused legs do not refuse"
        );
        assert!(
            !can_equip_in_slot(
                &ItemTemplateView {
                    required_level: 61,
                    ..item.clone()
                },
                0x0f,
                &req
            ),
            "level"
        );
        assert!(
            !can_equip_in_slot(
                &ItemTemplateView {
                    required_rep_faction: 72,
                    required_rep_rank: 5,
                    ..item.clone()
                },
                0x0f,
                &req
            ),
            "reputation"
        );
        let mut low_prof = req.clone();
        low_prof.proficiency.insert(2, 1 << 6);
        assert!(
            !can_equip_in_slot(&item, 0x0f, &low_prof),
            "proficiency subclass bit"
        );
        let mut wrong_race = req.clone();
        wrong_race.race_rows = vec![(1, 0), (2, 0)];
        wrong_race.race_id = 2;
        assert!(
            !can_equip_in_slot(
                &ItemTemplateView {
                    allowable_race: 1,
                    ..item.clone()
                },
                0x0f,
                &wrong_race
            ),
            "race mask"
        );
        // A race row with flags bit 0 set is skipped (`0x5e9320`), but class mask -1 is many bits,
        // so both masks take the many-bit walk (`0x5e92ef`, `0x5e92fd`): race 2 is unnamed and
        // refuses (`0x5e94d2`).
        wrong_race.race_rows = vec![(1, 1), (2, 0)];
        wrong_race.class_rows = vec![1, 2];
        assert!(!can_equip_in_slot(
            &ItemTemplateView {
                allowable_race: 1,
                ..item.clone()
            },
            0x0f,
            &wrong_race
        ));
        // Both masks one bit: the skipped row names nothing, so it refuses nothing (`0x5e9320`).
        assert!(can_equip_in_slot(
            &ItemTemplateView {
                allowable_race: 1,
                allowable_class: 1,
                ..item.clone()
            },
            0x0f,
            &wrong_race
        ));
        // Mask 0 beside -1: the many-bit walk names no row of that table (`0x5e94d2`, `0x5e9535`).
        for mask_zero in [
            ItemTemplateView {
                allowable_race: 0,
                ..item.clone()
            },
            ItemTemplateView {
                allowable_class: 0,
                ..item.clone()
            },
        ] {
            assert!(
                !can_equip_in_slot(&mask_zero, 0x0f, &wrong_race),
                "mask 0 beside -1"
            );
        }
        // Mask 0 in both: the one-bit walk has no named row to refuse (`0x5e9349`, `0x5e93a1`).
        assert!(can_equip_in_slot(
            &ItemTemplateView {
                allowable_race: 0,
                allowable_class: 0,
                ..item
            },
            0x0f,
            &wrong_race
        ));
    }

    /// The slot table and the relic equality answer as the client's fixed masks do.
    #[test]
    fn the_table_and_the_relic_flag_answer_as_before() {
        // Head, neck, shirt, chest and robe, fingers, trinkets, back, tabard.
        for (inv, slots) in [
            (1u32, vec![0]),
            (2, vec![1]),
            (4, vec![3]),
            (5, vec![4]),
            (20, vec![4]),
            (11, vec![10, 11]),
            (12, vec![12, 13]),
            (16, vec![14]),
            (19, vec![18]),
        ] {
            for slot in 0..23 {
                assert_eq!(
                    fits(EquipFacts::inventory(inv), slot, None),
                    slots.contains(&slot),
                    "inventory type {inv}, slot {slot}"
                );
            }
        }
        // A shield and a held item are off-hand only.
        for inv in [14u32, 23] {
            assert!(!fits(EquipFacts::inventory(inv), 0x0f, None));
            assert!(fits(EquipFacts::inventory(inv), 0x10, None));
        }
        // A bag fills the four bag slots (0-based 19..22).
        let bag = EquipFacts::new(1, 0, 18, 0);
        for slot in 0..23 {
            assert_eq!(
                fits(bag, slot, None),
                (19..=22).contains(&slot),
                "bag slot {slot}"
            );
        }
        // The ammo slot (-1) takes class 6 (projectile) alone.
        assert!(fits(EquipFacts::new(6, 0, 24, 0), -1, None));
        assert!(!fits(bag, -1, None));
        // From 0-based slot 23 up everything fits, the bank bag slots 67..73 included.
        for slot in [23, 67, 73] {
            assert!(fits(bag, slot, None), "slot {slot}");
            assert!(
                fits(EquipFacts::new(4, 6, 14, 0), slot, None),
                "slot {slot}"
            );
        }
        // Ranged: a relic class takes INVSLOT 17 for a relic and nothing else; everyone else the
        // three ranged weapon types only.
        let relic = EquipFacts::new(4, 0, 28, 0);
        let ranged = |inv| EquipFacts::new(2, 2, inv, 0);
        let bypass = |_: u32, _: u32, _: u32| false;
        assert!(
            !can_go_in_slot(EquipFacts::default(), 0x17, false, &bypass),
            "an uncached record answers no slot"
        );
        assert!(can_go_in_slot(relic, 0x11, true, &bypass));
        for inv in [15u32, 25, 26] {
            assert!(!can_go_in_slot(ranged(inv), 0x11, true, &bypass));
            assert!(can_go_in_slot(ranged(inv), 0x11, false, &bypass));
        }
        assert!(!can_go_in_slot(relic, 0x11, false, &bypass));
    }
}
