//! The equip slot check through the verbs and the dressing room, on item objects, records and known
//! spells as the client holds them (`0x7082b0`).

use std::collections::{BTreeSet, HashMap};

use benilla_formats::{SpellCatalog, SpellDisplay};
use benilla_protocol::field::{
    player_visible_item_entry_field, FIELD_CONTAINER_NUM_SLOTS, FIELD_CONTAINER_SLOT_1,
    FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE, FIELD_PLAYER_BANK_SLOT_1, FIELD_PLAYER_BYTES,
    FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_KEYRING_SLOT_1, FIELD_UNIT_BYTES_0,
    FIELD_UNIT_DISPLAYID, FIELD_UNIT_LEVEL, FIELD_UNIT_NATIVEDISPLAYID,
};
use benilla_protocol::messages::{ItemInfo, ObjectFields};
use benilla_ui::script::{DressUpIntent, LiveState, UiScript};
use bevy::prelude::*;

use crate::items::{test_spawn_item, test_template, Items};
use crate::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};
use crate::ui_action::{PlayerActions, Spells};
use crate::ui_script::live::{with_live_world, with_world_view};

/// Titan's Grip, as `Spell.dbc` ships it: first effect 155, weapons, types 21 and 22.
const TITANS_GRIP: u32 = 46917;
/// A dual-wield spell: first effect 40.
const DUAL_WIELD: u32 = 674;
const ME: u64 = 0x42;
/// The array index of backpack slot 1, behind the 23 worn and bag slots.
const PACK: u8 = 23;
const MAIN: u8 = 15;
const OFF: u8 = 16;

/// An item's `(class, subclass, InventoryType, flags)`.
type Kind = (u32, u32, u32, u32);

const GREATSWORD: Kind = (2, 8, 17, 0);
const MAIN_SWORD: Kind = (2, 7, 21, 0);
const OFF_SWORD: Kind = (2, 7, 22, 0);
const ONE_HANDER: Kind = (2, 7, 13, 0);
const SHIELD: Kind = (4, 6, 14, 0);
const BOW: Kind = (2, 2, 15, 0);

fn guid(entry: u32) -> u64 {
    0x4000_0000_0000_0000 | u64::from(entry)
}

fn record(entry: u32, kind: Kind) -> ItemInfo {
    ItemInfo {
        class: kind.0,
        subclass: kind.1,
        inventory_type: kind.2,
        flags: kind.3,
        display_info_id: entry * 10,
        ..test_template(&format!("Item {entry}"))
    }
}

/// The `Item.dbc` row `kind` names: class, subclass and `InventoryType`.
fn dbc_row(kind: Kind) -> benilla_formats::ItemDbcRow {
    benilla_formats::ItemDbcRow {
        class: kind.0 as u8,
        subclass: kind.1 as u8,
        inventory_type: kind.2 as u8,
        ..Default::default()
    }
}

/// Put `entry`'s `Item.dbc` row in the world, as the loaded catalog holds it.
fn add_row(app: &mut App, entry: u32, kind: Kind) {
    if app
        .world()
        .get_resource::<crate::entities::ItemDisplays>()
        .is_none()
    {
        app.insert_resource(crate::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        ));
    }
    app.world_mut()
        .resource_mut::<crate::entities::ItemDisplays>()
        .item_dbc
        .insert(entry, dbc_row(kind));
}

/// A spell's `(effects, item class, subclass mask, inventory-type mask)`.
type SpellRow = ([u32; 3], i32, u32, u32);

fn spell((effects, class, subclasses, types): SpellRow) -> SpellDisplay {
    SpellDisplay {
        effects,
        equipped_item_class: class,
        equipped_item_subclass_mask: subclasses,
        equipped_item_inventory_type_mask: types,
        ..Default::default()
    }
}

const BOTH_HANDS: u32 = 1 << 21 | 1 << 22;

struct Hands {
    app: App,
    rx: crossbeam_channel::Receiver<ClientCommand>,
}

impl Hands {
    /// Our level-80 warrior holding each `(array slot, entry, kind)`, its records cached and a bare VM.
    fn holding(held: &[(u8, u32, Kind)]) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<crate::pending_item_ops::PendingItemOps>()
            .init_resource::<crate::ui_bind_confirm::PendingEquips>()
            .init_resource::<crate::ui_bind_confirm::PendingBindOnUse>()
            .init_resource::<Items>()
            .init_resource::<crate::names::NameCache>()
            .init_resource::<crate::net::GuidIndex>()
            .init_resource::<crate::ui_dressup::DressUpRooms>()
            .init_resource::<PlayerActions>()
            .insert_resource(crate::net::SelfGuid(Some(ME)))
            .insert_resource(NetCommands(tx));
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (TITANS_GRIP, spell(([155, 0, 0], 2, 0xa1b3, BOTH_HANDS))),
            (DUAL_WIELD, spell(([40, 0, 0], -1, 0, 0))),
        ]));
        app.insert_resource(spells);
        let mut fields = vec![
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_BYTES_0, 1 | 1 << 8),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_PLAYER_BYTES, 3 | 4 << 8),
            (FIELD_UNIT_DISPLAYID, 49),
            (FIELD_UNIT_NATIVEDISPLAYID, 49),
        ];
        for &(slot, entry, _) in held {
            let at = FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(slot);
            fields.push((at, guid(entry) as u32));
            fields.push((at + 1, (guid(entry) >> 32) as u32));
            if slot < 19 {
                fields.push((player_visible_item_entry_field(slot), entry));
            }
        }
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                crate::net::Guid(ME),
                ObjectStore(ObjectFields::from_pairs(&fields)),
            ))
            .id();
        let mut index = app.world_mut().resource_mut::<crate::net::GuidIndex>();
        index.0.insert(ME, me);
        for &(_, entry, kind) in held {
            let fields =
                ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, 0x3), (FIELD_OBJECT_ENTRY, entry)]);
            test_spawn_item(app.world_mut(), guid(entry), fields, false);
            app.world_mut()
                .resource_mut::<Items>()
                .insert_template(entry, Some(record(entry, kind)));
            add_row(&mut app, entry, kind);
        }
        app.insert_non_send_resource(UiScript::new().unwrap());
        Self { app, rx }
    }

    fn know(&mut self, spells: &[u32]) {
        let known: BTreeSet<u32> = spells.iter().copied().collect();
        self.app.world_mut().resource_mut::<PlayerActions>().spells = known;
    }

    fn lua(&mut self, chunk: &str) {
        with_live_world(self.app.world_mut(), |s| s.run(chunk).unwrap()).unwrap();
    }

    fn eval(&mut self, chunk: &str) -> String {
        with_live_world(self.app.world_mut(), |s| s.eval::<String>(chunk).unwrap()).unwrap()
    }

    /// The held item's entry and equip facts.
    fn cursor_item(&self) -> Option<benilla_ui::script::CursorItem> {
        self.app
            .world()
            .non_send_resource::<UiScript>()
            .cursor_item()
    }

    /// `CursorCanGoInSlot` of the main and the off hand for the held item.
    fn hands(&mut self) -> (bool, bool) {
        let answer = self.eval(
            "return (CursorCanGoInSlot(16) and 'M' or '') .. (CursorCanGoInSlot(17) and 'O' or '')",
        );
        (answer.contains('M'), answer.contains('O'))
    }

    /// The commands sent since the last look, asks for records apart.
    fn sent(&mut self) -> Vec<String> {
        self.rx
            .try_iter()
            .filter(|c| !matches!(c, ClientCommand::ItemQuery { .. }))
            .map(|c| format!("{c:?}"))
            .collect()
    }
}

/// Every weapon kind held from the backpack asks each hand with the spells known at the call: none, Titan's Grip, none again with the item still held (`0x708344`-`0x7084ce`).
#[test]
fn a_held_item_asks_each_hand_with_the_spells_known_now() {
    const BARRED: u32 = 0x4000_0000;
    const MAIN_ONLY: (bool, bool) = (true, false);
    const OFF_ONLY: (bool, bool) = (false, true);
    const BOTH: (bool, bool) = (true, true);
    for (name, kind, plain, grip) in [
        ("two-handed sword", GREATSWORD, MAIN_ONLY, BOTH),
        ("two-handed axe", (2, 1, 17, 0), MAIN_ONLY, BOTH),
        ("main-hand sword", MAIN_SWORD, MAIN_ONLY, BOTH),
        ("off-hand sword", OFF_SWORD, OFF_ONLY, BOTH),
        ("polearm", (2, 6, 17, 0), MAIN_ONLY, MAIN_ONLY),
        ("staff", (2, 10, 17, 0), MAIN_ONLY, MAIN_ONLY),
        ("main-hand fist", (2, 13, 21, 0), MAIN_ONLY, MAIN_ONLY),
        ("off-hand fist", (2, 13, 22, 0), OFF_ONLY, OFF_ONLY),
        (
            "flagged two-hander",
            (2, 8, 17, BARRED),
            MAIN_ONLY,
            MAIN_ONLY,
        ),
        (
            "flagged main-hand",
            (2, 7, 21, BARRED),
            MAIN_ONLY,
            MAIN_ONLY,
        ),
        ("flagged off-hand", (2, 7, 22, BARRED), OFF_ONLY, OFF_ONLY),
        ("other flags", (2, 8, 17, !BARRED), MAIN_ONLY, BOTH),
        ("one-hander", ONE_HANDER, BOTH, BOTH),
        ("one-handed fist", (2, 13, 13, BARRED), BOTH, BOTH),
        ("shield", SHIELD, OFF_ONLY, OFF_ONLY),
        ("held item", (4, 0, 23, 0), OFF_ONLY, OFF_ONLY),
        // Another class in a hand reads the table row whole, no spell asked (`0x708348`).
        ("two-hander of another class", (4, 8, 17, 0), BOTH, BOTH),
        ("off-hand of another class", (4, 7, 22, BARRED), BOTH, BOTH),
    ] {
        let mut h = Hands::holding(&[(PACK, 300, kind)]);
        h.lua("PickupContainerItem(0, 1)");
        assert_eq!(h.hands(), plain, "{name}, no spell");
        h.know(&[DUAL_WIELD]);
        assert_eq!(h.hands(), plain, "{name}, dual wield alone");
        h.know(&[DUAL_WIELD, TITANS_GRIP]);
        assert_eq!(h.hands(), grip, "{name}, Titan's Grip");
        h.know(&[]);
        assert_eq!(h.hands(), plain, "{name}, unlearned");
        assert_eq!(h.eval("return tostring(CursorHasItem())"), "1", "{name}");
    }
}

/// A known spell opens the other hand by its first effect, item class, subclass bit and the slots its inventory types name, never by the item's own type (`0x6e7c46`, `0x7083f7`-`0x708485`); the walk goes on past one that fails (`0x70849f`).
#[test]
fn a_known_spell_opens_a_hand_by_its_own_masks_alone() {
    let greatsword = |spells: &[SpellRow]| opened(GREATSWORD, spells);
    let fits = ([155, 0, 0], 2, 1 << 8, 1 << 21);
    assert_eq!(greatsword(&[fits]), (true, true));
    for (name, s) in [
        ("effect second", ([6, 155, 0], 2, 1 << 8, 1 << 21)),
        ("effect third", ([6, 0, 155], 2, 1 << 8, 1 << 21)),
        ("another effect", ([40, 0, 0], 2, 1 << 8, 1 << 21)),
        ("no hand named", ([155, 0, 0], 2, 1 << 8, 1 << 1 | 1 << 15)),
        ("no type named", ([155, 0, 0], 2, 1 << 8, 0)),
        ("another class", ([155, 0, 0], 4, 1 << 8, 1 << 21)),
        ("any class", ([155, 0, 0], -1, 1 << 8, 1 << 21)),
        ("another subclass", ([155, 0, 0], 2, 1 << 7, 1 << 21)),
    ] {
        assert_eq!(greatsword(&[s]), (true, false), "{name}");
        assert_eq!(
            greatsword(&[s, fits]),
            (true, true),
            "{name}, then one that fits"
        );
    }
    // A shield's type names the off hand alone: a two-hander's other hand, not an off-hand sword's.
    let shield_type = ([155, 0, 0], 2, 1 << 7 | 1 << 8, 1 << 14);
    assert_eq!(greatsword(&[shield_type]), (true, true));
    assert_eq!(opened(OFF_SWORD, &[shield_type]), (false, true));
    // The table's last row read is type 28's, the ranged slot; types past it are not asked.
    let past = ([155, 0, 0], 2, 1 << 8, 1 << 28 | 1 << 29 | 1 << 31);
    assert_eq!(greatsword(&[past]), (true, false));
}

/// The hands `kind` takes with `spells` known, by id from 1.
fn opened(kind: Kind, spells: &[SpellRow]) -> (bool, bool) {
    let mut h = Hands::holding(&[(PACK, 300, kind)]);
    let rows = (1u32..).zip(spells.iter().map(|&s| spell(s)));
    h.app.world_mut().resource_mut::<Spells>().catalog =
        SpellCatalog::from_displays(rows.collect());
    let ids: Vec<u32> = (1..=spells.len() as u32).collect();
    h.know(&ids);
    h.lua("PickupContainerItem(0, 1)");
    h.hands()
}

/// A two-hander dropped on the off hand swaps into it only with the spell (`0x5e8991`, `0x51a4a5`), else the server picks its slot (`0x5e89f3`, `0x51a51a`), the main hand holding another two-hander or not.
#[test]
fn a_two_hander_dropped_on_the_off_hand_swaps_only_with_the_spell() {
    let swap = "SwapInvItem { src_slot: 23, dst_slot: 16 }";
    let auto = "AutoEquipItem { bag_index: 255, slot: 23 }";
    let pack = (PACK, 300, GREATSWORD);
    for held in [vec![pack], vec![pack, (MAIN, 301, GREATSWORD)]] {
        for verb in ["PickupInventoryItem(17)", "EquipCursorItem(17)"] {
            for (spells, sent) in [(&[TITANS_GRIP][..], swap), (&[], auto)] {
                let mut h = Hands::holding(&held);
                h.know(spells);
                h.lua("PickupContainerItem(0, 1)");
                h.lua(verb);
                assert_eq!(h.sent(), [sent], "{verb}, {spells:?}");
            }
        }
    }
    // The worn two-hander moved across the hands.
    for (spells, sent) in [
        (
            &[TITANS_GRIP][..],
            vec!["SwapInvItem { src_slot: 15, dst_slot: 16 }"],
        ),
        (&[], vec![]),
    ] {
        let mut h = Hands::holding(&[(MAIN, 301, GREATSWORD)]);
        h.know(spells);
        h.lua("PickupInventoryItem(16) PickupInventoryItem(17)");
        assert_eq!(h.sent(), sent, "{spells:?}");
        assert_eq!(h.eval("return tostring(CursorHasItem())"), "nil");
    }
}

/// `GetInventoryItemsForSlot` lists the worn and the carried two-handers for the off hand, and an off-hand sword for the main, only with the spell (`0x5e974c`, `0x5e97d5`), at their own locations.
#[test]
fn the_flyout_lists_the_other_hands_weapons_only_with_the_spell() {
    let mut h = Hands::holding(&[
        (MAIN, 301, GREATSWORD),
        (PACK, 300, GREATSWORD),
        (PACK + 1, 302, OFF_SWORD),
        (PACK + 2, 303, (2, 10, 17, 0)),
        (PACK + 3, 304, SHIELD),
    ]);
    let list = |h: &mut Hands, slot: u32| {
        h.eval(&format!(
            "local out = {{}} for at, id in pairs(GetInventoryItemsForSlot({slot})) do \
             out[#out + 1] = format('%x=%d', at, id) end table.sort(out) return table.concat(out, ' ')"
        ))
    };
    let plain = ["100010=301 300001=300 300003=303", "300004=304"];
    assert_eq!([list(&mut h, 16), list(&mut h, 17)], plain);
    // Titan's Grip opens the off hand to two-handers; the off-hand sword still needs Dual Wield
    // (`0x5e92b9`-`0x5e92d5`).
    h.know(&[TITANS_GRIP]);
    assert_eq!(
        [list(&mut h, 16), list(&mut h, 17)],
        [
            "100010=301 300001=300 300002=302 300003=303",
            "100010=301 300001=300 300004=304",
        ]
    );
    h.know(&[TITANS_GRIP, DUAL_WIELD]);
    assert_eq!(
        [list(&mut h, 16), list(&mut h, 17)],
        [
            "100010=301 300001=300 300002=302 300003=303",
            "100010=301 300001=300 300002=302 300004=304",
        ]
    );
    h.know(&[]);
    assert_eq!([list(&mut h, 16), list(&mut h, 17)], plain);
}

/// A pane's entries in the main and the off hand after `steps`: `dress` rebuilds it from the unit, as the verb's copy does, a number tries that entry on.
fn dressed(h: &mut Hands, steps: &str) -> (u32, u32) {
    h.lua("PANE = PANE or CreateFrame('DressUpModel', 'TestPane')");
    let pane = {
        let script = h.app.world().non_send_resource::<UiScript>();
        script.shown_model_pane("TestPane").expect("the pane").0
    };
    for step in steps.split(' ') {
        if step == "dress" {
            // The pane's stored unit is the active player (`+0x368`), as stock `SetUnit` leaves it.
            h.lua("PANE:SetUnit('player')");
            with_world_view(h.app.world_mut(), |v| {
                v.dress_up(pane, DressUpIntent::Dress, Some(ME))
            });
        } else {
            h.lua(&format!("PANE:TryOn({step})"));
        }
    }
    let rooms = h.app.world().resource::<crate::ui_dressup::DressUpRooms>();
    let at = |slot: u8| rooms.worn_display(pane.bits(), slot.into()).unwrap_or(0) / 10;
    (at(MAIN), at(OFF))
}

/// Hands whose records also cache the unheld `tries`, worn as `worn` says, with `spells` known.
fn room(worn: &[(u8, u32, Kind)], tries: &[(u32, Kind)], spells: &[u32]) -> Hands {
    let mut h = Hands::holding(worn);
    for &(entry, kind) in tries {
        h.app
            .world_mut()
            .resource_mut::<Items>()
            .insert_template(entry, Some(record(entry, kind)));
        add_row(&mut h.app, entry, kind);
    }
    h.know(spells);
    h
}

/// Two-handers and main-hand swords tried on take the hands in turn with the spell (`0x5985c7`, `0x5985e2`), else each the main hand (`0x5985d3`); dual wield alone opens nothing.
#[test]
fn two_handers_tried_on_take_turns_only_with_the_spell() {
    for kind in [GREATSWORD, MAIN_SWORD] {
        let tries = [(1, kind), (2, kind), (3, kind)];
        for (spells, second, third) in [
            (&[TITANS_GRIP][..], (1, 2), (3, 2)),
            (&[DUAL_WIELD], (2, 0), (3, 0)),
            (&[], (2, 0), (3, 0)),
        ] {
            let mut h = room(&[], &tries, spells);
            let got = dressed(&mut h, "dress 1");
            assert_eq!(got, (1, 0), "{kind:?} {spells:?}");
            assert_eq!(dressed(&mut h, "2"), second, "{kind:?} {spells:?}");
            assert_eq!(dressed(&mut h, "3"), third, "{kind:?} {spells:?}");
            // A rebuild starts the turns at the main hand again (`0x598b34`).
            let mut h = room(&[], &tries, spells);
            let got = dressed(&mut h, "dress 1 dress 2");
            assert_eq!(got, (2, 0), "{kind:?} {spells:?}");
        }
    }
    // A polearm's subclass is not in the spell's mask.
    let tries = [(1, GREATSWORD), (2, (2, 6, 17, 0))];
    let mut h = room(&[], &tries, &[TITANS_GRIP]);
    assert_eq!(dressed(&mut h, "dress 1 2"), (2, 0));
}

/// An off-hand item, a two-hander no spell opens and a ranged weapon each start the turns at the main hand again (`0x598582`, `0x5985db`).
#[test]
fn a_try_on_with_one_hand_starts_the_turns_at_the_main_hand() {
    let tries = [
        (1, GREATSWORD),
        (2, GREATSWORD),
        (3, SHIELD),
        (4, (2, 6, 17, 0)),
        (5, (2, 19, 26, 0)),
    ];
    for (steps, want) in [
        ("dress 1 2", (1, 2)),
        ("dress 1 3 2", (2, 3)),
        ("dress 1 4 2", (2, 0)),
        ("dress 1 5 2", (2, 0)),
    ] {
        let mut h = room(&[], &tries, &[TITANS_GRIP]);
        assert_eq!(dressed(&mut h, steps), want, "{steps}");
    }
}

/// The rebuild puts the worn pair in its own hands, and the off hand's arrival takes the main hand's weapon off when the two cannot pair (`0x597c50`, `0x59868b`).
#[test]
fn a_worn_pair_stays_in_the_room_only_when_the_hands_pair() {
    let (grip, dual): (&[u32], &[u32]) = (&[TITANS_GRIP], &[DUAL_WIELD]);
    for (name, main, off, spells, main_stays) in [
        ("two two-handers", GREATSWORD, GREATSWORD, grip, true),
        ("two two-handers", GREATSWORD, GREATSWORD, dual, false),
        // The main hand's two-hander is the one asked (`0x597c67`), so a shield stays by it.
        ("two-hander and shield", GREATSWORD, SHIELD, grip, true),
        ("two-hander and shield", GREATSWORD, SHIELD, dual, false),
        (
            "staff and greatsword",
            (2, 10, 17, 0),
            GREATSWORD,
            grip,
            false,
        ),
        ("two-hander and bow", GREATSWORD, BOW, grip, false),
        // The off hand's weapon is the one asked beside a one-hander (`0x597c9f`).
        (
            "one-hander and two-hander",
            ONE_HANDER,
            GREATSWORD,
            grip,
            true,
        ),
        (
            "one-hander and two-hander",
            ONE_HANDER,
            GREATSWORD,
            dual,
            false,
        ),
        (
            "one-hander and staff",
            ONE_HANDER,
            (2, 10, 17, 0),
            grip,
            false,
        ),
        ("main-hand sword twice", MAIN_SWORD, MAIN_SWORD, grip, true),
        ("main-hand sword twice", MAIN_SWORD, MAIN_SWORD, dual, false),
        ("one-hander and shield", ONE_HANDER, SHIELD, &[], true),
        (
            "one-hander and held item",
            MAIN_SWORD,
            (4, 0, 23, 0),
            &[],
            true,
        ),
        ("one-hander and bow", ONE_HANDER, BOW, dual, false),
        // Dual wield decides a one-hander or an off-hand sword alone (`0x597cba`).
        ("two one-handers", ONE_HANDER, ONE_HANDER, dual, true),
        ("two one-handers", ONE_HANDER, ONE_HANDER, grip, false),
        (
            "one-hander and off-hand sword",
            ONE_HANDER,
            OFF_SWORD,
            dual,
            true,
        ),
        (
            "one-hander and off-hand sword",
            ONE_HANDER,
            OFF_SWORD,
            grip,
            false,
        ),
        (
            "off-hand sword in the main hand",
            OFF_SWORD,
            ONE_HANDER,
            dual,
            false,
        ),
    ] {
        let mut h = room(&[(MAIN, 1, main), (OFF, 2, off)], &[], spells);
        let bow = off == BOW;
        let want = (u32::from(main_stays), if bow { 0 } else { 2 });
        assert_eq!(dressed(&mut h, "dress"), want, "{name} {spells:?}");
    }
}

/// A weapon tried on the main hand takes the off hand's off when they cannot pair (`0x59863c`), and a dual wielder's one-hander takes the turn only beside a melee weapon (`0x59851c`-`0x59853d`).
#[test]
fn a_main_hand_try_on_keeps_only_an_off_hand_it_pairs_with() {
    let worn = [(MAIN, 1, ONE_HANDER), (OFF, 2, SHIELD)];
    let tries = [(3, GREATSWORD), (4, ONE_HANDER), (5, ONE_HANDER)];
    let both: &[u32] = &[TITANS_GRIP, DUAL_WIELD];
    for (spells, with_two_hander) in [(both, (3, 2)), (&[DUAL_WIELD], (3, 0))] {
        let mut h = room(&worn, &tries, spells);
        let got = dressed(&mut h, "dress 3");
        assert_eq!(got, with_two_hander, "{spells:?}");
    }
    for (spells, want) in [
        (&[DUAL_WIELD][..], [(4, 2), (4, 5)]),
        (&[], [(4, 2), (5, 2)]),
    ] {
        let mut h = room(&worn, &tries, spells);
        let first = dressed(&mut h, "dress 4");
        assert_eq!([first, dressed(&mut h, "5")], want, "{spells:?}");
    }
    // With an empty main hand the first one-hander takes no turn, so the second replaces it.
    let mut h = room(&[], &tries, &[DUAL_WIELD]);
    let got = dressed(&mut h, "dress 4 5");
    assert_eq!(got, (5, 0));
    assert_eq!(dressed(&mut h, "4"), (5, 4));
}

/// The slots of 0..=23 the held item can go in, then the first bank slot and the bank bag slots' ends.
fn slots_taken(h: &mut Hands) -> String {
    h.eval(
        "local out = {} for id = 0, 23 do if CursorCanGoInSlot(id) then out[#out + 1] = id end end \
         for _, id in ipairs { 40, 68, 74 } do if CursorCanGoInSlot(id) then out[#out + 1] = id end end \
         return table.concat(out, ' ')",
    )
}

/// Armour, rings, trinkets and the rest read the table's row with a bypass spell known or not, and every slot from 0-based 23 takes them (`0x7084ce`).
#[test]
fn other_items_read_the_table_row_alone() {
    for (kind, slots) in [
        ((4, 0, 11, 0), "11 12 40 68 74"),
        ((4, 0, 12, 0), "13 14 40 68 74"),
        ((4, 1, 16, 0), "15 40 68 74"),
        ((4, 1, 20, 0), "5 40 68 74"),
        ((4, 4, 1, 0), "1 40 68 74"),
        ((4, 0, 19, 0), "19 40 68 74"),
        ((1, 0, 18, 0), "20 21 22 23 40 68 74"),
        ((0, 0, 0, 0), "40 68 74"),
        // The ammo slot takes the projectile class alone (`0x70830a`).
        ((6, 2, 24, 0), "0 40 68 74"),
        (BOW, "18 40 68 74"),
        ((4, 7, 28, 0), "40 68 74"),
    ] {
        let mut h = Hands::holding(&[(PACK, 300, kind)]);
        h.lua("PickupContainerItem(0, 1)");
        assert_eq!(slots_taken(&mut h), slots, "{kind:?}");
        h.know(&[TITANS_GRIP]);
        assert_eq!(slots_taken(&mut h), slots, "{kind:?}, Titan's Grip");
    }
}

/// A class with the relic bit takes a relic and no ranged weapon in the ranged slot, another class the reverse (`0x6d4a9c`, `0x708325`).
#[test]
fn the_ranged_slot_follows_the_classes_relic_bit() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses");
    for (class, kind, fits) in [
        (2u32, (4, 7, 28, 0), true),
        (2, BOW, false),
        (1, (4, 7, 28, 0), false),
        (1, BOW, true),
    ] {
        let mut h = Hands::holding(&[(PACK, 300, kind)]);
        h.app
            .insert_resource(crate::chr_classes::ChrClassTable(classes.clone()));
        let world = h.app.world_mut();
        let mut stores = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        let mut me = stores.single_mut(world).expect("us");
        let bytes = [(FIELD_UNIT_BYTES_0, 1 | class << 8)];
        me.0.merge(ObjectFields::from_pairs(&bytes));
        h.lua("PickupContainerItem(0, 1)");
        let ranged = h.eval("return CursorCanGoInSlot(18) and 'R' or ''") == "R";
        assert_eq!(ranged, fits, "class {class}, {kind:?}");
    }
}

/// A held bag's object, of `inside` items.
fn bag_fields(inside: u64) -> ObjectFields {
    ObjectFields::from_pairs(&[
        (FIELD_OBJECT_TYPE, 0x7),
        (FIELD_OBJECT_ENTRY, 300),
        (FIELD_CONTAINER_NUM_SLOTS, 16),
        (FIELD_CONTAINER_SLOT_1 + 2, inside as u32),
        (FIELD_CONTAINER_SLOT_1 + 3, (inside >> 32) as u32),
    ])
}

/// A held bag with an item in it takes the bag slots and the bank bag slots alone; an empty one any bank slot too (`0x6d4a2f`-`0x6d4a6e`).
#[test]
fn a_bag_with_items_takes_bag_slots_alone() {
    for (inside, slots) in [
        (0, "20 21 22 23 40 68 74"),
        (guid(301), "20 21 22 23 68 74"),
    ] {
        let mut h = Hands::holding(&[(19, 300, (1, 0, 18, 0))]);
        test_spawn_item(h.app.world_mut(), guid(300), bag_fields(inside), true);
        h.lua("PickupBagFromSlot(20)");
        assert_eq!(slots_taken(&mut h), slots, "{inside:x} inside");
    }
}

/// The shipped spell learned and unlearned by its packets, a two-hander on the cursor throughout: the off hand opens and shuts for it, never for a polearm (`0x6e7c46`, `0x6e72f0`), and the drop sends its swap.
#[test]
fn the_shipped_spell_opens_the_off_hand_from_its_learn_to_its_unlearn() {
    use benilla_protocol::{messages::ObjectType, SessionEvent};
    let held = [
        (PACK, 300, GREATSWORD),
        (PACK + 1, 301, (2, 6, 17, 0)),
        (PACK + 2, 302, OFF_SWORD),
        (PACK + 3, 303, (2, 13, 21, 0)),
    ];
    let mut fields = vec![(FIELD_OBJECT_TYPE, 0x19), (FIELD_UNIT_BYTES_0, 1 | 1 << 8)];
    let mut items = Vec::new();
    for (slot, entry, kind) in held {
        let at = FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(slot);
        fields.push((at, guid(entry) as u32));
        fields.push((at + 1, (guid(entry) >> 32) as u32));
        items.push(SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(record(entry, kind))),
        });
        items.push(SessionEvent::ItemCreate {
            guid: guid(entry),
            container: false,
            fields: ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, entry)])
                .into_created(ObjectType::Item),
        });
    }
    let login = crate::ui_script::characterization_tests::Rig::login_tapped(items, &fields);
    let Some((mut rig, rx)) = login else {
        return;
    };
    if let Some(mut displays) = rig
        .app
        .world_mut()
        .get_resource_mut::<crate::entities::ItemDisplays>()
    {
        for &(_, entry, kind) in &held {
            displays.item_dbc.insert(entry, dbc_row(kind));
        }
    }
    let ask = |rig: &mut crate::ui_script::characterization_tests::Rig, chunk: &str| {
        let chunk = format!(
            "{chunk} return (CursorCanGoInSlot(16) and 'M' or '') .. (CursorCanGoInSlot(17) and 'O' or '')"
        );
        with_live_world(rig.app.world_mut(), |s| s.eval::<String>(&chunk).unwrap()).expect("a VM")
    };
    let spell_id = TITANS_GRIP;
    for (slot, plain, grip) in [(1, "M", "MO"), (2, "M", "M"), (3, "O", "MO"), (4, "M", "M")] {
        let pick = format!("PickupContainerItem(0, {slot})");
        assert_eq!(ask(&mut rig, &pick), plain, "slot {slot}");
        rig.packets(vec![SessionEvent::SpellLearned { spell_id }], 1);
        assert_eq!(ask(&mut rig, ""), grip, "slot {slot}, learned");
        rig.packets(vec![SessionEvent::SpellRemoved { spell_id }], 1);
        assert_eq!(ask(&mut rig, ""), plain, "slot {slot}, unlearned");
        ask(&mut rig, "ClearCursor()");
    }
    rig.packets(vec![SessionEvent::SpellLearned { spell_id }], 1);
    rx.try_iter().for_each(drop);
    ask(
        &mut rig,
        "PickupContainerItem(0, 1) PickupInventoryItem(17)",
    );
    let swaps: Vec<String> = rx
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::SwapInvItem { .. } | ClientCommand::AutoEquipItem { .. }
            )
        })
        .map(|c| format!("{c:?}"))
        .collect();
    assert_eq!(swaps, ["SwapInvItem { src_slot: 23, dst_slot: 16 }"]);
}

/// A held item's template is read at the slot check (`0x7082d3`): with its record not cached the
/// off hand refuses it, and the record landing opens the off hand with the item still held.
#[test]
fn a_record_landing_while_the_item_is_held_opens_its_slots() {
    let mut h = Hands::holding(&[(PACK, 300, GREATSWORD)]);
    h.app
        .world_mut()
        .resource_mut::<Items>()
        .insert_template(300, None);
    h.lua("PickupContainerItem(0, 1)");
    h.know(&[TITANS_GRIP]);
    assert_eq!(h.hands(), (false, false), "no record: no slot");
    h.app
        .world_mut()
        .resource_mut::<Items>()
        .insert_template(300, Some(record(300, GREATSWORD)));
    assert_eq!(
        h.hands(),
        (true, true),
        "the record landed: the off hand opens"
    );
    assert_eq!(h.eval("return tostring(CursorHasItem())"), "1");
}

/// The slot check reads class, subclass and `InventoryType` from the `Item.dbc` row
/// (`0x7082dc`-`0x7082f6`), never the cached record's copy, and the flags from the cached record
/// (`0x708364`, `0x70838e`).
#[test]
fn the_slot_check_reads_item_dbc_for_type_and_the_record_for_flags() {
    let mut h = Hands::holding(&[(PACK, 300, GREATSWORD)]);
    h.app
        .world_mut()
        .resource_mut::<crate::entities::ItemDisplays>()
        .item_dbc
        .insert(300, dbc_row(ONE_HANDER));
    h.lua("PickupContainerItem(0, 1)");
    assert_eq!(
        h.hands(),
        (true, true),
        "the Item.dbc type 13 fills both hands with no spell"
    );
    h.app
        .world_mut()
        .resource_mut::<crate::entities::ItemDisplays>()
        .item_dbc
        .insert(300, dbc_row(GREATSWORD));
    h.know(&[TITANS_GRIP]);
    assert_eq!(h.hands(), (true, true), "type 17 with the spell");
    h.app
        .world_mut()
        .resource_mut::<Items>()
        .insert_template(300, Some(record(300, (2, 8, 17, 0x4000_0000))));
    assert_eq!(
        h.hands(),
        (true, false),
        "0x40000000 on the cached record refuses the off hand"
    );
}

/// A missing `Item.dbc` row answers no slot (`0x7082e4`, `0x7082ec`, `0x7082fe`), whatever the
/// cached record says and however high the slot.
#[test]
fn a_missing_item_dbc_row_refuses_every_slot() {
    let mut h = Hands::holding(&[(PACK, 300, GREATSWORD)]);
    h.know(&[TITANS_GRIP]);
    h.lua("PickupContainerItem(0, 1)");
    assert_eq!(h.hands(), (true, true));
    h.app
        .world_mut()
        .resource_mut::<crate::entities::ItemDisplays>()
        .item_dbc
        .remove(&300);
    assert_eq!(h.hands(), (false, false), "no row: no slot");
    assert_eq!(
        h.eval("return CursorCanGoInSlot(40) and 'Y' or 'N'"),
        "N",
        "nor the vault slot"
    );
}

/// The bank vault and keyring slots picked up through `PickupInventoryItem` send the player-array
/// slot one below their live id both ways: slot 40 is wire 39, slot 87 is wire 86 (`0x5e89c0`,
/// `0x6dfb68`-`0x6dfc04`), and a misfit off the vault auto-equips from wire 39 (`0x6dfe89`).
#[test]
fn the_vault_and_keyring_send_their_array_slots_both_ways() {
    const RING: Kind = (4, 0, 11, 0);
    let mut h = Hands::holding(&[(PACK, 310, RING), (PACK + 3, 311, RING)]);
    h.app.init_non_send_resource::<crate::ui_bank::BankOpen>();
    h.app
        .world_mut()
        .non_send_resource_mut::<crate::ui_bank::BankOpen>()
        .banker = Some(0x99);
    let mut pairs = Vec::new();
    // Bank vault slots 0..2 are player 39..41 (live ids 40..42); keyring slots 0..1 are 86..87
    // (live ids 87..88).
    for (i, entry) in [400u32, 402, 404, 405].into_iter().enumerate() {
        let g = guid(entry);
        let at = FIELD_PLAYER_BANK_SLOT_1 + 2 * i as u16;
        pairs.extend([(at, g as u32), (at + 1, (g >> 32) as u32)]);
    }
    for (i, entry) in [401u32, 403].into_iter().enumerate() {
        let g = guid(entry);
        let at = FIELD_PLAYER_KEYRING_SLOT_1 + 2 * i as u16;
        pairs.extend([(at, g as u32), (at + 1, (g >> 32) as u32)]);
    }
    let me = {
        let world = h.app.world_mut();
        let mut q = world.query_filtered::<Entity, With<SelfPlayer>>();
        q.single(world).unwrap()
    };
    h.app
        .world_mut()
        .entity_mut(me)
        .get_mut::<ObjectStore>()
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&pairs));
    for (entry, kind) in [
        (400u32, RING),
        (401, RING),
        (402, RING),
        (403, RING),
        (404, RING),
        (405, (1, 0, 18, 0)),
    ] {
        let fields =
            ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, 0x3), (FIELD_OBJECT_ENTRY, entry)]);
        test_spawn_item(h.app.world_mut(), guid(entry), fields, false);
        h.app
            .world_mut()
            .resource_mut::<Items>()
            .insert_template(entry, Some(record(entry, kind)));
        add_row(&mut h.app, entry, kind);
    }
    // Backpack -> bank vault slot 40 (wire 39).
    h.lua("PickupContainerItem(0, 1) PickupInventoryItem(40)");
    assert_eq!(h.sent(), ["SwapInvItem { src_slot: 23, dst_slot: 39 }"]);
    assert_eq!(h.eval("return tostring(CursorHasItem())"), "nil");
    // Bank vault slot 41 (wire 40) -> ring finger 11 (wire 10).
    h.lua("PickupInventoryItem(41)");
    assert_eq!(h.cursor_item().map(|i| i.item_id), Some(402));
    h.lua("PickupInventoryItem(11)");
    assert_eq!(h.sent(), ["SwapInvItem { src_slot: 40, dst_slot: 10 }"]);
    // A misfit off the vault slot 42 auto-equips from wire 41.
    h.lua("PickupInventoryItem(42) PickupInventoryItem(1)");
    assert_eq!(h.sent(), ["AutoEquipItem { bag_index: 255, slot: 41 }"]);
    assert_eq!(h.eval("return tostring(CursorHasItem())"), "nil");
    // Backpack slot 4 (wire 26) -> keyring slot 87 (wire 86).
    h.lua("PickupContainerItem(0, 4) PickupInventoryItem(87)");
    assert_eq!(h.sent(), ["SwapInvItem { src_slot: 26, dst_slot: 86 }"]);
    // Keyring slot 88 (wire 87) -> ring finger 11 (wire 10).
    h.lua("PickupInventoryItem(88)");
    assert_eq!(h.cursor_item().map(|i| i.item_id), Some(403));
    h.lua("PickupInventoryItem(11)");
    assert_eq!(h.sent(), ["SwapInvItem { src_slot: 87, dst_slot: 10 }"]);
    // A bag picked up from vault slot 43 keeps its slot-check facts: inventory type 18.
    h.lua("PickupInventoryItem(43)");
    assert_eq!(h.cursor_item().map(|i| i.item_id), Some(405));
    assert_eq!(
        h.cursor_item().map(|i| i.equip.inventory_type),
        Some(18),
        "the vault view's equip facts reach the cursor"
    );
}

/// A held item whose object is no longer in the world passes no slot validation (`0x6d4a25`-
/// `0x6d4a2c`), whatever its record says.
#[test]
fn a_held_item_whose_object_is_gone_fails_every_slot() {
    let mut h = Hands::holding(&[(PACK, 300, GREATSWORD)]);
    h.know(&[TITANS_GRIP]);
    h.lua("PickupContainerItem(0, 1)");
    assert_eq!(h.hands(), (true, true));
    let entity = h
        .app
        .world_mut()
        .resource_mut::<crate::net::GuidIndex>()
        .0
        .remove(&guid(300))
        .expect("the item object");
    h.app.world_mut().despawn(entity);
    assert_eq!(h.hands(), (false, false), "the object is gone");
    assert_eq!(
        h.eval("return tostring(CursorHasItem())"),
        "1",
        "the item stays on the cursor"
    );
}

/// A held bag's non-empty count is read at the slot validation (`0x6d4a54`-`0x6d4a66`): an empty
/// bag reaches the bank vault slots, and its first item landing there shuts them while held.
#[test]
fn a_held_bag_that_fills_leaves_the_bank_slots() {
    let mut h = Hands::holding(&[(19, 300, (1, 0, 18, 0))]);
    test_spawn_item(h.app.world_mut(), guid(300), bag_fields(0), true);
    h.lua("PickupBagFromSlot(20)");
    assert_eq!(h.eval("return CursorCanGoInSlot(40) and 'Y' or 'N'"), "Y");
    let bag = h.app.world().resource::<crate::net::GuidIndex>().0[&guid(300)];
    h.app
        .world_mut()
        .get_mut::<ObjectStore>(bag)
        .unwrap()
        .0
        .merge(bag_fields(guid(301)));
    assert_eq!(
        h.eval("return CursorCanGoInSlot(40) and 'Y' or 'N'"),
        "N",
        "the vault slot turns away a held bag with an item in it"
    );
    assert_eq!(h.eval("return CursorCanGoInSlot(21) and 'Y' or 'N'"), "Y");
    assert_eq!(h.eval("return CursorCanGoInSlot(69) and 'Y' or 'N'"), "Y");
}

/// The try-on's dual-wield read answers only while the pane's stored unit is the active player
/// (`0x5984ee`, `0x5984f8`): the same one-handers take the off hand on the player's pane and the
/// main hand on a pane whose unit is another (`0x598530`).
#[test]
fn a_pane_on_another_unit_reads_no_dual_wield() {
    for (unit, want) in [("player", (4u32, 5u32)), ("target", (5, 2))] {
        let worn = [(MAIN, 1, ONE_HANDER), (OFF, 2, SHIELD)];
        let tries = [(4, ONE_HANDER), (5, ONE_HANDER)];
        let mut h = room(&worn, &tries, &[DUAL_WIELD]);
        h.app.insert_resource(crate::target::Selection {
            guid: Some(0x7777),
            ..Default::default()
        });
        h.lua("PANE = PANE or CreateFrame('DressUpModel', 'TestPane')");
        let pane = {
            let script = h.app.world().non_send_resource::<UiScript>();
            script.shown_model_pane("TestPane").expect("the pane").0
        };
        with_world_view(h.app.world_mut(), |v| {
            v.dress_up(pane, DressUpIntent::Dress, Some(ME))
        });
        h.lua(&format!("PANE:SetUnit('{unit}')"));
        h.lua("PANE:TryOn(4) PANE:TryOn(5)");
        let rooms = h.app.world().resource::<crate::ui_dressup::DressUpRooms>();
        let at = |slot: u8| rooms.worn_display(pane.bits(), slot.into()).unwrap_or(0) / 10;
        assert_eq!((at(MAIN), at(OFF)), want, "pane unit {unit}");
    }
}

/// The rebuild resets both hand structs to the unit's visible hands after seeding, whatever the
/// seeding evicted (`0x598be9`-`0x598c4d`): the evicted two-hander still occupies the main hand,
/// so the next one-hander takes the turn and the second goes to the off hand.
#[test]
fn the_rebuild_resets_the_hands_from_the_visible_items() {
    let worn = [(MAIN, 1, GREATSWORD), (OFF, 2, OFF_SWORD)];
    let tries = [(3, ONE_HANDER), (4, ONE_HANDER)];
    let mut h = room(&worn, &tries, &[DUAL_WIELD]);
    assert_eq!(dressed(&mut h, "dress 3 4"), (3, 4));
}
