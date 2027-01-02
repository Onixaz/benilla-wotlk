//! The paper-doll cursor verbs: an equipped slot is an item source under
//! [`super::EQUIPMENT_BAG`], so the shared cursor code handles its cancel, clear and world drop.

use crate::script::container::SwapGate;
use mlua::{Lua, Value};

use crate::script::binding_abi::flag;
use crate::script::Model;

use super::{
    clear_cursor, set_cursor, set_item_lock, CursorAmmo, CursorItem, CursorPayload, EQUIPMENT_BAG,
};

/// `PickupInventoryItem(id)`, the doll slot's click, on the bag click's model: a fitting item
/// moves in and the cursor clears, with no hop; a misfit on the doll's 23 slots auto-equips
/// (`0x5e89f3`), one off a worn slot going back instead (`0x5e89e5`). No split count is read on
/// this drop (`0x5e85d0`). Returns whether to repaint.
pub(super) fn pickup_inventory_item(model: &mut crate::script::ModelGuard<'_>, id: u32) -> bool {
    // The ammo slot's own arm runs ahead of the targeting and repair legs (`0x5e8667`).
    if id == 0 {
        pickup_ammo_slot(model);
        return true;
    }
    // Head 1 to Tabard 19, the bag slots 20-23, the bank vault 40-67, the bank bag slots 68-74
    // and the keyring 87-118; the bank ranges need a banker open (`0x5e8623`-`0x5e8640`).
    let bank_slots = (40..=67).contains(&id) || super::bag_verbs::BANK_BAG_INV_SLOTS.contains(&id);
    if !(1..=23).contains(&id) && !bank_slots && !(87..=118).contains(&id) {
        return false;
    }
    if bank_slots && crate::script::read_live(|l| l.banker()) == Some(None) {
        return false;
    }
    // Only a held item, vendor row or ammo takes the click first. Past them an empty slot or a
    // locked item does nothing, an item-targeting spell binds the item, so a worn weapon can be
    // poisoned, and repair mode repairs a worn item, any other payload staying held.
    let placing = matches!(
        model.cursor,
        Some(CursorPayload::Item(_) | CursorPayload::Merchant(_) | CursorPayload::Ammo(_))
    );
    let picking = crate::script::spellbook::targeting().wants_item;
    if !placing && (picking || crate::script::merchant::repair_mode(model)) {
        let usable = model
            .inv_slot("player", id as usize)
            .is_some_and(|s| s.item_id != 0)
            && !is_inventory_item_locked(model, id);
        if usable && picking {
            model.call(crate::script::ScriptCall::ItemPick(
                crate::script::ItemPick::Slot {
                    bag: EQUIPMENT_BAG,
                    slot: id,
                },
            ));
        } else if usable && (1..=19).contains(&id) {
            // The worn item's repair, sent inside the call (`0x5e88cc`).
            model.call(crate::script::ScriptCall::Bag(
                crate::script::BagRequest::RepairWorn(id),
            ));
        }
        return false;
    }
    match model.cursor.clone() {
        None => {
            let picked = model
                .inv_slot("player", id as usize)
                .filter(|s| s.item_id != 0 && !is_inventory_item_locked(model, id))
                .map(|s| CursorItem {
                    bag: EQUIPMENT_BAG,
                    slot: id,
                    guid: s.guid,
                    item_id: s.item_id,
                    texture: s.icon.clone(),
                    link: s.link.clone(),
                    quality: Some(u32::try_from(s.quality).unwrap_or(0)),
                    count: None,
                    bar_placeable: s.bar_placeable,
                    equip: s.equip,
                });
            match picked {
                // The setter, then the lock (`0x5e893a`).
                Some(item) => {
                    set_cursor(model, CursorPayload::Item(item));
                    set_item_lock(model, EQUIPMENT_BAG, id, true);
                    true
                }
                None => false,
            }
        }
        Some(CursorPayload::Item(held)) if super::holds_item_at(model, &held, EQUIPMENT_BAG, id) => {
            clear_cursor(model);
            true
        }
        Some(CursorPayload::Item(held)) => {
            // A locked item in the slot refuses the swap first, the cursor as it was (`0x5e8976`).
            if is_inventory_item_locked(model, id) {
                return false;
            }
            // A misfit takes the auto-equip path, the server picking the slot (`0x5e89f3`); every
            // item fits a bank bag slot.
            if !super::bag_verbs::fits_slot(model, &held, id) {
                return auto_equip_cursor_item(model);
            }
            // The swap runs (`0x5e89c0`), then the slot's item locks whatever it did (`0x5e89c7`).
            crate::script::container::swap_held(model, &held, EQUIPMENT_BAG, id);
            set_item_lock(model, EQUIPMENT_BAG, id, true);
            true
        }
        // Mode 5, a buy into this slot: the reference sends `CMSG_BUY_ITEM_IN_SLOT` (`0x1a3`) and
        // the server equips or refuses. A stale row buys nothing: of the reference's three drop
        // sites only this one checks it; the other two dereference it.
        Some(CursorPayload::Merchant(held)) => {
            let row = crate::script::merchant::merchant_row(
                model,
                crate::script::MerchantList::Items,
                held.row as usize,
                false,
            )
            .filter(|it| it.item_id == held.item_id)
            .map(|_| held.row);
            if let Some(row) = row {
                crate::script::merchant::merchant_act(
                    model,
                    crate::script::MerchantAct::BuyInSlot {
                        bag: EQUIPMENT_BAG,
                        slot: id,
                        row,
                    },
                );
            }
            clear_cursor(model);
            true
        }
        Some(
            CursorPayload::Spell(_)
            | CursorPayload::Action(_)
            | CursorPayload::Macro(_)
            | CursorPayload::EquipmentSet(_)
            | CursorPayload::PetAction(_)
            // Mode 10: a stabled pet stays held for the stable window.
            | CursorPayload::StablePet(_)
            // Mode 2: coins stay held for a money frame's drop. On an occupied slot the reference
            // picks the item up over either, as it tests only for a held item or a preview row
            // before the pickup.
            | CursorPayload::Money(_)
            // Modes 11 and 12, from the guild bank, stay held for its own buttons.
            | CursorPayload::GuildBankItem(_)
            | CursorPayload::GuildBankMoney(_)
            // Mode 9, ammo, goes on no other slot (`0x5e89ff`).
            | CursorPayload::Ammo(_),
        ) => false,
    }
}

/// `PickupInventoryItem(0)`, the ammo slot's click (`0x5e8667`-`0x5e87ce`).
fn pickup_ammo_slot(model: &mut crate::script::ModelGuard<'_>) {
    match model.cursor.clone() {
        // A held item of class 6 loads by its entry (`0x5e869f`-`0x5e86cb`), any other auto-equips (`0x5e86d1`); the cursor then clears (`0x5e86da`, `0x5e8733`).
        Some(CursorPayload::Item(held)) => {
            if crate::script::item_stats::item_record(model, held.item_id)
                .is_some_and(|t| t.class == 6)
            {
                set_ammo(model, held.item_id);
            } else {
                auto_equip_cursor_item(model);
            }
            clear_cursor(model);
        }
        // Ammo taken off the slot goes back (`0x5e86ee`-`0x5e8733`).
        Some(CursorPayload::Ammo(held)) => {
            set_ammo(model, held.item_id);
            clear_cursor(model);
        }
        // Anything else: loaded ammo still carried is taken off, otherwise the cursor only clears (`0x5e8742`-`0x5e8768`).
        _ => {
            let Some(loaded) = model
                .inv_slot("player", 0)
                .filter(|s| s.item_id != 0 && s.count > 0)
            else {
                clear_cursor(model);
                return;
            };
            // With no item record (no link) the cursor is left as it was; the slot empties either way (`0x5e878f`).
            if loaded.link.is_some() {
                set_cursor(
                    model,
                    CursorPayload::Ammo(CursorAmmo {
                        item_id: loaded.item_id,
                        texture: loaded.icon,
                        link: loaded.link,
                    }),
                );
            }
            set_ammo(model, 0);
        }
    }
}

/// `CMSG_SET_AMMO` inside the call, `entry` 0 to empty the slot.
fn set_ammo(model: &mut crate::script::ModelGuard<'_>, entry: u32) {
    model.call(crate::script::ScriptCall::Bag(
        crate::script::BagRequest::SetAmmo { entry },
    ));
}

/// `EquipCursorItem(slot)` past its argument gate (`0x51a3d0`), `id` the 1-based slot: no held item does nothing; the slot's own item clears the cursor (`0x51a505`); an item the slot takes swaps into it, the slot's item locking after the swap whatever it holds (`0x51a4ce`, `0x51a4db`); a misfit off a worn slot clears; anything else auto-equips with the bind question off (`0x51a51a`).
pub(super) fn equip_cursor_item(model: &mut crate::script::ModelGuard<'_>, id: i64) {
    let Some(CursorPayload::Item(held)) = model.cursor.clone() else {
        return;
    };
    // The 0-based slots -1 and 255 skip to the auto-equip (`0x51a46d`, `0x51a479`).
    if let Some(id) = u32::try_from(id).ok().filter(|&id| id != 0 && id != 0x100) {
        if super::holds_item_at(model, &held, EQUIPMENT_BAG, id) {
            clear_cursor(model);
            return;
        }
        if super::bag_verbs::fits_slot(model, &held, id) {
            crate::script::container::swap_held(model, &held, EQUIPMENT_BAG, id);
            set_item_lock(model, EQUIPMENT_BAG, id, true);
            return;
        }
        if held.bag == EQUIPMENT_BAG && (1..=19).contains(&held.slot) {
            clear_cursor(model);
            return;
        }
    }
    auto_equip_held(model, true);
}

/// `CursorCanGoInSlot(id)`, the doll slot's highlight on `CURSOR_UPDATE` (`PaperDollFrame.lua:609-615`): the slot validation (`0x6d4a00`) on the held item's record and object read at the call.
pub(super) fn cursor_can_go_in_slot(model: &Model, id: u32) -> bool {
    match &model.cursor {
        Some(CursorPayload::Item(item)) => super::bag_verbs::fits_slot(model, item, id),
        // Ammo off its slot fits that slot alone (`0x5ea8e4`-`0x5ea8f0`).
        Some(CursorPayload::Ammo(_)) => id == 0,
        _ => false,
    }
}

/// `AutoEquipCursorItem()`, a click or drop on the doll's model (`PaperDollFrame.lua:31-35`): a
/// stack from a bag or vault becomes `CMSG_AUTOEQUIP_ITEM` (`0x6dfc40`, `0x6dfe89`); an item off
/// the doll's 23 slots goes back with nothing sent (`0x6dfcf3`); no split count is read; ammo off its
/// slot loads again. Returns whether to repaint.
pub(crate) fn auto_equip_cursor_item(model: &mut crate::script::ModelGuard<'_>) -> bool {
    auto_equip_held(model, false)
}

/// [`auto_equip_cursor_item`], `suppress` skipping the record's bind arm (`0x6dfd7c`).
fn auto_equip_held(model: &mut crate::script::ModelGuard<'_>, suppress: bool) -> bool {
    match model.cursor.clone() {
        // Ammo off its slot loads again by its entry (`0x6dfc5e`-`0x6dfcaf`).
        Some(CursorPayload::Ammo(held)) => {
            set_ammo(model, held.item_id);
            clear_cursor(model);
            true
        }
        // An item off the doll's 23 worn/bag slots goes back (`0x6dfcf3`); the vault and keyring
        // slots (40-67, 87-118) take the auto-equip arm below.
        Some(CursorPayload::Item(item))
            if item.bag == EQUIPMENT_BAG && (1..=23).contains(&item.slot) =>
        {
            clear_cursor(model);
            true
        }
        Some(CursorPayload::Item(item)) => {
            let gate =
                crate::script::read_live(|l| l.auto_equip_gate(item.bag, item.slot)).flatten();
            #[cfg(any(test, feature = "fixtures"))]
            let gate = gate.or(model
                .swap_gates
                .get(&(item.bag, item.slot))
                .map(|&g| (g, false)));
            let (gate, ammo) = gate.unwrap_or((SwapGate::Send, false));
            let gate = match gate {
                SwapGate::Wait(_) | SwapGate::Ask(_) if suppress => SwapGate::Send,
                gate => gate,
            };
            // The equip's lock and send inside the call (`0x6dfe81`, `0x6dfe89`).
            let send = |model: &mut crate::script::ModelGuard<'_>| {
                model.call(crate::script::ScriptCall::Bag(
                    crate::script::BagRequest::AutoEquip {
                        bag: item.bag,
                        slot: item.slot,
                        ask: !suppress,
                    },
                ));
            };
            match gate {
                // No item object: nothing moves (`0x6dfd45`).
                SwapGate::Refuse => false,
                // The record is out: its callback runs the equip again (`0x6dfd99`, `0x6dbbe0`).
                SwapGate::Wait(entry) => {
                    crate::script::item_stats::wait_item_record(
                        model,
                        entry,
                        crate::script::ItemRecordWait::AutoEquip,
                    );
                    crate::script::item_stats::ask_item_record(model, entry);
                    false
                }
                // `AUTOEQUIP_BIND_CONFIRM` is asked and the cursor stays as it was (`0x6dfe31`).
                SwapGate::Ask(entry)
                    if crate::script::item_stats::item_usable_by_id(model, entry) =>
                {
                    let ask = crate::script::HostAsk::BindAutoEquip {
                        bag: item.bag,
                        slot: item.slot,
                    };
                    match model.ask(&ask) {
                        Some(crate::script::HostAnswer::BindIndex(index)) => model.raise(
                            "AUTOEQUIP_BIND_CONFIRM",
                            vec![crate::script::ScriptValue::Int(i64::from(index))],
                        ),
                        // No host answers in the call: a fixture records the equip.
                        _ => send(model),
                    }
                    false
                }
                // The equip goes out and the cursor clears, its item still locked until the answer (`0x6dfe81`, `0x6dfebd`); ammunition is set by its id and unlocks (`0x6dfe51`).
                SwapGate::Send | SwapGate::Ask(_) => {
                    send(model);
                    super::clear_cursor_with(model, ammo, true);
                    true
                }
            }
        }
        _ => false,
    }
}

/// `UseInventoryItem(id)`, the doll slot's right-click (`PaperDollFrame.lua:658-659`): the cursor
/// clears before the slot is read, so a held payload goes back, never placed; then the app sends
/// `CMSG_USE_ITEM` with bag 255 and the 0-based slot, dropping an empty slot unsent, or in repair
/// mode a worn item is repaired, locked or not.
pub(super) fn use_inventory_item(model: &mut crate::script::ModelGuard<'_>, id: u32) {
    super::clear_cursor(model);
    if !crate::script::merchant::repair_mode(model) {
        model.call(crate::script::ScriptCall::UseInventoryItem(id));
        return;
    }
    if (1..=19).contains(&id)
        && model
            .inv_slot("player", id as usize)
            .is_some_and(|s| s.item_id != 0)
    {
        // Sent inside the call (`0x5e8b4a`).
        model.call(crate::script::ScriptCall::Bag(
            crate::script::BagRequest::RepairWorn(id),
        ));
    }
}

/// `IsInventoryItemLocked(id)`: the item's lock bit (`item+0x394` bit 0), read at the call beside the slot's fed one. Reads [`Model::inv_slot`], since `BankFrameItemButton_UpdateLock` asks about bank slots too.
pub(in crate::script) fn is_inventory_item_locked(model: &Model, id: u32) -> bool {
    let fed = usize::try_from(id)
        .ok()
        .and_then(|i| model.inv_slot("player", i))
        .is_some_and(|s| s.locked);
    fed || super::item_locked(model, EQUIPMENT_BAG, id)
}

/// A verb's slot argument as the live id, through the registrar's reader (`0x5e7c00`).
pub(super) fn live_id(lua: &Lua, v: &Value) -> mlua::Result<Option<u32>> {
    let live = crate::script::char_stats::live_slot_arg(lua, v)?;
    Ok(live.and_then(|id| u32::try_from(id).ok()))
}

/// Register the paper-doll verbs as globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "PickupInventoryItem",
        lua.create_function(|lua, id: Value| {
            // `0x5e85ff`: refuses without player control (`0xbcfb8c`) off a taxi flight.
            if !crate::script::live::has_item_control() {
                return Ok(false);
            }
            let Some(id) = live_id(lua, &id)? else {
                return Ok(false);
            };
            let repaint = pickup_inventory_item(&mut crate::script::model_mut_of(lua), id);
            Ok(repaint)
        })?,
    )?;
    g.set(
        "EquipCursorItem",
        lua.create_function(|lua, slot: Value| {
            let id =
                crate::script::binding_abi::ftol_arg(lua, slot, "Usage: EquipCursorItem(slot)")?;
            let mut model = crate::script::model_mut_of(lua);
            equip_cursor_item(&mut model, i64::from(id));
            Ok(())
        })?,
    )?;
    g.set(
        "CursorCanGoInSlot",
        lua.create_function(|lua, id: Value| {
            let Some(id) = live_id(lua, &id)? else {
                return Ok(false);
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(cursor_can_go_in_slot(&model, id))
        })?,
    )?;
    g.set(
        "AutoEquipCursorItem",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            Ok(auto_equip_cursor_item(&mut model))
        })?,
    )?;
    g.set(
        "UseInventoryItem",
        lua.create_function(|lua, id: Value| {
            // The ammo leg returns with the refused slots (`0x5ea630`).
            let Some(id) = live_id(lua, &id)?.filter(|&id| id != 0) else {
                return Ok(());
            };
            use_inventory_item(&mut crate::script::model_mut_of(lua), id);
            Ok(())
        })?,
    )?;
    g.set(
        "IsInventoryItemLocked",
        lua.create_function(|lua, id: Value| {
            let Some(id) = live_id(lua, &id)? else {
                return Ok(Value::Nil);
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(is_inventory_item_locked(&model, id)))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::cursor::{
        CursorAction, CursorAmmo, CursorItem, CursorMoney, CursorPayload, CursorSpell,
        EQUIPMENT_BAG,
    };
    use crate::script::live::TestTargeting;
    use crate::script::{
        BagRequest, ContainerMove, ContainerSlot, ContainerState, EquipBypass, EquipFacts,
        InvSlotView, ItemTemplateView, PlayerReqState, ScriptCall, SoundRequest, UiScript,
    };

    /// Head (1), a ring in finger slot 11 that also fits 12, and Tabard (19).
    fn doll_slots() -> crate::script::InventorySlots {
        let mut slots: crate::script::InventorySlots = Default::default();
        slots[1] = Some(InvSlotView {
            guid: 0,
            gems: [0; 3],
            duration_ms: None,
            already_bound: false,
            bar_placeable: true,
            durability: None,
            flags: 0,
            item_id: 1234,
            icon: Some("Interface\\Icons\\INV_Helmet_01".into()),
            count: 1,
            contents_count: None,
            quality: 2,
            name: Some("Test Helm".into()),
            link: Some("|cff1eff00|Hitem:1234:0:0:0|h[Test Helm]|h|r".into()),
            locked: false,
            equip: crate::script::EquipFacts::inventory(1),
            creator: None,
            enchants: Vec::new(),
        });
        slots[11] = Some(InvSlotView {
            guid: 0,
            gems: [0; 3],
            duration_ms: None,
            already_bound: false,
            bar_placeable: true,
            durability: None,
            flags: 0,
            item_id: 555,
            icon: Some("Interface\\Icons\\INV_Jewelry_Ring_01".into()),
            count: 1,
            contents_count: None,
            quality: 1,
            name: Some("Test Ring".into()),
            link: Some("|cffffffff|Hitem:555:0:0:0|h[Test Ring]|h|r".into()),
            locked: false,
            equip: crate::script::EquipFacts::inventory(11), // either finger: the doll-to-doll swap
            creator: None,
            enchants: Vec::new(),
        });
        slots[19] = Some(InvSlotView {
            guid: 0,
            gems: [0; 3],
            duration_ms: None,
            already_bound: false,
            bar_placeable: true,
            durability: None,
            flags: 0,
            item_id: 999,
            icon: Some("Interface\\Icons\\INV_Shirt_White_01".into()),
            count: 1,
            contents_count: None,
            quality: 1,
            name: Some("Test Tabard".into()),
            link: Some("|cffffffff|Hitem:999:0:0:0|h[Test Tabard]|h|r".into()),
            locked: false,
            equip: crate::script::EquipFacts::inventory(19),
            creator: None,
            enchants: Vec::new(),
        });
        slots
    }

    fn one_fitting_bag_item() -> ContainerState {
        let mut slots = std::collections::HashMap::new();
        slots.insert(
            1,
            ContainerSlot {
                guid: 0,
                gems: [0; 3],
                quest_item: false,
                start_quest: 0,
                used_charges: false,
                duration_ms: None,
                petition: None,
                already_bound: false,
                bar_placeable: true,
                durability: None,
                texture: Some("Interface\\Icons\\INV_Helmet_02".into()),
                count: 1,
                quality: Some(3),
                item_id: 2000,
                link: Some("|cff0070dd|Hitem:2000:0:0:0|h[Another Helm]|h|r".into()),
                locked: false,
                equip: crate::script::EquipFacts::inventory(1), // fits HeadSlot only
                cooldown: None,
                readable: false,
                creator: None,
                flags: 0,
                enchants: Vec::new(),
            },
        );
        ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 16,
            slots,
        }
    }

    #[test]
    fn pickup_from_doll_slot_holds_and_locks() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());

        assert!(!s.eval::<bool>("return IsInventoryItemLocked(1)").unwrap());
        assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        let held = s.cursor_item().expect("picked up");
        assert_eq!(
            (held.bag, held.slot, held.item_id),
            (EQUIPMENT_BAG, 1, 1234)
        );
        assert_eq!(held.equip, crate::script::EquipFacts::inventory(1));
        assert!(s.eval::<bool>("return IsInventoryItemLocked(1)").unwrap());
        assert!(s.eval::<bool>("return CursorHasItem()").unwrap());
    }

    #[test]
    fn pickup_same_doll_slot_cancels_no_move() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        assert!(s.cursor_item().is_none());
        assert!(s.waiting_moves().is_empty());
        assert!(!s.eval::<bool>("return IsInventoryItemLocked(1)").unwrap());
    }

    /// `CursorCanGoInSlot` asks the slot check at the call (`0x7082b0`): a held two-hander enters
    /// the off hand when its bypass spell is learned and leaves it again when unlearned, the
    /// item still on the cursor.
    #[test]
    fn cursor_can_go_in_slot_follows_the_known_spell_while_the_item_stays_held() {
        let mut s = UiScript::new().unwrap();
        let mut slots = std::collections::HashMap::new();
        slots.insert(
            1,
            ContainerSlot {
                item_id: 3000,
                count: 1,
                equip: EquipFacts::new(2, 8, 17, 0),
                ..Default::default()
            },
        );
        s.set_container(
            0,
            Some(ContainerState {
                bag_family: 0,
                name: Some("Backpack".into()),
                num_slots: 16,
                slots,
            }),
        );
        s.set_inventory_slots(Default::default());
        let titans_grip = EquipBypass {
            item_class: 2,
            subclass_mask: 0xa1b3,
            inventory_type_mask: (1 << 21) | (1 << 22),
        };
        let known = |s: &mut UiScript, spells: Vec<EquipBypass>| {
            s.set_player_req_state(PlayerReqState {
                equip_bypasses: spells,
                ..Default::default()
            });
        };
        known(&mut s, vec![]);
        s.run("PickupContainerItem(0, 1)").unwrap();
        assert_eq!(s.cursor_item().unwrap().item_id, 3000);
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(17)").unwrap());
        known(&mut s, vec![titans_grip]);
        assert!(s.eval::<bool>("return CursorCanGoInSlot(17)").unwrap());
        assert_eq!(s.cursor_item().unwrap().item_id, 3000);
        known(&mut s, vec![]);
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(17)").unwrap());
        assert_eq!(s.cursor_item().unwrap().item_id, 3000);
        assert!(
            s.eval::<bool>("return CursorCanGoInSlot(16)").unwrap(),
            "the main hand still takes it without the spell"
        );
    }

    #[test]
    fn place_fitting_bag_item_onto_doll_slot_queues_move_and_clears() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.set_container(0, Some(one_fitting_bag_item()));

        s.run("PickupContainerItem(0, 1)").unwrap();
        assert_eq!(
            s.cursor_item().unwrap().equip,
            crate::script::EquipFacts::inventory(1)
        );

        assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        assert!(s.cursor_item().is_none(), "a plain clear, no hop");
        assert_eq!(
            s.waiting_moves(),
            vec![ContainerMove {
                src_bag: 0,
                src_slot: 1,
                dst_bag: EQUIPMENT_BAG,
                dst_slot: 1,
                count: None,
            }]
        );
    }

    /// A bag item dropped on a slot it does not fit auto-equips: no swap, the cursor cleared.
    #[test]
    fn a_misfit_from_a_bag_auto_equips() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        // The bag item only fits HeadSlot (1); try placing it on NeckSlot (2).
        s.set_container(0, Some(one_fitting_bag_item()));
        s.run("PickupContainerItem(0, 1)").unwrap();

        assert!(s.eval::<bool>("return PickupInventoryItem(2)").unwrap());
        assert!(s.cursor_item().is_none());
        assert!(s.waiting_moves().is_empty());
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);
    }

    /// A locked target refuses before the slot check (`0x5e8976` before `0x5e8991`): a misfit on
    /// a locked slot does nothing and keeps the cursor, sending no auto-equip.
    #[test]
    fn a_misfit_on_a_locked_slot_is_refused_before_its_fit_is_asked() {
        let mut s = UiScript::new().unwrap();
        let mut slots = doll_slots();
        let mut neck = slots[1].clone().unwrap();
        neck.item_id = 986;
        neck.locked = true;
        neck.equip = crate::script::EquipFacts::inventory(2);
        slots[2] = Some(neck);
        s.set_inventory_slots(slots);
        s.set_container(0, Some(one_fitting_bag_item()));
        s.run("PickupContainerItem(0, 1)").unwrap();

        assert!(
            !s.eval::<bool>("return PickupInventoryItem(2)").unwrap(),
            "the locked slot refuses the drop"
        );
        assert!(s.cursor_item().is_some(), "the cursor stays held");
        assert!(s.waiting_moves().is_empty());
        assert!(s.waiting_autoequips().is_empty());
    }

    /// A worn item dropped on a slot it does not fit goes back, with nothing sent.
    #[test]
    fn a_misfit_from_a_worn_slot_goes_back() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.run("PickupInventoryItem(1)").unwrap();

        assert!(s.eval::<bool>("return PickupInventoryItem(2)").unwrap());
        assert!(s.cursor_item().is_none());
        assert!(s.waiting_moves().is_empty());
        assert!(s.waiting_autoequips().is_empty());
    }

    #[test]
    fn doll_to_doll_ring_swap_fits_via_the_slot_table() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());

        assert!(s.eval::<bool>("return PickupInventoryItem(11)").unwrap());
        assert_eq!(
            s.cursor_item().unwrap().equip,
            crate::script::EquipFacts::inventory(11)
        );

        assert!(s.eval::<bool>("return PickupInventoryItem(12)").unwrap());
        assert!(s.cursor_item().is_none());
        assert_eq!(
            s.waiting_moves(),
            vec![ContainerMove {
                src_bag: EQUIPMENT_BAG,
                src_slot: 11,
                dst_bag: EQUIPMENT_BAG,
                dst_slot: 12,
                count: None,
            }]
        );
    }

    /// A split carry dropped on a fitting doll slot takes the whole-item swap and clears, as
    /// 12340 reads no split count on the drop (`0x5e8991` -> `0x5e89c0`).
    #[test]
    fn split_carry_swaps_onto_a_fitting_doll_slot() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        let mut state = one_fitting_bag_item();
        state.slots.get_mut(&1).unwrap().count = 5;
        s.set_container(0, Some(state));

        s.run("SplitContainerItem(0, 1, 2)").unwrap();
        let held = s.cursor_item().expect("a split carry");
        assert_eq!(held.count, Some(2));

        assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        assert!(s.cursor_item().is_none(), "the swap clears the cursor");
        assert_eq!(
            s.waiting_moves(),
            vec![ContainerMove {
                src_bag: 0,
                src_slot: 1,
                dst_bag: EQUIPMENT_BAG,
                dst_slot: 1,
                count: None,
            }]
        );
    }

    #[test]
    fn pickup_inventory_item_takes_a_bag_slot() {
        let mut s = UiScript::new().unwrap();
        let mut slots = doll_slots();
        slots[0] = Some(InvSlotView {
            durability: None,
            flags: 0,
            item_id: 2512,
            equip: Default::default(),
            ..Default::default()
        });
        // An equipped bag in Bag0Slot (id 20): inventory type 18 names the four bag slots.
        slots[20] = Some(InvSlotView {
            guid: 0,
            gems: [0; 3],
            duration_ms: None,
            already_bound: false,
            bar_placeable: true,
            durability: None,
            flags: 0,
            item_id: 4496,
            icon: Some("Interface\\Icons\\INV_Misc_Bag_08".into()),
            count: 1,
            contents_count: None,
            quality: 1,
            name: Some("Small Brown Pouch".into()),
            link: Some("|cffffffff|Hitem:4496:0:0:0|h[Small Brown Pouch]|h|r".into()),
            locked: false,
            equip: crate::script::EquipFacts::inventory(18),
            creator: None,
            enchants: Vec::new(),
        });
        s.set_inventory_slots(slots);

        // Bag0Slot (20) picks up the equipped bag.
        assert!(s.eval::<bool>("return PickupInventoryItem(20)").unwrap());
        let held = s.cursor_item().expect("bag picked up from the bar");
        assert_eq!(
            (held.bag, held.slot, held.item_id),
            (EQUIPMENT_BAG, 20, 4496)
        );
    }

    #[test]
    fn place_a_bag_onto_a_bag_slot_queues_the_equip_move() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        let mut slots = std::collections::HashMap::new();
        slots.insert(
            3,
            ContainerSlot {
                guid: 0,
                gems: [0; 3],
                quest_item: false,
                start_quest: 0,
                used_charges: false,
                duration_ms: None,
                petition: None,
                already_bound: false,
                bar_placeable: true,
                durability: None,
                texture: Some("Interface\\Icons\\INV_Misc_Bag_08".into()),
                count: 1,
                quality: Some(1),
                item_id: 4496,
                link: Some("|cffffffff|Hitem:4496:0:0:0|h[Small Brown Pouch]|h|r".into()),
                locked: false,
                equip: crate::script::EquipFacts::inventory(18), // INVTYPE_BAG → any bag slot
                cooldown: None,
                readable: false,
                creator: None,
                flags: 0,
                enchants: Vec::new(),
            },
        );
        s.set_container(
            0,
            Some(ContainerState {
                bag_family: 0,
                name: Some("Backpack".into()),
                num_slots: 16,
                slots,
            }),
        );
        s.run("PickupContainerItem(0, 3)").unwrap();
        assert!(s.eval::<bool>("return CursorCanGoInSlot(21)").unwrap());

        assert!(s.eval::<bool>("return PickupInventoryItem(21)").unwrap());
        assert!(s.cursor_item().is_none(), "a plain clear on place");
        assert_eq!(
            s.waiting_moves(),
            vec![ContainerMove {
                src_bag: 0,
                src_slot: 3,
                dst_bag: EQUIPMENT_BAG,
                dst_slot: 21,
                count: None,
            }]
        );
    }

    #[test]
    fn cursor_can_go_in_slot_per_arm() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());

        assert!(!s.eval::<bool>("return CursorCanGoInSlot(1)").unwrap());

        s.set_container(0, Some(one_fitting_bag_item()));
        s.run("PickupContainerItem(0, 1)").unwrap();
        assert!(s.eval::<bool>("return CursorCanGoInSlot(1)").unwrap());
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(2)").unwrap());
        s.run("ClearCursor()").unwrap();

        s.set_cursor_for_test(CursorPayload::Spell(CursorSpell {
            passive: false,
            book_slot: 1,
            book_type: "spell".into(),
            spell_id: 1,
            texture: None,
        }));
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(1)").unwrap());
        s.set_cursor_for_test(CursorPayload::Action(CursorAction {
            src_slot: 1,
            kind: 0,
            action: 1,
            texture: None,
        }));
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(1)").unwrap());
    }

    /// The table's relic, ring, trinket, bag and bank-bag answers at the verb (`0x7082b0`).
    #[test]
    fn cursor_can_go_in_slot_answers_relic_ring_trinket_bag_and_bank_bags() {
        let mut s = UiScript::new().unwrap();
        fn hold(s: &mut UiScript, equip: EquipFacts) {
            s.set_cursor_for_test(CursorPayload::Item(CursorItem {
                bag: 0,
                slot: 1,
                guid: 0,
                item_id: 3000,
                texture: None,
                link: None,
                count: None,
                quality: None,
                bar_placeable: false,
                equip,
            }));
        }
        let can = |s: &UiScript, slot: u32| {
            s.eval::<bool>(&format!("return CursorCanGoInSlot({slot})"))
                .unwrap()
        };
        hold(&mut s, EquipFacts::inventory(11));
        assert!(can(&s, 11) && can(&s, 12) && !can(&s, 1), "ring");
        hold(&mut s, EquipFacts::inventory(12));
        assert!(can(&s, 13) && can(&s, 14) && !can(&s, 11), "trinket");
        hold(&mut s, EquipFacts::new(1, 0, 18, 0));
        assert!(
            can(&s, 20) && can(&s, 23) && !can(&s, 1) && can(&s, 68),
            "bag and bank bag"
        );
        hold(&mut s, EquipFacts::inventory(28));
        assert!(
            !can(&s, 18) && !can(&s, 15),
            "a relic without the relic flag"
        );
        hold(&mut s, EquipFacts::inventory(15));
        assert!(can(&s, 18), "a ranged weapon without the relic flag");
        s.set_player_req_state(PlayerReqState {
            class_flags: 0x8,
            ..Default::default()
        });
        hold(&mut s, EquipFacts::inventory(28));
        assert!(can(&s, 18), "a relic class's relic");
        hold(&mut s, EquipFacts::inventory(15));
        assert!(!can(&s, 18), "a relic class's ranged weapon");
        hold(&mut s, EquipFacts::inventory(1));
        for slot in 68..=74 {
            assert!(can(&s, slot), "bank bag {slot}");
        }
    }

    #[test]
    fn auto_equip_cursor_item_queues_source_and_clears() {
        let mut s = UiScript::new().unwrap();
        s.set_container(0, Some(one_fitting_bag_item()));
        s.run("PickupContainerItem(0, 1)").unwrap();

        assert!(s.eval::<bool>("return AutoEquipCursorItem()").unwrap());
        assert!(s.cursor_item().is_none());
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);
    }

    /// The auto-equip's bind question returns before the send's clear (`0x6dfe31`), as a record still out does (`0x6dfd99`), whose landing equips the item if it is still the one held (`0x6dbbe0`); no item object moves nothing (`0x6dfd45`).
    #[test]
    fn auto_equip_cursor_item_keeps_the_cursor_through_its_question_and_its_wait() {
        use crate::script::container::SwapGate;
        let item_id = one_fitting_bag_item().slots[&1].item_id;
        let locked = |s: &UiScript| {
            s.eval::<bool>("return select(3, GetContainerItemInfo(0, 1)) == 1")
                .unwrap()
        };

        let mut s = UiScript::new().unwrap();
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_swap_gate(0, 1, SwapGate::Ask(item_id));
        s.run("PickupContainerItem(0, 1)").unwrap();
        crate::script::tick::fired::take();
        assert!(!s.eval::<bool>("return AutoEquipCursorItem()").unwrap());
        assert!(crate::script::tick::fired::names().is_empty());
        assert!(s.cursor_item().is_some() && locked(&s));
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);

        let mut s = UiScript::new().unwrap();
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_swap_gate(0, 1, SwapGate::Refuse);
        s.run("PickupContainerItem(0, 1) AutoEquipCursorItem()")
            .unwrap();
        assert!(s.cursor_item().is_some() && s.waiting_autoequips().is_empty());

        let mut s = UiScript::new().unwrap();
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_swap_gate(0, 1, SwapGate::Wait(item_id));
        s.run("PickupContainerItem(0, 1) AutoEquipCursorItem()")
            .unwrap();
        assert!(s.cursor_item().is_some() && s.waiting_autoequips().is_empty());
        // Another record landing equips nothing; the held item's own does.
        s.set_swap_gate(0, 1, SwapGate::Send);
        s.item_record_callback(item_id + 1, true, crate::script::ItemRecordWait::AutoEquip);
        assert!(s.cursor_item().is_some());
        s.item_record_callback(item_id, true, crate::script::ItemRecordWait::AutoEquip);
        assert!(s.cursor_item().is_none() && locked(&s));
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);
    }

    /// A split carry auto-equips and clears like a whole stack, as 12340 reads no split count
    /// (`0x6dfc40`).
    #[test]
    fn auto_equip_cursor_item_puts_a_worn_item_back_and_auto_equips_a_split_carry() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());

        s.run("PickupInventoryItem(1)").unwrap();
        assert!(s.eval::<bool>("return AutoEquipCursorItem()").unwrap());
        assert!(s.cursor_item().is_none(), "put back");
        assert!(s.waiting_autoequips().is_empty());

        let mut state = one_fitting_bag_item();
        state.slots.get_mut(&1).unwrap().count = 5;
        s.set_container(0, Some(state));
        s.run("SplitContainerItem(0, 1, 2)").unwrap();
        assert!(s.eval::<bool>("return AutoEquipCursorItem()").unwrap());
        assert!(
            s.cursor_item().is_none(),
            "the split auto-equips and clears"
        );
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);
    }

    #[test]
    fn use_inventory_item_queues_the_id() {
        let mut s = UiScript::new().unwrap();
        s.run("UseInventoryItem(1)").unwrap();
        s.run("UseInventoryItem(19)").unwrap();
        assert_eq!(s.take_inventory_uses(), vec![1, 19]);
        assert!(s.take_inventory_uses().is_empty(), "drained");
    }

    /// A right-click clears the cursor before it reads the slot: a held item goes back, and the
    /// worn item is still used.
    #[test]
    fn right_click_puts_a_held_item_back_then_uses_the_worn_one() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.run("PickupInventoryItem(11)").unwrap();
        assert!(s.cursor_item().is_some());

        s.run("UseInventoryItem(19)").unwrap();
        assert!(s.cursor_payload().is_none(), "the ring went back");
        assert!(
            !s.eval::<bool>("return IsInventoryItemLocked(11)").unwrap(),
            "its slot unlocks"
        );
        assert!(s.waiting_moves().is_empty(), "never placed");
        assert_eq!(s.take_inventory_uses(), vec![19]);
    }

    #[test]
    fn repair_mode_queues_an_equipped_slot_without_picking_it_up() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.set_merchant(Some(crate::script::MerchantState {
            can_repair: true,
            ..Default::default()
        }));
        s.run("ShowRepairCursor()").unwrap();

        assert!(!s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        assert!(!s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
        s.run("UseInventoryItem(1)").unwrap();
        assert!(s.cursor_item().is_none());
        assert_eq!(s.waiting_worn_repairs(), vec![1, 1, 1]);
        assert!(s.take_inventory_uses().is_empty(), "no item-use intent");
        assert!(s.waiting_worn_repairs().is_empty(), "drained");
    }

    #[test]
    fn repair_mode_follows_the_doll_clicks_order() {
        use crate::script::cursor::CursorMoney;
        let mut s = UiScript::new().unwrap();
        let mut slots = doll_slots();
        if let Some(head) = slots[1].as_mut() {
            head.locked = true;
        }
        s.set_inventory_slots(slots);
        s.model_mut().repair_mode = true;

        s.run("PickupInventoryItem(1)").unwrap();
        assert!(
            s.waiting_worn_repairs().is_empty(),
            "a locked item does nothing"
        );
        let coins = CursorPayload::Money(CursorMoney { copper: 50 });
        s.model_mut().cursor = Some(coins.clone());
        s.run("PickupInventoryItem(11)").unwrap();
        assert_eq!(s.waiting_worn_repairs(), vec![11], "coins do not block it");
        assert_eq!(s.cursor_payload(), Some(coins), "and stay held");

        // A held item takes the click first: the ring goes back, nothing repairs.
        s.model_mut().cursor = None;
        s.model_mut().repair_mode = false;
        s.run("PickupInventoryItem(11)").unwrap();
        s.model_mut().repair_mode = true;
        s.run("PickupInventoryItem(11)").unwrap();
        assert!(s.cursor_payload().is_none());
        assert!(s.waiting_worn_repairs().is_empty());
    }

    #[test]
    fn repair_mode_right_click_puts_a_held_item_back_then_repairs() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.run("PickupInventoryItem(11)").unwrap();
        assert!(s.cursor_item().is_some());
        s.model_mut().repair_mode = true;

        s.run("UseInventoryItem(19)").unwrap();
        assert!(s.cursor_payload().is_none(), "the ring went back");
        assert!(s.waiting_moves().is_empty(), "never placed");
        assert_eq!(s.waiting_worn_repairs(), vec![19]);
        assert!(s.take_inventory_uses().is_empty(), "no use either");
    }

    /// The bank vault (40-67) and bank bag (68-74) slots answer only with a banker open; the
    /// keyring (87-118) needs none (`0x5e8623`-`0x5e8640`).
    #[test]
    fn pickup_inventory_item_takes_bank_slots_with_a_banker_and_keyring_always() {
        fn bag_with_helm() -> ContainerState {
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                1,
                ContainerSlot {
                    guid: 0x77,
                    item_id: 4242,
                    count: 1,
                    equip: EquipFacts::inventory(1),
                    ..Default::default()
                },
            );
            ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 28,
                slots,
            }
        }
        let mut s = UiScript::new().unwrap();
        s.set_container(-1, Some(bag_with_helm()));
        s.set_container(-2, Some(bag_with_helm()));
        let mut open = crate::script::live::TestView {
            banker: Some(0x42),
            ..Default::default()
        };
        crate::script::live::lending(&mut open, || {
            assert!(s.eval::<bool>("return PickupInventoryItem(40)").unwrap());
            assert_eq!(s.cursor_item().map(|i| i.item_id), Some(4242));
            s.run("ClearCursor()").unwrap();
        });
        let mut closed = crate::script::live::TestView::default();
        crate::script::live::lending(&mut closed, || {
            assert!(
                !s.eval::<bool>("return PickupInventoryItem(40)").unwrap(),
                "the bank vault needs a banker"
            );
            assert!(
                !s.eval::<bool>("return PickupInventoryItem(68)").unwrap(),
                "the bank bag slot too"
            );
            assert!(
                s.eval::<bool>("return PickupInventoryItem(87)").unwrap(),
                "the keyring needs none"
            );
            assert_eq!(s.cursor_item().map(|i| i.item_id), Some(4242));
        });
    }

    /// A vault item reached two ways is the same item by its guid (`0x5e8950`, `0x5e86d6`): the
    /// click on its player-array slot clears the cursor, no swap sent.
    #[test]
    fn pickup_inventory_item_clears_the_cursor_for_the_same_vault_item() {
        fn vault() -> ContainerState {
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                1,
                ContainerSlot {
                    guid: 0x77,
                    item_id: 4242,
                    count: 1,
                    equip: EquipFacts::inventory(1),
                    ..Default::default()
                },
            );
            ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 28,
                slots,
            }
        }
        let mut s = UiScript::new().unwrap();
        s.set_container(-1, Some(vault()));
        s.set_inventory_slots(Default::default());
        s.run("PickupContainerItem(-1, 1)").unwrap();
        assert_eq!(
            s.cursor_item().map(|i| (i.bag, i.slot, i.guid)),
            Some((-1, 1, 0x77))
        );
        let mut open = crate::script::live::TestView {
            banker: Some(0x42),
            ..Default::default()
        };
        crate::script::live::lending(&mut open, || {
            assert!(s.eval::<bool>("return PickupInventoryItem(40)").unwrap());
        });
        assert!(s.cursor_item().is_none(), "the same item clears the cursor");
        assert!(s.waiting_moves().is_empty(), "no swap goes out");
    }

    /// `EquipCursorItem` (`0x51a48e`, `0x51a505`): the same vault item reached through its
    /// player-array slot clears the cursor with nothing sent.
    #[test]
    fn equip_cursor_item_clears_the_cursor_for_the_same_vault_item() {
        let mut slots = std::collections::HashMap::new();
        slots.insert(
            1,
            ContainerSlot {
                guid: 0x77,
                item_id: 4242,
                count: 1,
                equip: EquipFacts::inventory(1),
                ..Default::default()
            },
        );
        let mut s = UiScript::new().unwrap();
        s.set_container(
            -1,
            Some(ContainerState {
                bag_family: 0,
                name: None,
                num_slots: 28,
                slots,
            }),
        );
        s.set_inventory_slots(Default::default());
        s.run("PickupContainerItem(-1, 1)").unwrap();
        s.run("EquipCursorItem(40)").unwrap();
        assert!(s.cursor_item().is_none(), "the same item clears the cursor");
        assert!(s.waiting_moves().is_empty(), "no swap goes out");
    }

    /// A misfit held from the bank vault or keyring auto-equips like a bag item (`0x6dfcf3`
    /// clears only a player-array slot below 0x17; every other source sends, `0x6dfe89`).
    #[test]
    fn a_misfit_from_the_vault_or_keyring_auto_equips() {
        for bag in [-1i64, -2] {
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                1,
                ContainerSlot {
                    guid: 0x77,
                    item_id: 4242,
                    count: 1,
                    equip: EquipFacts::new(2, 8, 17, 0),
                    ..Default::default()
                },
            );
            let mut s = UiScript::new().unwrap();
            s.set_inventory_slots(doll_slots());
            s.set_container(
                bag,
                Some(ContainerState {
                    bag_family: 0,
                    name: None,
                    num_slots: 28,
                    slots,
                }),
            );
            s.run(&format!("PickupContainerItem({bag}, 1)")).unwrap();
            assert!(
                s.eval::<bool>("return PickupInventoryItem(17)").unwrap(),
                "bag {bag}: the misfit takes the auto-equip arm"
            );
            assert!(s.cursor_item().is_none(), "bag {bag}: the cursor clears");
            assert_eq!(s.waiting_autoequips(), vec![(bag, 1)]);
            assert!(s.waiting_moves().is_empty());
        }
    }

    #[test]
    fn is_inventory_item_locked_reads_held_or_fed() {
        let mut s = UiScript::new().unwrap();
        let mut slots = doll_slots();
        slots[19].as_mut().unwrap().locked = true; // the app's own PendingItemOps feed
        s.set_inventory_slots(slots);

        assert!(
            s.eval::<bool>("return IsInventoryItemLocked(19)").unwrap(),
            "fed lock"
        );
        assert!(!s.eval::<bool>("return IsInventoryItemLocked(1)").unwrap());

        s.run("PickupInventoryItem(1)").unwrap();
        assert!(
            s.eval::<bool>("return IsInventoryItemLocked(1)").unwrap(),
            "held-here lock"
        );
    }

    /// `EquipCursorItem` (`0x51a3d0`): nothing held does nothing and nothing is returned; a fitting item swaps into the slot, whose item locks after the swap (`0x51a4ce`, `0x51a4db`); a misfit auto-equips with the bind question off (`0x51a51a`); the slot's own item and a misfit off a worn slot only clear (`0x51a505`); a non-number raises.
    #[test]
    fn equip_cursor_item_swaps_a_fit_and_auto_equips_a_misfit_unasked() {
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.set_container(0, Some(one_fitting_bag_item()));
        assert!(s.eval::<bool>("return EquipCursorItem(1) == nil").unwrap());
        assert!(
            s.cursor_item().is_none(),
            "an empty cursor picks nothing up"
        );

        s.run("PickupContainerItem(0, 1)").unwrap();
        assert!(s.eval::<bool>("return EquipCursorItem(1) == nil").unwrap());
        assert!(s.cursor_item().is_none());
        assert_eq!(
            s.waiting_moves(),
            vec![ContainerMove {
                src_bag: 0,
                src_slot: 1,
                dst_bag: EQUIPMENT_BAG,
                dst_slot: 1,
                count: None,
            }]
        );
        assert!(s
            .eval::<bool>("return IsInventoryItemLocked(1) == 1")
            .unwrap());

        // A slot the item does not fit: the auto-equip, asked nothing even when its gate would ask.
        let mut s = UiScript::new().unwrap();
        s.set_inventory_slots(doll_slots());
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_swap_gate(0, 1, crate::script::container::SwapGate::Ask(0));
        s.run("PickupContainerItem(0, 1) EquipCursorItem(5)")
            .unwrap();
        assert!(s.cursor_item().is_none());
        assert!(s.waiting_moves().is_empty() && s.waiting_autoequips().is_empty());
        assert_eq!(s.waiting_autoequips_unasked(), vec![(0, 1)]);

        // The slot's own item, and a worn item on a slot it does not fit, only clear.
        s.run("PickupInventoryItem(1) EquipCursorItem(1)").unwrap();
        assert!(s.cursor_item().is_none());
        s.run("PickupInventoryItem(1) EquipCursorItem(5)").unwrap();
        assert!(s.cursor_item().is_none());
        assert!(s.waiting_moves().is_empty());
        assert!(s.waiting_autoequips_unasked().is_empty());
        assert!(s.run("EquipCursorItem('x')").is_err());
    }

    /// The targeting cursor's item picks a fixture recorded with no host lent, as `(bag, slot)`.
    fn slot_picks(s: &mut UiScript) -> Vec<(i64, u32)> {
        s.take_item_pick_calls()
            .into_iter()
            .filter_map(|p| match p {
                crate::script::ItemPick::Slot { bag, slot } => Some((bag, slot)),
                _ => None,
            })
            .collect()
    }

    /// The held-payload test runs first in both seams, the bag's and the doll's; only the doll's click binds an armed spell's item.
    #[test]
    fn the_armed_item_half_reroutes_bag_and_doll_clicks() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_inventory_slots(doll_slots());
            s.set_container(0, Some(one_fitting_bag_item()));

            // Unarmed, both seams do their ordinary gesture and queue nothing.
            assert!(s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
            assert!(s.cursor_item().is_some());
            assert!(slot_picks(&mut s).is_empty());

            // Armed but holding: the payload wins.
            s.set_item_pick_armed(true);
            s.run("PickupContainerItem(0, 1)").unwrap();
            assert!(
                slot_picks(&mut s).is_empty(),
                "a click while carrying an item is a place, not a bind"
            );

            // Armed with an empty cursor: the doll binds and leaves the cursor empty. A fresh pair of items: the place left its two locked (`0x5d82af`, `0x6dfc0d`), and a locked item does not bind (`0x5e882c`).
            assert!(s.cursor_item().is_none());
            assert!(!s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
            assert!(slot_picks(&mut s).is_empty(), "a locked item does not bind");
            let mut s = UiScript::new().unwrap();
            s.set_inventory_slots(doll_slots());
            s.set_container(0, Some(one_fitting_bag_item()));
            s.set_item_pick_armed(true);
            assert!(!s.eval::<bool>("return PickupInventoryItem(1)").unwrap());
            assert_eq!(
                slot_picks(&mut s),
                vec![(EQUIPMENT_BAG, 1)],
                "the doll's click binds its item (`0x5e884f`)"
            );
            assert!(s.cursor_item().is_none(), "a bind never stages a payload");
            // The bag's click binds nothing: it takes the item up as on any empty cursor (`0x5d8228`); the stock button routes a targeting click to `UseContainerItem` (`0x5d874c`).
            s.run("PickupContainerItem(0, 1)").unwrap();
            assert!(slot_picks(&mut s).is_empty());
            assert!(s.cursor_item().is_some_and(|i| (i.bag, i.slot) == (0, 1)));
        });
    }

    /// With the host's state lent `AutoEquipCursorItem` files its question and signals `AUTOEQUIP_BIND_CONFIRM` inside the call (`0x6dfdc8`, `0x6dfe31`), the cursor still holding.
    #[test]
    fn auto_equip_cursor_item_signals_its_question_inside_the_call() {
        use crate::script::container::SwapGate;
        use crate::script::{HostAnswer, HostAsk};
        let item_id = one_fitting_bag_item().slots[&1].item_id;
        let mut s = UiScript::new().unwrap();
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_swap_gate(0, 1, SwapGate::Ask(item_id));
        s.run(
            r#"local f = CreateFrame("Frame")
               f:RegisterEvent("AUTOEQUIP_BIND_CONFIRM")
               f:SetScript("OnEvent", function(_, _, index) ASKED = { index, CursorHasItem(), SEEN } end)
               PickupContainerItem(0, 1)"#,
        )
        .unwrap();
        crate::script::tick::fired::take();
        let asked = crate::script::calls::in_call::run(
            &mut s,
            Some(HostAnswer::BindIndex(0)),
            "AutoEquipCursorItem() SEEN = true",
        );
        assert_eq!(asked, [HostAsk::BindAutoEquip { bag: 0, slot: 1 }]);
        assert_eq!(
            crate::script::tick::fired::names(),
            ["AUTOEQUIP_BIND_CONFIRM"]
        );
        assert!(s
            .eval::<bool>("return ASKED[1] == 0 and ASKED[2] == 1 and ASKED[3] == nil")
            .unwrap());
        assert!(s.cursor_item().is_some() && s.waiting_autoequips().is_empty());
    }

    const ARROW: u32 = 2512;
    const ARROW_LINK: &str = "|cffffffff|Hitem:2512:0:0:0|h[Rough Arrow]|h|r";

    /// The doll with arrows loaded, `carried` of them in the bags.
    fn ammo_loaded(carried: u32, link: Option<&str>) -> UiScript {
        let mut s = UiScript::new().unwrap();
        let mut slots = doll_slots();
        slots[0] = Some(InvSlotView {
            item_id: ARROW,
            count: carried,
            icon: Some("Interface\\Icons\\INV_Ammo_Arrow_02".into()),
            link: link.map(String::from),
            ..slots[1].clone().expect("the helm")
        });
        s.set_inventory_slots(slots);
        s
    }

    /// The `CMSG_SET_AMMO` entries sent since the last take.
    fn ammo_sends(s: &mut UiScript) -> Vec<u32> {
        s.take_calls_where(|c| match c {
            ScriptCall::Bag(BagRequest::SetAmmo { entry }) => Some(*entry),
            _ => None,
        })
    }

    fn held_ammo() -> CursorPayload {
        CursorPayload::Ammo(CursorAmmo {
            item_id: ARROW,
            texture: Some("Interface\\Icons\\INV_Ammo_Arrow_02".into()),
            link: Some(ARROW_LINK.into()),
        })
    }

    fn template(class: u32) -> ItemTemplateView {
        ItemTemplateView {
            class,
            ..Default::default()
        }
    }

    #[test]
    fn arrows_dropped_on_the_ammo_slot_load_by_entry() {
        let mut s = ammo_loaded(0, None);
        s.set_item_template(ARROW, template(6));
        let mut bag = one_fitting_bag_item();
        bag.slots.get_mut(&1).expect("slot 1").item_id = ARROW;
        s.set_container(0, Some(bag));
        s.run("PickupContainerItem(0, 1)").unwrap();

        s.run("PickupInventoryItem(0)").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![ARROW]);
        assert!(s.cursor_payload().is_none());
        assert!(s.waiting_autoequips().is_empty() && s.waiting_moves().is_empty());
        assert!(!s.model_ref().item_locks.contains(&(0, 1)), "unlocked");
    }

    #[test]
    fn another_item_dropped_on_the_ammo_slot_auto_equips() {
        let mut s = ammo_loaded(5, Some(ARROW_LINK));
        s.set_item_template(1, template(4));
        s.set_container(0, Some(one_fitting_bag_item()));
        s.run("PickupContainerItem(0, 1)").unwrap();

        s.run("PickupInventoryItem(0)").unwrap();
        assert_eq!(s.waiting_autoequips(), vec![(0, 1)]);
        assert!(s.cursor_payload().is_none());
    }

    #[test]
    fn a_click_takes_carried_ammo_off_the_slot() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.take_sounds();

        s.run("PickupInventoryItem(0)").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![0]);
        assert_eq!(s.cursor_payload(), Some(held_ammo()));
        assert_eq!(s.take_sounds(), [SoundRequest::ItemPickup(ARROW)]);
        assert!(s
            .eval::<bool>(
                "local kind, id, link = GetCursorInfo() \
                 return kind == 'item' and id == 2512 and link:find('Rough Arrow') ~= nil"
            )
            .unwrap());
        assert!(s.eval::<bool>("return CursorHasItem() == 1").unwrap());
        assert!(s.eval::<bool>("return CursorCanGoInSlot(0)").unwrap());
        assert!(!s.eval::<bool>("return CursorCanGoInSlot(1)").unwrap());
        assert!(!s.eval::<bool>("return IsInventoryItemLocked(0)").unwrap());
    }

    #[test]
    fn a_click_with_none_carried_only_clears() {
        let mut s = ammo_loaded(0, Some(ARROW_LINK));
        s.set_cursor_for_test(CursorPayload::Money(CursorMoney { copper: 5 }));

        s.run("PickupInventoryItem(0)").unwrap();
        assert!(ammo_sends(&mut s).is_empty());
        assert!(s.cursor_payload().is_none());
    }

    #[test]
    fn a_click_with_no_item_record_empties_the_slot_and_sets_no_cursor() {
        let mut s = ammo_loaded(200, None);
        let coins = CursorPayload::Money(CursorMoney { copper: 5 });
        s.set_cursor_for_test(coins.clone());

        s.run("PickupInventoryItem(0)").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![0]);
        assert_eq!(s.cursor_payload(), Some(coins));
    }

    /// A payload with no item guid gives way to the loaded ammo, repair mode or not.
    #[test]
    fn another_cursor_is_replaced_by_the_ammo() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.set_cursor_for_test(CursorPayload::Money(CursorMoney { copper: 5 }));

        s.run("ShowRepairCursor() PickupInventoryItem(0)").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![0]);
        assert_eq!(s.cursor_payload(), Some(held_ammo()));
    }

    #[test]
    fn held_ammo_dropped_back_on_the_slot_loads_again() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.set_cursor_for_test(held_ammo());
        s.take_sounds();

        s.run("PickupInventoryItem(0)").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![ARROW]);
        assert!(s.cursor_payload().is_none());
        assert_eq!(
            s.take_sounds(),
            [
                SoundRequest::ItemPutDown(ARROW),
                SoundRequest::KitName("INTERFACESOUND_CURSORDROPOBJECT".into()),
            ]
        );
    }

    #[test]
    fn auto_equip_loads_held_ammo() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.set_cursor_for_test(held_ammo());

        s.run("AutoEquipCursorItem()").unwrap();
        assert_eq!(ammo_sends(&mut s), vec![ARROW]);
        assert!(s.cursor_payload().is_none());
        assert!(s.waiting_autoequips().is_empty());
    }

    /// Held ammo goes on no other doll slot and no bar slot, and a bag slot only drops it.
    #[test]
    fn held_ammo_has_no_other_home() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.set_container(0, Some(one_fitting_bag_item()));
        s.set_cursor_for_test(held_ammo());

        s.run(
            "ShowRepairCursor() PickupInventoryItem(1) HideRepairCursor() PickupInventoryItem(2)",
        )
        .unwrap();
        s.run("PlaceAction(1) PickupAction(2) DeleteCursorItem() EquipCursorItem(1)")
            .unwrap();
        assert_eq!(s.cursor_payload(), Some(held_ammo()));
        assert!(s.waiting_repairs().is_empty() && s.waiting_worn_repairs().is_empty());
        assert!(!s.eval::<bool>("return HasAction(1)").unwrap());

        s.run("PickupContainerItem(0, 1)").unwrap();
        assert!(s.cursor_payload().is_none());
        assert!(ammo_sends(&mut s).is_empty() && s.waiting_moves().is_empty());
    }

    /// The ammo is a virtual item, which an object's or the sky's left click clears (`0x527873`).
    #[test]
    fn a_world_click_drops_held_ammo() {
        let mut s = ammo_loaded(200, Some(ARROW_LINK));
        s.set_cursor_for_test(held_ammo());

        s.clear_virtual_item_cursor();
        assert!(s.cursor_payload().is_none());
        assert!(ammo_sends(&mut s).is_empty());
    }
}
