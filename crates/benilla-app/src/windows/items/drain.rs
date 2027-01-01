//! The bag verbs' sends, each run inside the Lua call that made it ([`run_bag_request`]), and the
//! item uses, locking the items each send touches in
//! [`crate::items::pending_item_ops::PendingItemOps`].

use bevy::prelude::*;

use crate::windows::action::signals::SignalSink;

use benilla_protocol::messages::BAG_PLAYER_INVENTORY;
use benilla_ui::script::{item_lock_args, BagRequest, UiScript, EQUIPMENT_BAG};

use crate::items::pending_item_ops::PendingItemOps;
use crate::items::Items;
use crate::net::Objects;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};

use super::watch::LockStep;
use super::{slot_guid, slot_guid_count};
use benilla_ui::frames::items::{wire_pos, INVTYPE_AMMO};

/// A carried item's auto-equip (`0x6dfee0`): the item goes up on the cursor (`0x520770`), then
/// [`send_auto_equip`] runs as the held item's auto-equip, whose send clears the cursor with the
/// item left locked (`0x6dfebd`) and whose bind question leaves it held (`0x6dfe31`). An item in our
/// trade offer is refused first with `ERR_EQUIP_TRADE_ITEM`, nothing held or sent (`0x6dff3b` ->
/// `0x5864d0`, `0x6dff47`). The cursor writes go through the lent view, so they run on `ui` in the
/// caller's turn. Answers whether it sent.
pub(crate) fn auto_equip_item(
    ui: &mut UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    bag_index: u8,
    slot: u8,
    guid: Option<u64>,
    suppress: bool,
) -> bool {
    if guid.is_some_and(|g| gate.offered(g)) {
        crate::windows::action::show_in_turn(
            ui,
            "ui_items",
            benilla_ui::frames::action::errors::UiError::key("ERR_EQUIP_TRADE_ITEM"),
        );
        return false;
    }
    let held = guid.and(benilla_ui::frames::items::carried_lua_pos(bag_index, slot));
    if let Some((bag, lua_slot)) = held {
        ui.write(move |s| s.hold_bag_item(bag, lua_slot));
    }
    let sent = send_auto_equip(
        ui, gate, objects, items, commands, bag_index, slot, guid, suppress,
    );
    if sent && held.is_some() {
        ui.write(UiScript::clear_cursor_after_equip);
    }
    sent
}

/// The one auto-equip sender, as in the reference (`AutoEquipCursorItem`); answers whether it sent.
/// An ammo item loads by entry with `CMSG_SET_AMMO` and stays in its bag. An unbound, equippable
/// `bonding == 2` item raises `AUTOEQUIP_BIND_CONFIRM` and sends nothing unless `suppress`, the
/// reference's flag, which the accept's re-issue sets.
pub(crate) fn send_auto_equip(
    ui: &mut UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    bag_index: u8,
    slot: u8,
    guid: Option<u64>,
    suppress: bool,
) -> bool {
    if !suppress {
        if let Some(guid) = guid {
            if gate.equip_binds(objects, items, commands, guid) {
                gate.defer_equip(
                    ui,
                    crate::windows::bind_confirm::PendingEquip::AutoEquip {
                        bag_index,
                        slot,
                        guid,
                    },
                );
                return false;
            }
        }
    }
    let ammo_entry = guid.and_then(|guid| {
        let entry = objects.object(guid)?.object_entry()?;
        let t = items.template(entry, guid, commands)?;
        (t.inventory_type == INVTYPE_AMMO).then_some(entry)
    });
    if let Some(entry) = ammo_entry {
        debug!("ui_items: set ammo entry {entry} (wire {bag_index}/{slot})");
        let _ = commands.0.send(ClientCommand::SetAmmo { entry });
    } else if let Some(guid) = guid {
        // The item locks before the send (`0x6dfc40` calls `0x513740`); the ammo arm does not.
        debug!("ui_items: autoequip wire {bag_index}/{slot}");
        super::watch::lock_then_send_in_turn(
            ui,
            LockStep {
                guid,
                locked: true,
                args: super::watch::lock_args(objects, guid),
            },
            ClientCommand::AutoEquipItem { bag_index, slot },
        );
    } else {
        debug!("ui_items: autoequip wire {bag_index}/{slot}, no item to lock");
        let _ = commands
            .0
            .send(ClientCommand::AutoEquipItem { bag_index, slot });
    }
    true
}

/// The lock of an item whose packet is already out, as `UseContainerItem`'s sale and bank legs lock it (`0x513740`).
fn lock_sent(ui: &mut UiEvents, objects: &Objects, guid: u64) {
    let lock = LockStep {
        guid,
        locked: true,
        args: super::watch::lock_args(objects, guid),
    };
    ui.world(move |w| super::watch::lock_now(w, lock));
}

/// A bag verb's request inside the Lua call that made it, each at its own step: its raises fire
/// with the `World` lent before the call goes on, so the line after it, and every listener the
/// call raises, sees the packet sent and the item locked.
pub(crate) fn run_bag_request(world: &mut World, request: BagRequest) {
    use crate::ui_host::script_calls::in_call_step;
    fn step<I, M, S>(world: &mut World, system: S, input: I::Inner<'_>)
    where
        I: bevy::ecs::system::SystemInput + 'static,
        S: IntoSystem<I, (), M> + 'static,
    {
        in_call_step(world, |w| {
            crate::ui_host::script_calls::step_ran(w.run_system_cached_with(system, input));
        });
    }
    match request {
        BagRequest::Move(mv) => step(world, move_step, (mv, false)),
        BagRequest::BindAsk(mv) => step(world, move_step, (mv, true)),
        BagRequest::Destroy { bag, slot, count } => step(world, destroy_step, (bag, slot, count)),
        BagRequest::AutoEquip { bag, slot, ask } => step(world, auto_equip_step, (bag, slot, ask)),
        BagRequest::AutoStore(store) => step(world, auto_store_step, store),
        BagRequest::SetAmmo { entry } => step(world, set_ammo_step, entry),
        BagRequest::Repair { bag, slot } => step(world, repair_step, (bag, slot)),
        BagRequest::RepairWorn(id) => step(world, repair_step, (EQUIPMENT_BAG, id)),
        BagRequest::Wrap { gift, item } => step(world, wrap_step, (gift, item)),
        BagRequest::EquipAnswer(answer) => run_equip_answer(world, answer),
        BagRequest::ConfirmBindOnUse => step(world, bind_on_use_step, ()),
    }
}

/// The ammo slot's send: the server answers by moving `PLAYER_AMMO_ID`.
fn set_ammo_step(In(entry): In<u32>, commands: Res<NetCommands>) {
    debug!("ui_items: set ammo entry {entry}");
    let _ = commands.0.send(ClientCommand::SetAmmo { entry });
}

/// The held item's auto-equip (`0x6dfc40`) through [`send_auto_equip`], which locks the item before
/// the send (`0x6dfe81`, `0x6dfe89`); `EquipCursorItem`'s asks no bind question (`0x51a51a`).
fn auto_equip_step(
    In((bag, slot, ask)): In<(i64, u32, bool)>,
    mut ui: ResMut<UiEvents>,
    items: Res<Items>,
    objects: Objects,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    commands: Res<NetCommands>,
    mut gate: crate::windows::bind_confirm::BindGate,
) {
    let Some((bag_index, wire_slot)) = wire_pos(bag, slot) else {
        debug!("ui_items: autoequip ({bag}, {slot}) out of range — ignored");
        return;
    };
    let slot0 = u8::try_from(slot.saturating_sub(1)).unwrap_or(0);
    let guid = self_q
        .iter()
        .next()
        .and_then(|store| slot_guid(&store.0, bag, slot0, &objects));
    send_auto_equip(
        &mut ui, &mut gate, &objects, &items, &commands, bag_index, wire_slot, guid, !ask,
    );
}

/// `PutItemInBag`'s and `PutItemInBackpack`'s store (`0x5e8d30`). The destination is a bag, not a
/// slot: `CMSG_AUTOSTORE_BAG_ITEM` names `(srcbag, srcslot, dstbag)` and the server picks the slot
/// (`0x6dbb59`); a split carry sends `CMSG_SPLIT_ITEM` instead (`0x6dba3b`). Takes no lock.
fn auto_store_step(In(a): In<benilla_ui::script::BagAutoStore>, commands: Res<NetCommands>) {
    // A target no container id names goes out as the player slot holding it (`0x6dbb30`).
    let dst = match a.dst_player_slot {
        Some(slot) => Some((slot, 0)),
        None => wire_pos(a.dst_bag, 1),
    };
    let (Some((src_bag, src_slot)), Some((dst_bag, _))) = (wire_pos(a.src_bag, a.src_slot), dst)
    else {
        debug!("ui_items: bag autostore {a:?} out of range — ignored");
        return;
    };
    match a.count {
        None => {
            debug!(
                "ui_items: autostore lua {}/{} → bag {} (wire {src_bag}/{src_slot} → {dst_bag})",
                a.src_bag, a.src_slot, a.dst_bag
            );
            let _ = commands.0.send(ClientCommand::AutoStoreBagItem {
                src_bag,
                src_slot,
                dst_bag,
            });
        }
        Some(count) => {
            debug!(
                "ui_items: autostore split lua {}/{} → bag {} × {count} (wire {src_bag}/{src_slot} → {dst_bag})",
                a.src_bag, a.src_slot, a.dst_bag
            );
            let _ = commands.0.send(ClientCommand::SplitItem {
                src_bag,
                src_slot,
                dst_bag,
                // The reference's literal for no destination slot.
                dst_slot: 0xFF,
                count,
            });
        }
    }
}

/// `UseInventoryItem(id)`'s cursor legs inside its call (`0x5e8a60`), ahead of its use: with the
/// slot holding an item (`0x5e8aac`), a targeting cursor that takes no item is stopped
/// (`0x5e8ab2`-`0x5e8ac4`), and one still up binds the worn item (`0x5e8ac9` -> `0x5e8ade` ->
/// `0x5210d0`) and the call ends there; `true` when it bound. `UseItemByName` reaches the use with
/// neither (`0x51cd9d` -> `0x708c20`).
pub(crate) fn worn_item_cursor(world: &mut World, id: u32) -> bool {
    let slot = id.checked_sub(1).and_then(|s| u8::try_from(s).ok());
    let held = slot.is_some_and(|slot| {
        world
            .run_system_cached_with(
                |In(slot): In<u8>,
                 self_q: Query<&ObjectStore, With<SelfPlayer>>,
                 objects: Objects| {
                    self_q
                        .iter()
                        .next()
                        .and_then(|store| slot_guid(&store.0, EQUIPMENT_BAG, slot, &objects))
                        .is_some()
                },
                slot,
            )
            .unwrap_or(false)
    });
    if !(1..=19).contains(&id) || !held {
        return false;
    }
    // The targeting test (`0x7fd620`) and the item-wanted test (`0x7fd760`), the test the bag and
    // spell-target-item verbs share.
    let targeting = |world: &World| {
        world
            .get_resource::<crate::spell::SpellTargeting>()
            .filter(|t| t.active())
            .map(|t| benilla_ui::script::SpellTargetingLive {
                active: true,
                wants_item: t.wants(crate::spell::TargetingWants::Item),
                arms: t.arms(),
            })
    };
    if targeting(world).map(|t| t.item_leg()) == Some(benilla_ui::script::ItemCursorLeg::Stop) {
        crate::spell::targeting::stop_targeting_in_world(world);
    }
    // The second targeting test (`0x5e8ac9`): any cursor still up takes the worn item.
    if targeting(world).is_none() {
        return false;
    }
    crate::spell::targeting::commit_item_pick(
        world,
        benilla_ui::script::ItemPick::Slot {
            bag: EQUIPMENT_BAG,
            slot: id,
        },
    );
    true
}

/// What a `UseContainerItem` or `UseInventoryItem` call reads and writes.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ScriptItemUse<'w, 's> {
    /// `UseItemByName`'s target for the use this call runs, `None` the selection.
    aim: Local<'s, Option<crate::spell::cast_target::Aim>>,
    trade: Option<Res<'w, crate::windows::trade::TradeSession>>,
    self_q: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    /// The read call's queue, which runs it with the world once the use returns.
    queue: Commands<'w, 's>,
    targeting: crate::spell::cast_target::CastTargeting<'w, 's>,
    // The open arm's `CloseLoot(1, 0, 0)` (`0x6dcd9c`).
    loot: ResMut<'w, crate::windows::loot::LootState>,
    ladder: crate::spell::CastLadder<'w, 's>,
    gate: crate::windows::bind_confirm::BindGate<'w, 's>,
    /// The banker, the bank flag's (`0xbeb9a0`).
    bank: Option<NonSend<'w, crate::windows::bank::BankOpen>>,
}

/// The context a use runs in: the selection, or the unit `UseItemByName` named.
fn aimed<'a>(
    targeting: &'a crate::spell::cast_target::CastTargeting,
    aim: Option<crate::spell::cast_target::Aim>,
) -> crate::spell::cast_target::CastContext<'a> {
    aim.map_or_else(|| targeting.context(), |a| targeting.context_at(a))
}

/// `EquipItemByName`'s slotted send (`0x6dff90`): the soulbind deferral, then the lock and its
/// edge (`0x6e0136` -> `0x513740`) and `CMSG_AUTOEQUIP_ITEM_SLOT` (`0x6e016e`), in the caller's turn.
pub(crate) fn send_equip_to_slot(
    ui: &mut UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    store: Option<&ObjectStore>,
    (bag, slot, dst): (i64, u32, u8),
) {
    let (guid, _) = slot_guid_count(store, bag, slot, objects);
    if guid == 0 {
        return;
    }
    if gate.equip_binds(objects, items, commands, guid) {
        gate.defer_equip(
            ui,
            crate::windows::bind_confirm::PendingEquip::Slot { bag, slot, dst },
        );
        return;
    }
    super::watch::lock_then_send_in_turn(
        ui,
        LockStep {
            guid,
            locked: true,
            args: Some(item_lock_args(bag, slot)),
        },
        ClientCommand::AutoEquipItemSlot {
            item: guid,
            slot: dst,
        },
    );
}

impl ScriptItemUse<'_, '_> {
    /// `UseItemByName`'s use (`0x51cd00`): the item's own use, at `aim`.
    pub(crate) fn use_item_at(
        &mut self,
        ui: &mut UiEvents,
        bag: i64,
        slot: u32,
        aim: crate::spell::cast_target::Aim,
    ) {
        *self.aim = Some(aim);
        if bag == benilla_ui::script::EQUIPMENT_BAG {
            self.use_inventory_item(ui, slot);
        } else {
            self.use_item(ui, bag, slot);
        }
        *self.aim = None;
    }

    /// `EquipItemByName`'s send (`0x51cdb0`), an item in our trade offer refused (`0x6dffb8`).
    pub(crate) fn equip_item(&mut self, ui: &mut UiEvents, bag: i64, slot: u32, dst: Option<u8>) {
        let store = self.self_q.iter().next();
        let Some(dst) = dst else {
            let Some((bag_index, wire_slot)) = wire_pos(bag, slot) else {
                return;
            };
            let slot0 = u8::try_from(slot.saturating_sub(1)).unwrap_or(0);
            let guid = store.and_then(|s| slot_guid(&s.0, bag, slot0, &self.ladder.objects));
            auto_equip_item(
                ui,
                &mut self.gate,
                &self.ladder.objects,
                &self.ladder.items,
                &self.ladder.commands,
                bag_index,
                wire_slot,
                guid,
                false,
            );
            return;
        };
        // The offered-item test takes the item's guid (`0x6dffb8` -> `0x5864d0`).
        let (guid, _) = slot_guid_count(store, bag, slot, &self.ladder.objects);
        if self.trade.as_deref().is_some_and(|t| t.offers(guid)) {
            self.ladder
                .press
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_EQUIP_TRADE_ITEM",
                ));
            return;
        }
        send_equip_to_slot(
            ui,
            &mut self.gate,
            &self.ladder.objects,
            &self.ladder.items,
            &self.ladder.commands,
            store,
            (bag, slot, dst),
        );
    }

    /// `UseInventoryItem(id)`, a doll right-click, sent through [`super::send_item_use`], as the
    /// reference's doll click reaches the same item use a bag click does: a worn quest-starter
    /// offers its quest. Ids outside 1..=19 are refused.
    pub(crate) fn use_inventory_item(&mut self, ui: &mut UiEvents, id: u32) {
        let Self {
            aim,
            self_q,
            targeting,
            ladder,
            gate,
            ..
        } = self;
        if !(1..=19).contains(&id) {
            debug!("ui_items: UseInventoryItem({id}) out of range — ignored");
            return;
        }
        let slot = (id - 1) as u8;
        let (guid, start_quest, use_spell, entry, is_charter) = self_q
            .iter()
            .next()
            .and_then(|store| slot_guid(&store.0, EQUIPMENT_BAG, slot, &ladder.objects))
            .and_then(|guid| {
                let entry = ladder.objects.object(guid)?.object_entry()?;
                let t = ladder.items.template(entry, guid, &ladder.commands)?;
                Some((
                    Some(guid),
                    t.start_quest,
                    t.use_spell.map(|u| u.spell_id),
                    Some(entry),
                    t.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0,
                ))
            })
            .unwrap_or((None, 0, None, None, false));
        debug!("ui_items: use equipped item, lua slot {id} (wire 255/{slot})");
        super::send_item_use(
            benilla_ui::frames::items::ItemUse {
                guid,
                start_quest,
                bag_index: BAG_PLAYER_INVENTORY,
                slot,
                entry: entry.unwrap_or(0),
                use_spell,
                on_object: None,
                is_charter,
            },
            &aimed(targeting, **aim),
            ladder,
            ui,
            gate,
            false,
        );
    }

    /// `UseContainerItem(bag, slot)` outside repair mode: a sale with a merchant open, a bank
    /// move with the bank open, else the reference's equip-vs-use fork and use dispatcher.
    pub(crate) fn use_container_item(
        &mut self,
        ui: &mut UiEvents,
        bag: i64,
        slot: u32,
        vendor: Option<u64>,
    ) {
        self.use_at(ui, bag, slot, vendor, false);
    }

    /// The direct item use (`0x708c20`) on a bag item, `UseQuestLogSpecialItem`'s path: the use
    /// dispatcher alone, with no sale, bank move or equip.
    pub(crate) fn use_item(&mut self, ui: &mut UiEvents, bag: i64, slot: u32) {
        self.use_at(ui, bag, slot, None, true);
    }

    fn use_at(
        &mut self,
        ui: &mut UiEvents,
        bag: i64,
        slot: u32,
        vendor: Option<u64>,
        direct: bool,
    ) {
        let Self {
            aim,
            trade: _,
            self_q,
            queue,
            targeting,
            loot,
            ladder,
            gate,
            bank,
        } = self;
        let slot0 = u8::try_from(slot.saturating_sub(1)).ok();
        // With a merchant open, the click sells the whole stack (`CMSG_SELL_ITEM`, count 0).
        if let (false, Some(vendor)) = (direct, vendor) {
            let item_guid = self_q
                .iter()
                .next()
                .and_then(|store| slot_guid(&store.0, bag, slot0.unwrap_or(0), &ladder.objects));
            match item_guid {
                Some(guid) => {
                    debug!("ui_items: sell lua bag {bag} slot {slot} (item {guid:#x})");
                    let _ = ladder.commands.0.send(ClientCommand::SellItem {
                        vendor,
                        item_guid: guid,
                        count: 0,
                    });
                    // `0x5d8898`, after the send (`0x5d8891`).
                    lock_sent(ui, &ladder.objects, guid);
                }
                None => debug!("ui_items: sell on empty slot (bag {bag} slot {slot}) — ignored"),
            }
            return;
        }
        let Some((bag_index, wire_slot)) = wire_pos(bag, slot) else {
            debug!("ui_items: UseContainerItem({bag}, {slot}) out of range — ignored");
            return;
        };
        // With the bank open, a vault or bank-bag item withdraws (`CMSG_AUTOSTORE_BANK_ITEM`) and
        // any other deposits (`CMSG_AUTOBANK_ITEM`): the reference's bank flag, set for bags -1
        // and 5..11, picks the opcode. Doll clicks come through `use_inventory_item`, so worn gear
        // keeps its plain use.
        let bank_open = bank.as_ref().is_some_and(|b| b.banker.is_some());
        if !direct && bank_open {
            let withdrawing = bag == benilla_ui::frames::items::BANK_CONTAINER
                || (benilla_ui::frames::items::BANK_BAG_ID_FIRST
                    ..=benilla_ui::frames::items::BANK_BAG_ID_LAST)
                    .contains(&bag);
            let item_guid = self_q
                .iter()
                .next()
                .and_then(|store| slot_guid(&store.0, bag, slot0.unwrap_or(0), &ladder.objects));
            if withdrawing {
                debug!("ui_items: withdraw (lua bag {bag} → wire {bag_index}/{wire_slot})");
                let _ = ladder.commands.0.send(ClientCommand::AutoStoreBankItem {
                    bag: bag_index,
                    slot: wire_slot,
                });
            } else {
                debug!("ui_items: deposit (lua bag {bag} → wire {bag_index}/{wire_slot})");
                let _ = ladder.commands.0.send(ClientCommand::AutoBankItem {
                    bag: bag_index,
                    slot: wire_slot,
                });
            }
            // Either leg locks after its send (`0x5d8869`).
            if let Some(guid) = item_guid {
                lock_sent(ui, &ladder.objects, guid);
            }
            return;
        }
        // `None` (empty, or the template in flight) falls through to a plain use.
        let clicked = self_q
            .iter()
            .next()
            .and_then(|store| slot_guid(&store.0, bag, slot0.unwrap_or(0), &ladder.objects))
            .and_then(|guid| {
                let obj = ladder.objects.object(guid)?;
                let inst_flags = obj.item_flags().unwrap_or(0);
                let has_text = obj.item_has_text();
                let entry = obj.object_entry()?;
                let t = ladder.items.template(entry, guid, &ladder.commands)?;
                Some(Clicked {
                    guid,
                    entry,
                    class: t.class,
                    has_text,
                    inventory_type: t.inventory_type,
                    start_quest: t.start_quest,
                    use_spell: t.use_spell.map(|u| u.spell_id),
                    unwraps_gift: t.unwraps_gift(inst_flags),
                    begins_gift_wrap: t.begins_gift_wrap(inst_flags),
                    opens_loot: t.opens_loot(),
                    page_text: t.page_text,
                    is_charter: t.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0,
                })
            });

        // The reference's equip-vs-use fork: an equippable item auto-equips unless its `StartQuest`
        // (`[rec+0x1a8]`) is set. Everything below is the use dispatcher, in its own order.
        if let Some(c) = clicked.filter(|c| !direct && c.start_quest == 0 && c.inventory_type != 0)
        {
            // The held item's silent set and the clear after the send play its put-down alone (`0x6dff63`, `0x6dfebd`).
            auto_equip_item(
                ui,
                gate,
                &ladder.objects,
                &ladder.items,
                &ladder.commands,
                bag_index,
                wire_slot,
                Some(c.guid),
                false,
            );
            return;
        }
        // A Glyph-class template (16) fires `USE_GLYPH` (`0x5d8ad3`), then the direct use runs after its listeners at its own step (`0x5d8ae3` -> `0x708c20`).
        if let Some(c) = clicked.filter(|c| !direct && c.class == ITEM_CLASS_GLYPH) {
            ui.fire("USE_GLYPH", Vec::new());
            let aim = **aim;
            ui.world(move |w| {
                crate::ui_host::script_calls::press_step(w, direct_use_step, (c.guid, aim));
            });
            return;
        }
        // A wrapped gift unwraps with `CMSG_OPEN_ITEM`, first in the dispatcher, its kit played
        // ahead of the send (`0x6dce70`); the server swaps the entry back.
        if let Some(c) = clicked.filter(|c| c.unwraps_gift) {
            debug!(
                "ui_items: unwrap gift {:#x} (lua bag {bag} → wire {bag_index}/{wire_slot})",
                c.guid
            );
            ui.write(|s| s.play_sound_kit("UnwrapGift"));
            let _ = ladder.commands.0.send(ClientCommand::OpenItem {
                bag_index,
                slot: wire_slot,
            });
            return;
        }
        // Wrapping paper sends nothing: its slot locks and the cursor becomes mode 2 until a
        // left-click on a container slot sends `CMSG_WRAP_ITEM`.
        if let Some(c) = clicked.filter(|c| c.begins_gift_wrap) {
            debug!(
                "ui_items: arm gift wrap with {:#x} (lua bag {bag} slot {slot})",
                c.guid
            );
            // The arm locks the paper's slot through the lent view, so it runs in the caller's turn,
            // once this applier's hold on the `World` ends.
            ui.write(move |s| s.arm_gift_wrap(bag, slot));
            return;
        }
        // A quest-starter offers its quest, ahead of the readable and open arms.
        if let Some(c) = clicked.filter(|c| c.start_quest != 0) {
            debug!(
                "ui_items: quest-starter {:#x} offers quest {}",
                c.guid, c.start_quest
            );
            super::send_item_use(
                benilla_ui::frames::items::ItemUse {
                    guid: Some(c.guid),
                    start_quest: c.start_quest,
                    bag_index,
                    slot: wire_slot,
                    entry: c.entry,
                    use_spell: c.use_spell,
                    on_object: None,
                    is_charter: c.is_charter,
                },
                &aimed(targeting, **aim),
                ladder,
                ui,
                gate,
                false,
            );
            return;
        }
        // The requirement check follows the quest-starter arm and precedes the readable, open and
        // spell arms (`0x708eb9`).
        if let Some(c) = clicked {
            let enchant_skill = ladder
                .objects
                .object(c.guid)
                .and_then(|f| crate::items::use_enchant_skill(f, ladder.trade_window.1.as_deref()));
            if super::refuse_item_use(&ladder.use_reqs, c.entry, enchant_skill, &mut ladder.press) {
                return;
            }
        }
        // A book (a template with `PageText`) or a copied letter (`ITEM_FIELD_FLAGS & 0x200`) runs the read call with flag 0, so the open one closes, with no packet (`0x708f60`). It precedes the open arm, the inverse of the tooltip: an item both readable and lootable shows `<Right Click to Open>` and reads on click.
        if let Some(c) = clicked.filter(|c| c.page_text != 0 || c.has_text) {
            debug!("ui_items: read {:#x} (lua bag {bag} slot {slot})", c.guid);
            crate::windows::item_text::read_from_click(queue, c.guid);
            return;
        }
        // A lootable template sends `CMSG_OPEN_ITEM`, which the server answers with a loot window
        // on the item (`SpellHandler.cpp:227`). Unlike the tooltip line, the send tests neither the
        // lock id nor the unlocked bit, so a locked box sends and the server's
        // `EQUIP_ERR_ITEM_LOCKED` is the "Item is locked" line.
        if let Some(c) = clicked.filter(|c| c.opens_loot) {
            debug!(
                "ui_items: open item {:#x} (lua bag {bag} → wire {bag_index}/{wire_slot})",
                c.guid
            );
            // The item open (`0x6dcd70`): the open loot closes and the auto-loot flag is set first.
            let mut fallback_latch = crate::windows::loot::LootLatch::default();
            let latch = ladder
                .loot_latch
                .as_deref_mut()
                .unwrap_or(&mut fallback_latch);
            let closed = crate::windows::loot::close_interaction(
                loot,
                latch,
                &ladder.commands,
                true,
                &mut *ui,
            );
            // Inside the close (`0x5237ae`), ahead of the lock and the send below.
            crate::windows::loot::deselect_dead_in_turn(ui, closed);
            let (guid, _) = self_q
                .iter()
                .next()
                .map(|store| slot_guid_count(Some(store), bag, slot, &ladder.objects))
                .unwrap_or((0, 0));
            let lock = LockStep {
                guid,
                locked: true,
                args: Some(item_lock_args(bag, slot)),
            };
            let item = c.guid;
            // After the close's unlock in turn: the auto-loot flag and latch, the grey lock
            // (`0x6dcded`) and the send (`0x6dce3b`), in order in the applier's turn.
            ui.world(move |w| {
                arm_item_loot(w, item);
                super::watch::lock_now(w, lock);
                super::watch::send_now(
                    w,
                    ClientCommand::OpenItem {
                        bag_index,
                        slot: wire_slot,
                    },
                );
            });
            return;
        }
        // A plain use (food, potions, the hearthstone); quest-starters took the arm above.
        debug!("ui_items: use item (lua bag {bag} → wire {bag_index}/{wire_slot})");
        super::send_item_use(
            benilla_ui::frames::items::ItemUse {
                guid: clicked.map(|c| c.guid),
                start_quest: 0,
                bag_index,
                slot: wire_slot,
                entry: clicked.map_or(0, |c| c.entry),
                use_spell: clicked.and_then(|c| c.use_spell),
                on_object: None,
                is_charter: clicked.is_some_and(|c| c.is_charter),
            },
            &aimed(targeting, **aim),
            ladder,
            ui,
            gate,
            false,
        );
    }
}

/// The direct item use (`0x708c20`) on a bag item, at `aim` or the selection: the glyph arm's use after `USE_GLYPH`'s listeners.
fn direct_use_step(
    In((guid, aim)): In<(u64, Option<crate::spell::cast_target::Aim>)>,
    locks: Option<Res<PendingItemOps>>,
    mut items: ScriptItemUse,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    // An item a listener picked up or moved is locked, and a locked item is not used (`0x708c3e`).
    if locks.is_some_and(|l| l.is_locked(guid)) {
        return;
    }
    // Follow the original item across the listeners (`0x5d8ae1` passes it in ecx).
    let Some((bag, slot, _)) = items.self_q.single().ok().and_then(|store| {
        super::find_carried_at(&store.0, &items.ladder.objects, |item| item == guid)
    }) else {
        return;
    };
    *items.aim = aim;
    items.use_item(&mut ui, bag, slot);
    *items.aim = None;
    items.ladder.press.defer(&mut ui);
}

/// The item open's auto-loot flag and sweep (`0x6dcdc7`) and the latch on the item (`0x6dcdd4`), so its
/// type-1 `SMSG_LOOT_RESPONSE` passes.
fn arm_item_loot(world: &mut World, item: u64) {
    let auto = world
        .get_resource::<crate::windows::loot::LootConfig>()
        .is_some_and(|cfg| {
            crate::windows::loot::is_auto_looting(cfg, world.get_non_send_resource::<UiScript>())
        });
    // The open loot closed ahead of this, so the setter's sweep finds no window and raises nothing.
    let _ = bevy::ecs::system::RunSystemOnce::run_system_once(
        &mut *world,
        move |mut loot: ResMut<crate::windows::loot::LootState>,
              mut latch: ResMut<crate::windows::loot::LootLatch>,
              commands: Res<NetCommands>,
              ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>| {
            let mut nobody = Vec::new();
            let mut ui = ui;
            let sink: &mut dyn crate::windows::action::signals::SignalSink = match ui.as_deref_mut()
            {
                Some(ui) => ui,
                None => &mut nobody,
            };
            loot.set_auto_loot(auto, &mut latch, &commands, sink);
        },
    );
    if let Some(mut latch) = world.get_resource_mut::<crate::windows::loot::LootLatch>() {
        latch.0 = Some(item);
    }
}

/// A repair-mode click on a bag slot, or on a worn item's 1-based slot under [`EQUIPMENT_BAG`]:
/// the purse test, then `ITEM_REPAIR` and `CMSG_REPAIR_ITEM` (`0x5d8184`, `0x5d87c0`, `0x5e88cc`,
/// `0x5e8b4a`).
fn repair_step(
    In((bag, slot)): In<(i64, u32)>,
    mut ui: ResMut<UiEvents>,
    merchant: Option<Res<crate::windows::merchant::MerchantOpen>>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    objects: Objects,
    commands: Res<NetCommands>,
    mut purse: crate::windows::merchant::RepairPurse,
) {
    let (Some(vendor), Some(me)) = (
        merchant.as_ref().and_then(|m| m.vendor),
        self_q.iter().next(),
    ) else {
        return;
    };
    // A worn item is one of the doll's 19 slots.
    if bag == EQUIPMENT_BAG && !(1..=19).contains(&slot) {
        debug!("ui_items: repair on worn lua slot {slot}, out of range — ignored");
        return;
    }
    let item_guid = u8::try_from(slot.wrapping_sub(1))
        .ok()
        .and_then(|slot0| slot_guid(&me.0, bag, slot0, &objects));
    let Some(guid) = item_guid else {
        debug!("ui_items: repair on empty slot (bag {bag} slot {slot}) — ignored");
        return;
    };
    if purse.refuses(&mut ui, Some(vendor), me, [guid]) {
        return;
    }
    debug!("ui_items: repair lua bag {bag} slot {slot} (item {guid:#x})");
    ui.write(|s| s.play_sound_kit("ITEM_REPAIR"));
    let _ = commands.0.send(ClientCommand::RepairItem {
        vendor,
        item_guid: guid,
        guild_bank: false,
    });
}

/// `ItemClass.dbc`'s Glyph class.
const ITEM_CLASS_GLYPH: u32 = 16;

/// One clicked bag slot, resolved once: the fields the reference's fork chain tests.
#[derive(Clone, Copy)]
struct Clicked {
    guid: u64,
    entry: u32,
    /// The template's item class; 16 is Glyph.
    class: u32,
    /// Instance `ITEM_FIELD_FLAGS & 0x200`, set on a letter copied from mail.
    has_text: bool,
    inventory_type: u32,
    start_quest: u32,
    /// The template's on-use spell, the key of the cast tail's in-flight guard.
    use_spell: Option<u32>,
    unwraps_gift: bool,
    begins_gift_wrap: bool,
    opens_loot: bool,
    /// The template's `PageText`, nonzero on a book.
    page_text: u32,
    is_charter: bool,
}

/// The gift wrap's second click: `CMSG_WRAP_ITEM`, paper first, then the target (`0x6dcfc7`).
/// Eligibility is the server's, refused with an `ERR_CANT_WRAP_*` reason.
fn wrap_step(
    In(((gift_bag, gift_slot), (item_bag, item_slot))): In<((i64, u32), (i64, u32))>,
    commands: Res<NetCommands>,
) {
    let (Some((gift_bag_index, gift_wire_slot)), Some((item_bag_index, item_wire_slot))) =
        (wire_pos(gift_bag, gift_slot), wire_pos(item_bag, item_slot))
    else {
        debug!(
            "ui_items: WrapItem({gift_bag}/{gift_slot} → {item_bag}/{item_slot}) out of \
             range — ignored"
        );
        return;
    };
    debug!(
        "ui_items: wrap {item_bag}/{item_slot} with the paper at {gift_bag}/{gift_slot} \
         (wire {gift_bag_index}/{gift_wire_slot} → {item_bag_index}/{item_wire_slot})"
    );
    let _ = commands.0.send(ClientCommand::WrapItem {
        gift_bag: gift_bag_index,
        gift_slot: gift_wire_slot,
        item_bag: item_bag_index,
        item_slot: item_wire_slot,
    });
}

/// One move: a swap whose bind question no host answered in its call is filed and its question
/// raised (`0x6dface`, `0x6dfb3d`), nothing going out; any other is sent through
/// [`send_container_move`].
fn move_step(
    In((mv, asked)): In<(benilla_ui::script::ContainerMove, bool)>,
    mut ui: ResMut<UiEvents>,
    commands: Res<NetCommands>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    objects: Objects,
    items: Res<Items>,
    mut gate: crate::windows::bind_confirm::BindGate,
) {
    if asked {
        gate.defer_equip(
            &mut *ui,
            crate::windows::bind_confirm::PendingEquip::Swap {
                src_bag: mv.src_bag,
                src_slot: mv.src_slot,
                dst_bag: mv.dst_bag,
                dst_slot: mv.dst_slot,
            },
        );
        return;
    }
    send_container_move(
        &mut ui,
        &mut gate,
        &objects,
        &items,
        &commands,
        self_q.iter().next(),
        mv,
        false,
    );
}

/// The equip deferral's positions: slots 0..=22 (equipment and equipped bags) and 67..=73 (bank
/// bags) of the player's own array; the backpack and keyring are not.
fn is_equip_position(bag_index: u8, slot: u8) -> bool {
    let bank_bags = benilla_ui::frames::items::BANK_BAG_SLOT_FIRST
        ..benilla_ui::frames::items::BANK_BAG_SLOT_FIRST + super::BANK_BAGS;
    bag_index == BAG_PLAYER_INVENTORY && (slot <= 22 || bank_bags.contains(&slot))
}

/// The item swap's gate over its two ends before its send (`0x6df890`): with exactly one end an equip position, the other end's bag must be held (`0x6df991`, `0x6df9a2`) and its unbound item's record decides, a miss keeping the swap (`0x6dfa1d`) and a bind-on-equip one asking (`0x6dfaac`).
pub(crate) fn swap_gate(
    me: &benilla_protocol::ObjectFields,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    src: (i64, u32),
    dst: (i64, u32),
) -> benilla_ui::script::SwapGate {
    use benilla_ui::script::SwapGate;
    let (Some(s), Some(d)) = (wire_pos(src.0, src.1), wire_pos(dst.0, dst.1)) else {
        return SwapGate::Refuse;
    };
    if is_equip_position(d.0, d.1) == is_equip_position(s.0, s.1) {
        return SwapGate::Send;
    }
    let ((bag, slot), (bag_index, _)) = if is_equip_position(d.0, d.1) {
        (src, s)
    } else {
        (dst, d)
    };
    // A worn or bank bag's object, where the end is inside one.
    if bag_index != BAG_PLAYER_INVENTORY {
        let held = me
            .player_slot(bag_index)
            .filter(|&g| g != 0)
            .is_some_and(|g| objects.object(g).is_some());
        if !held {
            return SwapGate::Refuse;
        }
    }
    let slot0 = u8::try_from(slot.saturating_sub(1)).unwrap_or(0);
    let Some(fields) = slot_guid(me, bag, slot0, objects).and_then(|g| objects.object(g)) else {
        return SwapGate::Send;
    };
    if crate::items::already_bound(fields, enchants) {
        return SwapGate::Send;
    }
    let Some(entry) = fields.object_entry() else {
        return SwapGate::Send;
    };
    match items.template_cached(entry) {
        None => SwapGate::Wait(entry),
        Some(t) if t.bonding == crate::windows::bind_confirm::BIND_WHEN_EQUIPPED => {
            SwapGate::Ask(entry)
        }
        Some(_) => SwapGate::Send,
    }
}

/// `AutoEquipCursorItem`'s gate over the held item (`0x6dfc40`): no item object refuses (`0x6dfd45`), an unbound item's record decides as the swap's does (`0x6dfd99`, `0x6dfda6`), and the class picks the ammunition arm (`0x6dfe51`).
pub(crate) fn auto_equip_gate(
    me: &benilla_protocol::ObjectFields,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    bag: i64,
    slot: u32,
) -> (benilla_ui::script::SwapGate, bool) {
    use benilla_ui::script::SwapGate;
    let slot0 = u8::try_from(slot.saturating_sub(1)).unwrap_or(0);
    let Some(fields) = slot_guid(me, bag, slot0, objects).and_then(|g| objects.object(g)) else {
        return (SwapGate::Refuse, false);
    };
    let template = fields
        .object_entry()
        .map(|entry| (entry, items.template_cached(entry)));
    if !crate::items::already_bound(fields, enchants) {
        match template {
            Some((entry, None)) => return (SwapGate::Wait(entry), false),
            Some((entry, Some(t)))
                if t.bonding == crate::windows::bind_confirm::BIND_WHEN_EQUIPPED =>
            {
                return (SwapGate::Ask(entry), false);
            }
            _ => {}
        }
    }
    let ammo = template.is_some_and(|(_, t)| t.is_some_and(|t| t.class == 6));
    (SwapGate::Send, ammo)
}

/// One container move: the soulbind deferral, then the send; the verb locked its items at its own steps (`0x5d82af`, `0x5d822f`). A whole stack
/// is `CMSG_SWAP_INV_ITEM` when both ends are in the player's own array, else `CMSG_SWAP_ITEM`
/// (destination first, `Server/Packets/Item.cpp:30-36`); a split is `CMSG_SPLIT_ITEM`. The
/// accept's re-issue runs it with `suppress`. False when deferred behind `EQUIP_BIND_CONFIRM`.
pub(crate) fn send_container_move(
    ui: &mut UiEvents,
    gate: &mut crate::windows::bind_confirm::BindGate,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    store: Option<&ObjectStore>,
    mv: benilla_ui::script::ContainerMove,
    suppress: bool,
) -> bool {
    {
        let (Some(src), Some(dst)) = (
            wire_pos(mv.src_bag, mv.src_slot),
            wire_pos(mv.dst_bag, mv.dst_slot),
        ) else {
            debug!("ui_items: container move {mv:?} out of range — ignored");
            return false;
        };
        // A swap no verb gated runs the swap's gate here (`0x6df890`): a record not cached keeps the swap for its callback and asks for it (`0x6dfa1d`), a bind-on-equip item the player can use is asked about (`0x6dfac1`), and an end whose bag is not held sends nothing (`0x6df98f`).
        if let Some(me) = store.filter(|_| !suppress && mv.count.is_none()) {
            use benilla_ui::script::SwapGate;
            let decided = swap_gate(
                &me.0,
                objects,
                items,
                gate.enchants.as_deref(),
                (mv.src_bag, mv.src_slot),
                (mv.dst_bag, mv.dst_slot),
            );
            match decided {
                SwapGate::Wait(entry) => {
                    items.template(entry, 0, commands);
                    // The wait is left on the record's store, read with the `World` lent, in the caller's turn.
                    ui.write(move |s| s.keep_swap_for_record(entry, mv));
                    return false;
                }
                SwapGate::Ask(entry) if gate.usable(entry) => {
                    gate.defer_equip(
                        ui,
                        crate::windows::bind_confirm::PendingEquip::Swap {
                            src_bag: mv.src_bag,
                            src_slot: mv.src_slot,
                            dst_bag: mv.dst_bag,
                            dst_slot: mv.dst_slot,
                        },
                    );
                    return false;
                }
                SwapGate::Refuse => return false,
                SwapGate::Ask(_) | SwapGate::Send => {}
            }
        }
        match mv.count {
            None => {
                let (src_wire_bag, src_slot) = src;
                let (dst_wire_bag, dst_slot) = dst;
                if src_wire_bag == BAG_PLAYER_INVENTORY && dst_wire_bag == BAG_PLAYER_INVENTORY {
                    debug!(
                        "ui_items: swap backpack lua {}→{} (wire 255 slot {src_slot}↔{dst_slot})",
                        mv.src_slot, mv.dst_slot
                    );
                    let _ = commands
                        .0
                        .send(ClientCommand::SwapInvItem { src_slot, dst_slot });
                } else {
                    debug!(
                        "ui_items: swap whole-space lua {}/{}→{}/{} (wire {src_wire_bag}/{src_slot}→{dst_wire_bag}/{dst_slot})",
                        mv.src_bag, mv.src_slot, mv.dst_bag, mv.dst_slot
                    );
                    let _ = commands.0.send(ClientCommand::SwapItem {
                        dst_bag: dst_wire_bag,
                        dst_slot,
                        src_bag: src_wire_bag,
                        src_slot,
                    });
                }
            }
            Some(n) => {
                let (src_bag, src_slot) = src;
                let (dst_bag, dst_slot) = dst;
                let count = n;
                debug!(
                    "ui_items: split lua {}/{}→{}/{} × {count} (wire {src_bag}/{src_slot}→{dst_bag}/{dst_slot})",
                    mv.src_bag, mv.src_slot, mv.dst_bag, mv.dst_slot
                );
                let _ = commands.0.send(ClientCommand::SplitItem {
                    src_bag,
                    src_slot,
                    dst_bag,
                    dst_slot,
                    count,
                });
            }
        }
    }
    true
}

/// `DeleteCursorItem`'s `CMSG_DESTROYITEM` (`0x5223cb`), its count the split's as a `u32`
/// (`0x522414`), 0 the whole stack; the verb clears and locks after it (`0x522429`, `0x52244a`).
fn destroy_step(In((bag, slot, count)): In<(i64, u32, u32)>, commands: Res<NetCommands>) {
    let Some((bag_index, wire_slot)) = wire_pos(bag, slot) else {
        debug!("ui_items: destroy ({bag}, {slot}) out of range — ignored");
        return;
    };
    debug!("ui_items: destroy lua {bag}/{slot} × {count} (wire {bag_index}/{wire_slot})");
    let _ = commands.0.send(ClientCommand::DestroyItem {
        bag_index,
        slot: wire_slot,
        count,
    });
}

/// The waiting bag clicks and bag requests as a verb's call applies them, in call order: each with
/// the `World` lent and its applier holding it, so a read through the VM's view panics as it would
/// in game; for a harness without the whole client's appliers.
#[cfg(test)]
fn run_container_clicks(world: &mut World) {
    use benilla_ui::script::ScriptCall;
    use bevy::ecs::system::RunSystemOnce;
    let Some(mut script) = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share)
    else {
        return;
    };
    // The vendor the bag click sells to (`0xbfa3e8`).
    let vendor = world
        .get_resource::<crate::windows::merchant::MerchantOpen>()
        .and_then(|m| m.vendor);
    crate::ui_host::script_calls::in_call_order(&mut script, |_, call| {
        crate::ui_host::script::safe_world::lend(world, |_| {
            crate::ui_host::script::safe_world::with_world(|world| match call {
                ScriptCall::UseContainerItem { bag, slot } => {
                    crate::ui_host::script_calls::in_call_step(world, |world| {
                        world
                            .run_system_once_with(
                                |In((bag, slot, vendor)): In<(i64, u32, Option<u64>)>,
                                 mut ui: ResMut<UiEvents>,
                                 mut items: ScriptItemUse| {
                                    items.use_container_item(&mut ui, bag, slot, vendor);
                                },
                                (bag, slot, vendor),
                            )
                            .expect("the use runs");
                    });
                }
                ScriptCall::Bag(request) => run_bag_request(world, request),
                _ => {}
            })
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::{ItemInfo, ObjectFields, ITEM_FLAG_LOOTABLE};

    /// Small Barnacled Clam.
    const CLAM_ENTRY: u32 = 7973;
    const CLAM: u64 = 0x4000_0000_0000_1939;
    /// `PLAYER_FIELD_PACK_SLOT_1`, backpack slot 1's guid pair.
    const F_PACK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1;
    /// `OBJECT_FIELD_ENTRY` on the item object.
    const F_OBJECT_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;

    /// Right-clicks backpack slot 1, holding a lootable template, and runs the click dispatcher.
    fn open_the_clam() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_message::<crate::units::creature_anim::SheathRequest>()
            .init_resource::<crate::windows::merchant::MerchantOpen>()
            .init_non_send_resource::<crate::windows::bank::BankOpen>()
            .init_resource::<crate::windows::item_text::ItemText>()
            .init_resource::<PendingItemOps>()
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            .init_resource::<crate::windows::loot::LootLatch>()
            .init_resource::<crate::windows::loot::LootState>()
            .init_resource::<crate::windows::loot::LootConfig>()
            .init_resource::<crate::target::Selection>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .init_resource::<crate::spell::cast_target::AutoSelfCast>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<crate::player::Player>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<crate::windows::chat::ChatLog>()
            .init_resource::<crate::spell::AutoRepeatActive>()
            .init_resource::<crate::spell::targeting::SpellTargeting>()
            .init_resource::<crate::spell::HeldForPick>()
            .init_resource::<Items>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(NetCommands(tx));

        app.world_mut().spawn((
            SelfPlayer,
            ObjectStore(ObjectFields::from_pairs(&[
                (F_PACK_SLOT_1, CLAM as u32),
                (F_PACK_SLOT_1 + 1, (CLAM >> 32) as u32),
            ])),
        ));
        // The item object and its lootable template, so the open arm claims the click.
        crate::items::test_spawn_item(
            app.world_mut(),
            CLAM,
            ObjectFields::from_pairs(&[(F_OBJECT_ENTRY, CLAM_ENTRY)]),
            false,
        );
        let mut items = app.world_mut().resource_mut::<Items>();
        items.insert_template(
            CLAM_ENTRY,
            Some(ItemInfo {
                flags: ITEM_FLAG_LOOTABLE,
                ..crate::items::test_template("Small Barnacled Clam")
            }),
        );

        let mut script = UiScript::new().unwrap();
        let mut bag = benilla_ui::script::ContainerState {
            num_slots: 16,
            ..Default::default()
        };
        bag.slots.insert(
            1,
            benilla_ui::script::ContainerSlot {
                item_id: CLAM_ENTRY,
                count: 1,
                ..Default::default()
            },
        );
        script.set_container(0, Some(bag));
        script.run("UseContainerItem(0, 1)").unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());
        (app, rx)
    }

    /// vmangos answers with a type-1 `SMSG_LOOT_RESPONSE` on the item's guid, refused against a
    /// cold latch: without the latch the clam greys and no window opens.
    #[test]
    fn the_open_item_send_arms_the_loot_latch_on_the_items_own_guid() {
        let (app, rx) = open_the_clam();
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ClientCommand::OpenItem {
                    bag_index: 255,
                    slot: 23
                })
            ),
            "the open arm ships CMSG_OPEN_ITEM for backpack slot 1"
        );
        assert_eq!(
            app.world().resource::<crate::windows::loot::LootLatch>().0,
            Some(CLAM),
            "…having first latched the item's own guid, or the type-1 answer is refused"
        );
        // The grey lock, the reference's other pre-send write.
        assert!(
            app.world().resource::<PendingItemOps>().is_locked(CLAM),
            "the slot greys at the click"
        );
    }

    /// `0x6dce70`: a wrapped gift plays `UnwrapGift` and goes out as `CMSG_OPEN_ITEM`, with no loot
    /// latch.
    #[test]
    fn a_wrapped_gift_sounds_as_it_unwraps() {
        const GIFT: u64 = 0x4000_0000_0000_0888;
        const GIFT_ENTRY: u32 = 5043;
        let (mut app, rx) = open_the_clam();
        while rx.try_recv().is_ok() {} // drain the clam's own send
        let world = app.world_mut();
        world.resource_mut::<crate::windows::loot::LootLatch>().0 = None;
        let mut me = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        me.single_mut(world).unwrap().0 = ObjectFields::from_pairs(&[
            (F_PACK_SLOT_1, GIFT as u32),
            (F_PACK_SLOT_1 + 1, (GIFT >> 32) as u32),
        ]);
        let wrapped = ObjectFields::from_pairs(&[
            (F_OBJECT_ENTRY, GIFT_ENTRY),
            (
                benilla_protocol::field::FIELD_ITEM_FLAGS,
                benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED,
            ),
        ]);
        crate::items::test_spawn_item(world, GIFT, wrapped, false);
        world.resource_mut::<Items>().insert_template(
            GIFT_ENTRY,
            Some(ItemInfo {
                flags: benilla_protocol::messages::ITEM_FLAG_WRAPPER,
                ..crate::items::test_template("Red Ribboned Gift")
            }),
        );
        crate::sound::ui::played::take();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("UseContainerItem(0, 1)")
            .unwrap();
        run_container_clicks(app.world_mut());
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::OpenItem {
                bag_index: 255,
                slot: 23
            })
        ));
        assert_eq!(
            crate::sound::ui::played::take(),
            [r#"KitName("UnwrapGift")"#]
        );
        assert_eq!(
            app.world().resource::<crate::windows::loot::LootLatch>().0,
            None
        );
    }

    /// A repair-mode right-click on a bag item: `ITEM_REPAIR` as it goes out, then
    /// `CMSG_REPAIR_ITEM` with the vendor's and the item's guid, and no use or sale.
    #[test]
    fn a_repair_click_sounds_and_ships_the_items_guid() {
        const VENDOR: u64 = 0xF130_0000_0000_0042;
        let (mut app, rx) = open_the_clam();
        while rx.try_recv().is_ok() {} // drain the clam's own send
        app.world_mut()
            .resource_mut::<crate::windows::merchant::MerchantOpen>()
            .vendor = Some(VENDOR);
        {
            crate::sound::ui::played::take();
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            let mut bag = benilla_ui::script::ContainerState {
                num_slots: 16,
                ..Default::default()
            };
            bag.slots.insert(
                1,
                benilla_ui::script::ContainerSlot {
                    item_id: CLAM_ENTRY,
                    count: 1,
                    ..Default::default()
                },
            );
            script.set_container(0, Some(bag));
            script.set_merchant(Some(benilla_ui::script::MerchantState {
                can_repair: true,
                ..Default::default()
            }));
            script
                .run("ShowRepairCursor() UseContainerItem(0, 1)")
                .unwrap();
        }
        run_container_clicks(app.world_mut());

        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::RepairItem {
                vendor: VENDOR,
                item_guid: CLAM,
                guild_bank: false,
            })
        ));
        assert!(rx.try_recv().is_err(), "the repair alone: no use or sale");
        // The kit plays inside the click's step, ahead of its send (`0x5e88bc`).
        assert_eq!(
            crate::sound::ui::played::take(),
            [r#"KitName("ITEM_REPAIR")"#]
        );
    }

    /// A repair-mode click on a worn item: `ITEM_REPAIR` as it goes out, then `CMSG_REPAIR_ITEM`
    /// with the vendor's and the worn item's guid.
    #[test]
    fn a_worn_repair_click_sounds_and_ships_the_items_guid() {
        const VENDOR: u64 = 0xF130_0000_0000_0042;
        const HELM: u64 = 0x4000_0000_0000_0777;
        let head = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD;
        let (mut app, rx) = open_the_clam();
        while rx.try_recv().is_ok() {} // drain the clam's own send
        app.world_mut()
            .resource_mut::<crate::windows::merchant::MerchantOpen>()
            .vendor = Some(VENDOR);
        let me = app
            .world_mut()
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (head, HELM as u32),
                (head + 1, (HELM >> 32) as u32),
            ])));
        {
            crate::sound::ui::played::take();
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            let mut slots: benilla_ui::script::InventorySlots = Default::default();
            slots[1] = Some(benilla_ui::script::InvSlotView {
                item_id: 7,
                ..Default::default()
            });
            script.set_inventory_slots(slots);
            script.set_merchant(Some(benilla_ui::script::MerchantState {
                can_repair: true,
                ..Default::default()
            }));
            script
                .run("ShowRepairCursor() PickupInventoryItem(1)")
                .unwrap();
        }
        run_container_clicks(app.world_mut());

        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::RepairItem {
                vendor: VENDOR,
                item_guid: HELM,
                guild_bank: false,
            })
        ));
        // The kit plays inside the click's step, ahead of its send (`0x5e88bc`).
        assert_eq!(
            crate::sound::ui::played::take(),
            [r#"KitName("ITEM_REPAIR")"#]
        );
    }

    /// What one repair click did: the packets, the VM's sounds, the `UI_ERROR_MESSAGE` lines and
    /// the message rows sounded.
    struct RepairClick {
        sent: Vec<ClientCommand>,
        sounds: Vec<String>,
        shown: Vec<String>,
        sounded: Vec<String>,
    }

    /// A repair-mode click on [`crate::windows::merchant::purse_fixture`]'s sword with `money` in
    /// the purse: in backpack slot 1 through `UseContainerItem`, or `worn` in the main hand (slot
    /// 15) through `PickupInventoryItem`.
    fn click_to_repair_the_sword(money: u32, worn: bool) -> RepairClick {
        use crate::windows::merchant::purse_fixture::{player, record_errors, seat, SWORD_ENTRY};
        use benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD;
        let (mut app, rx) = open_the_clam();
        while rx.try_recv().is_ok() {} // drain the clam's own send
        seat(app.world_mut());
        let slot_field = if worn {
            FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15
        } else {
            F_PACK_SLOT_1
        };
        let me = app
            .world_mut()
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(me)
            .insert(player(slot_field, money));
        {
            crate::sound::ui::played::take();
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            record_errors(&script);
            script.set_merchant(Some(benilla_ui::script::MerchantState {
                can_repair: true,
                ..Default::default()
            }));
            let click = if worn {
                let mut slots: benilla_ui::script::InventorySlots = Default::default();
                slots[16] = Some(benilla_ui::script::InvSlotView {
                    item_id: SWORD_ENTRY,
                    ..Default::default()
                });
                script.set_inventory_slots(slots);
                "ShowRepairCursor() PickupInventoryItem(16)"
            } else {
                let mut bag = benilla_ui::script::ContainerState {
                    num_slots: 16,
                    ..Default::default()
                };
                bag.slots.insert(
                    1,
                    benilla_ui::script::ContainerSlot {
                        item_id: SWORD_ENTRY,
                        count: 1,
                        ..Default::default()
                    },
                );
                script.set_container(0, Some(bag));
                "ShowRepairCursor() UseContainerItem(0, 1)"
            };
            script.run(click).unwrap();
        }
        run_container_clicks(app.world_mut());
        let (sounded, sounds) = crate::sound::ui::played::take()
            .into_iter()
            .partition(|s| s.starts_with("Message("));
        let script = app.world_mut().non_send_resource_mut::<UiScript>();
        RepairClick {
            sent: rx.try_iter().collect(),
            sounds,
            shown: crate::windows::merchant::purse_fixture::shown(&script),
            sounded,
        }
    }

    /// The repair arm's purse test, unsigned `cost > money` on the discounted cost: one copper
    /// short shows `ERR_NOT_ENOUGH_MONEY` with its speech row, plays no `ITEM_REPAIR` and sends
    /// nothing; exactly the cost sounds and sends.
    fn the_purse_test_refuses_one_copper_short_and_pays_the_exact_cost(worn: bool) {
        use crate::windows::merchant::purse_fixture::{
            sword_price, NOT_ENOUGH_MONEY, SWORD, VENDOR,
        };
        let price = sword_price();

        let short = click_to_repair_the_sword(price - 1, worn);
        assert!(short.sent.is_empty(), "short of {price}: nothing goes out");
        assert!(short.sounds.is_empty(), "…no ITEM_REPAIR");
        assert_eq!(short.shown, [NOT_ENOUGH_MONEY], "…the red line");
        assert_eq!(
            short.sounded,
            ["Message(ERR_NOT_ENOUGH_MONEY)"],
            "…and its row, which speaks line 0x28"
        );

        let exact = click_to_repair_the_sword(price, worn);
        assert!(
            matches!(
                exact.sent.as_slice(),
                [ClientCommand::RepairItem {
                    vendor: VENDOR,
                    item_guid: SWORD,
                    guild_bank: false,
                }]
            ),
            "{price} in the purse pays the {price}"
        );
        assert_eq!(exact.sounds, [r#"KitName("ITEM_REPAIR")"#]);
        assert!(exact.shown.is_empty() && exact.sounded.is_empty());
    }

    /// `UseContainerItem`'s repair arm.
    #[test]
    fn a_bag_repair_the_purse_cannot_cover_is_refused_and_one_it_covers_is_sent() {
        the_purse_test_refuses_one_copper_short_and_pays_the_exact_cost(false);
    }

    /// `PickupInventoryItem`'s repair arm.
    #[test]
    fn a_worn_repair_the_purse_cannot_cover_is_refused_and_one_it_covers_is_sent() {
        the_purse_test_refuses_one_copper_short_and_pays_the_exact_cost(true);
    }

    /// The unwrap arm's other side: wrapping paper arms the wrap cursor and sends nothing.
    #[test]
    fn a_wrapper_right_click_arms_the_cursor_and_ships_no_packet() {
        let (mut app, rx) = open_the_clam();
        while rx.try_recv().is_ok() {} // drain the clam's own send
                                       // Slot 1 becomes wrapping paper: WRAPPER on the
                                       // template, no WRAPPED bit on the instance.
        let mut items = app.world_mut().resource_mut::<Items>();
        items.insert_template(
            CLAM_ENTRY,
            Some(ItemInfo {
                flags: benilla_protocol::messages::ITEM_FLAG_WRAPPER,
                ..crate::items::test_template("Red Ribboned Wrapping Paper")
            }),
        );
        {
            let script = app.world().non_send_resource::<UiScript>();
            script.run("UseContainerItem(0, 1)").unwrap();
        }
        run_container_clicks(app.world_mut());

        assert!(
            rx.try_recv().is_err(),
            "the begin-wrap arm is purely local — nothing goes on the wire until a container \
             click spends it"
        );
        let script = app.world().non_send_resource::<UiScript>();
        assert_eq!(
            script.gift_wrap_armed(),
            Some(benilla_ui::script::PendingWrap { bag: 0, slot: 1 }),
            "…and the paper is armed"
        );
    }
}

/// The item at a wire position: the player's slot under bag 255, else the slot of the bag in that player slot.
fn wire_item(store: Option<&ObjectStore>, objects: &Objects, (bag, slot): (u8, u8)) -> u64 {
    let Some(me) = store else {
        return 0;
    };
    if bag == BAG_PLAYER_INVENTORY {
        return me.0.player_slot(slot).unwrap_or(0);
    }
    me.0.player_slot(bag)
        .and_then(|g| objects.object(g))
        .and_then(|b| b.container_slot(slot))
        .unwrap_or(0)
}

/// The cancel's two unlocks (`0x6e0273`, `0x6e02cd`): the record's source and destination occupants; a slotted equip files its equip slot as the source slot in the item's own container (`0x6e00d7`), and an auto-equip has no destination.
fn cancel_occupants(
    store: Option<&ObjectStore>,
    objects: &Objects,
    rec: &crate::windows::bind_confirm::PendingEquip,
) -> Vec<u64> {
    use crate::windows::bind_confirm::PendingEquip;
    let at = |pos: Option<(u8, u8)>| pos.map_or(0, |p| wire_item(store, objects, p));
    match *rec {
        PendingEquip::Swap {
            src_bag,
            src_slot,
            dst_bag,
            dst_slot,
        } => vec![
            at(wire_pos(src_bag, src_slot)),
            at(wire_pos(dst_bag, dst_slot)),
        ],
        PendingEquip::Slot { bag, slot, dst } => {
            vec![at(
                wire_pos(bag, slot).map(|(container, _)| (container, dst))
            )]
        }
        PendingEquip::AutoEquip {
            bag_index, slot, ..
        } => vec![at(Some((bag_index, slot)))],
    }
}

/// One step of a pending equip's answer (`0x6e01a0`), each ending where the reference raises.
#[derive(Clone, Copy)]
pub(super) enum AnswerStep {
    /// The cancel's first or second occupant, read off the record as it stands (`0x6e0227`, `0x6e027b`).
    Occupant(u32, usize),
    /// The accept's re-run of the record's sender with `suppress` set (`0x6e01d4`, `0x6e01fa`, `0x6e021d`).
    Accept(u32),
    /// The record zeroed, after either arm (`0x6e02e2`).
    Free(u32),
}

/// One [`AnswerStep`] over the record at its index, answering the cancel's occupant to unlock; an unfiled index does nothing, as the reference bounds-checks it and a zeroed record names no item.
#[allow(clippy::too_many_arguments)] // the senders' state, one parameter each
pub(super) fn equip_answer_step(
    In(step): In<AnswerStep>,
    mut ui: ResMut<UiEvents>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    objects: Objects,
    items: Res<Items>,
    commands: Res<NetCommands>,
    mut gate: crate::windows::bind_confirm::BindGate,
    trade: Option<Res<crate::windows::trade::TradeSession>>,
) -> Option<u64> {
    use crate::windows::bind_confirm::PendingEquip;
    let mut out = None;
    let store = self_q.iter().next();
    match step {
        AnswerStep::Occupant(index, which) => {
            out = gate
                .equips
                .get(index)
                .and_then(|rec| cancel_occupants(store, &objects, &rec).get(which).copied());
        }
        AnswerStep::Free(index) => {
            gate.equips.take(index);
        }
        AnswerStep::Accept(index) => match gate.equips.get(index) {
            None => debug!("ui_items: bind answer for index {index} — no such pending equip"),
            Some(PendingEquip::Swap {
                src_bag,
                src_slot,
                dst_bag,
                dst_slot,
            }) => {
                if send_container_move(
                    &mut ui,
                    &mut gate,
                    &objects,
                    &items,
                    &commands,
                    store,
                    benilla_ui::script::ContainerMove {
                        src_bag,
                        src_slot,
                        dst_bag,
                        dst_slot,
                        count: None,
                    },
                    true,
                ) {
                    // The swap clears the cursor after its send (`0x6e021d` -> `0x6dfc0d`),
                    // leaving the item locked until the server answers.
                    ui.write(UiScript::clear_cursor_after_equip);
                }
            }
            Some(PendingEquip::Slot { bag, slot, dst }) => {
                let (guid, _) = slot_guid_count(store, bag, slot, &objects);
                if guid == 0 {
                    return out;
                }
                // An item in our trade offer is refused on the re-run too (`0x6dffb8`); the action gate `0x5191c0` after it is #1227.
                if trade.as_deref().is_some_and(|t| t.offers(guid)) {
                    crate::windows::action::show_in_turn(
                        &mut ui,
                        "ui_items",
                        benilla_ui::frames::action::errors::UiError::key("ERR_EQUIP_TRADE_ITEM"),
                    );
                    return out;
                }
                // The lock, its edge and the usable update (`0x6e0136` -> `0x513740`), each at its place ahead of the send (`0x6e016e`).
                super::watch::lock_then_send_in_turn(
                    &mut ui,
                    LockStep {
                        guid,
                        locked: true,
                        args: Some(item_lock_args(bag, slot)),
                    },
                    ClientCommand::AutoEquipItemSlot {
                        item: guid,
                        slot: dst,
                    },
                );
            }
            Some(PendingEquip::AutoEquip {
                bag_index,
                slot,
                guid,
            }) => {
                auto_equip_item(
                    &mut ui,
                    &mut gate,
                    &objects,
                    &items,
                    &commands,
                    bag_index,
                    slot,
                    Some(guid),
                    true,
                );
            }
        },
    }
    out
}

/// The answer to `EquipPendingItem`/`CancelPendingEquip` (`0x6e01a0`), each raise fired at its step with the `World` lent: accept re-runs the record's sender with `suppress` set, a slot that changed under the dialog judged afresh; cancel unlocks the first occupant (`0x6e0273`) and then the second (`0x6e02cd`); the record is zeroed after either (`0x6e02e2`).
fn run_equip_answer(world: &mut World, answer: benilla_ui::script::PendingEquipAnswer) {
    use crate::ui_host::script_calls::{in_call_step, step_ran};
    fn step(world: &mut World, step: AnswerStep) {
        in_call_step(world, |world| {
            step_ran(world.run_system_cached_with(equip_answer_step, step));
        });
    }
    if answer.accept {
        step(world, AnswerStep::Accept(answer.index));
    } else {
        debug!("ui_items: pending equip {} cancelled", answer.index);
        for which in 0..2 {
            in_call_step(world, |world| {
                let occupant = step_ran(world.run_system_cached_with(
                    equip_answer_step,
                    AnswerStep::Occupant(answer.index, which),
                ))
                .flatten();
                // The unlock (`0x513770`): a locked item's edge, then the usable update either way.
                if let Some(guid) = occupant {
                    super::watch::unlock_item(world, guid);
                }
            });
        }
    }
    step(world, AnswerStep::Free(answer.index));
}

/// `ConfirmBindOnUse()` (`0x7093f0`): re-issues the pending use through the cast ladder with
/// `suppress` set (`0x708c20`). The pending state is one cell, taken on the first accept, so a
/// doubled accept does nothing.
fn bind_on_use_step(
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    targeting: crate::spell::cast_target::CastTargeting,
    mut ladder: crate::spell::CastLadder,
    mut gate: crate::windows::bind_confirm::BindGate,
) {
    let Some(it) = gate.on_use.0.take() else {
        return;
    };
    debug!(
        "ui_items: bind-on-use confirmed for wire {}/{}",
        it.bag_index, it.slot
    );
    super::send_item_use(
        it,
        &targeting.context(),
        &mut ladder,
        &mut ui,
        &mut gate,
        true,
    );
    // The use's cast-bar edges, fired as it returns (`0x80b556`).
    ladder.press.defer(&mut ui);
}

#[cfg(test)]
mod bind_confirm_tests {
    use super::*;
    use benilla_protocol::messages::{ItemInfo, ObjectFields};
    use benilla_ui::script::{ContainerSlot, ContainerState};
    use bevy::ecs::system::RunSystemOnce;

    /// Flurry Axe, a real `item_template` row: quality 4, bonding 2 (bind on equip).
    const FLURRY_AXE: u32 = 871;
    const AXE_GUID: u64 = 0x4000_0000_0000_0871;
    /// `ITEM_FIELD_FLAGS`; bit 0 is soulbound.
    const F_ITEM_FLAGS: u16 = benilla_protocol::field::FIELD_ITEM_FLAGS;
    /// `PLAYER_FIELD_PACK_SLOT_1`, backpack slot 1's guid pair.
    const F_PACK_SLOT_1: u16 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1;
    const F_OBJECT_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;

    /// A world holding the axe in backpack slot 1, its record cached or not, and a bare VM.
    fn axe_world(
        bonding: Option<u32>,
        bound: bool,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<PendingItemOps>()
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            .init_resource::<Items>()
            .init_resource::<crate::units::names::NameCache>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(benilla_session::net::SelfGuid(Some(0x42)))
            .insert_resource(NetCommands(tx));
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                ObjectStore(ObjectFields::from_pairs(&[
                    (F_PACK_SLOT_1, AXE_GUID as u32),
                    (F_PACK_SLOT_1 + 1, (AXE_GUID >> 32) as u32),
                ])),
            ))
            .id();
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(0x42, me);
        crate::items::test_spawn_item(
            app.world_mut(),
            AXE_GUID,
            ObjectFields::from_pairs(&[
                (F_OBJECT_ENTRY, FLURRY_AXE),
                (F_ITEM_FLAGS, u32::from(bound)),
            ]),
            false,
        );
        if let Some(bonding) = bonding {
            app.world_mut().resource_mut::<Items>().insert_template(
                FLURRY_AXE,
                Some(ItemInfo {
                    bonding,
                    inventory_type: 17,
                    ..crate::items::test_template("Flurry Axe")
                }),
            );
        }
        app.insert_non_send_resource(UiScript::new().unwrap());
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
        );
        displays.item_dbc.insert(
            FLURRY_AXE,
            benilla_formats::ItemDbcRow {
                class: 2,
                subclass: 8,
                inventory_type: 17,
                ..Default::default()
            },
        );
        app.insert_resource(displays);
        (app, rx)
    }

    fn gate_of(app: &mut App, dst: (i64, u32)) -> benilla_ui::script::SwapGate {
        app.world_mut()
            .run_system_once(move |objects: Objects, items: Res<Items>| {
                swap_gate(
                    objects.player_object().expect("the player"),
                    &objects,
                    &items,
                    None,
                    (0, 1),
                    dst,
                )
            })
            .unwrap()
    }

    /// The swap's gate before its send (`0x6df890`): only an equip of an unbound item reads its record, a miss keeping the swap (`0x6dfa1d`), bonding 2 asking (`0x6dfaac`); a bag end whose bag is not held refuses (`0x6df991`).
    #[test]
    fn the_swap_gate_reads_the_equipped_items_record() {
        use benilla_ui::script::SwapGate;
        let main_hand = (benilla_ui::script::EQUIPMENT_BAG, 16);
        let (mut app, _rx) = axe_world(Some(2), false);
        assert_eq!(gate_of(&mut app, main_hand), SwapGate::Ask(FLURRY_AXE));
        assert_eq!(gate_of(&mut app, (0, 2)), SwapGate::Send, "no equip end");
        for bonding in [0, 1, 3, 4] {
            let (mut app, _rx) = axe_world(Some(bonding), false);
            assert_eq!(gate_of(&mut app, main_hand), SwapGate::Send, "{bonding}");
        }
        let (mut app, _rx) = axe_world(Some(2), true);
        assert_eq!(gate_of(&mut app, main_hand), SwapGate::Send, "bound");
        let (mut app, _rx) = axe_world(None, false);
        assert_eq!(gate_of(&mut app, main_hand), SwapGate::Wait(FLURRY_AXE));
        // The worn item put down into bag 1, which holds no bag object.
        let (mut app, _rx) = axe_world(Some(2), false);
        let gate = app
            .world_mut()
            .run_system_once(|objects: Objects, items: Res<Items>| {
                swap_gate(
                    objects.player_object().expect("the player"),
                    &objects,
                    &items,
                    None,
                    (benilla_ui::script::EQUIPMENT_BAG, 16),
                    (1, 1),
                )
            })
            .unwrap();
        assert_eq!(gate, SwapGate::Refuse);
    }

    /// `AutoEquipCursorItem`'s gate (`0x6dfc40`): no item refuses (`0x6dfd45`), a record miss waits (`0x6dfd99`), bonding 2 asks (`0x6dfda6`), and ammunition takes its own arm (`0x6dfe51`).
    #[test]
    fn the_auto_equip_gate_reads_the_held_items_record() {
        use benilla_ui::script::SwapGate;
        let gate = |app: &mut App, slot: u32| {
            app.world_mut()
                .run_system_once(move |objects: Objects, items: Res<Items>| {
                    auto_equip_gate(
                        objects.player_object().expect("the player"),
                        &objects,
                        &items,
                        None,
                        0,
                        slot,
                    )
                })
                .unwrap()
        };
        let (mut app, _rx) = axe_world(Some(2), false);
        assert_eq!(gate(&mut app, 1), (SwapGate::Ask(FLURRY_AXE), false));
        assert_eq!(gate(&mut app, 2), (SwapGate::Refuse, false));
        let (mut app, _rx) = axe_world(Some(2), true);
        assert_eq!(gate(&mut app, 1), (SwapGate::Send, false));
        let (mut app, _rx) = axe_world(None, false);
        assert_eq!(gate(&mut app, 1), (SwapGate::Wait(FLURRY_AXE), false));
        let (mut app, _rx) = axe_world(Some(0), false);
        app.world_mut().resource_mut::<Items>().insert_template(
            FLURRY_AXE,
            Some(ItemInfo {
                class: 6,
                ..crate::items::test_template("Arrow")
            }),
        );
        assert_eq!(gate(&mut app, 1), (SwapGate::Send, true));
    }

    /// A bind-on-equip item put on the doll files its record and signals `EQUIP_BIND_CONFIRM` inside the call (`0x6dface`, `0x6dfb3d`) and returns with the cursor still holding it (`0x6dfb45`); the drain files nothing more and sends nothing, and the accept's re-run sends the swap.
    #[test]
    fn placing_a_bind_on_equip_item_keeps_it_on_the_cursor_and_sends_nothing() {
        let (mut app, rx) = axe_world(Some(2), false);
        let (held, asked) =
            crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
                script
                    .run(
                        r#"local f = CreateFrame("Frame")
                       f:RegisterEvent("EQUIP_BIND_CONFIRM")
                       f:SetScript("OnEvent", function(_, _, index)
                           ASKED = { index, CursorHasItem(), AFTER }
                       end)
                       PickupContainerItem(0, 1) PickupInventoryItem(16) AFTER = true"#,
                    )
                    .unwrap();
                let asked = script
                    .eval::<bool>(
                        "return ASKED and ASKED[1] == 0 and ASKED[2] == 1 and ASKED[3] == nil",
                    )
                    .unwrap();
                (script.cursor_item(), asked)
            })
            .unwrap();
        assert_eq!(
            held.map(|i| (i.bag, i.slot, i.item_id)),
            Some((0, 1, FLURRY_AXE)),
            "the question leaves the cursor as it was"
        );
        assert!(
            asked,
            "the question signals inside the call, with its index"
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            1,
            "filed inside the call"
        );
        run_container_clicks(app.world_mut());
        assert!(rx.try_iter().next().is_none(), "nothing goes out");
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            1
        );
        assert!(
            app.world().resource::<PendingItemOps>().is_locked(AXE_GUID),
            "the held item is still locked"
        );

        // The accept re-runs the swap suppressed (`0x6e021d`), which sends.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("EquipPendingItem(0)")
            .unwrap();
        run_container_clicks(app.world_mut());
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::SwapInvItem { .. })
        ));
    }

    /// The dialog's cancel unlocks the swap's items inside the call (`0x6e0273`, `0x6e02cd`), and its accept re-runs the swap, which sends before the verb returns (`0x6e021d`, `0x6dfc04`).
    #[test]
    fn the_bind_answers_run_inside_the_call() {
        let (mut app, rx) = axe_world(Some(2), false);
        let log = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run(
                    r#"local f = CreateFrame("Frame")
                       f:RegisterEvent("ITEM_UNLOCKED")
                       f:SetScript("OnEvent", function(_, e) Log[#Log + 1] = e end)
                       PickupContainerItem(0, 1) PickupInventoryItem(16)
                       Log = {}
                       CancelPendingEquip(0) Log[#Log + 1] = "after cancel""#,
                )
                .unwrap();
            script.eval::<Vec<String>>("return Log").unwrap()
        })
        .unwrap();
        assert_eq!(log, ["ITEM_UNLOCKED", "after cancel"]);
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
        assert!(!app.world().resource::<PendingItemOps>().is_locked(AXE_GUID));
        assert!(rx.try_iter().next().is_none());

        // The question again, then the accept: the swap goes out inside the call.
        let rx = &rx;
        let sent = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run("PickupInventoryItem(16) EquipPendingItem(0)")
                .unwrap();
            rx.try_iter().next()
        })
        .unwrap();
        assert!(matches!(sent, Some(ClientCommand::SwapInvItem { .. })));
        assert!(app
            .world_mut()
            .non_send_resource_mut::<UiScript>()
            .waiting_equip_answers()
            .is_empty());
    }

    const SWORD_GUID: u64 = 0x4000_0000_0000_0872;

    /// The axe's world with a sword in the main hand, both locked under a filed swap, and `Locked(guid)` reading an item's lock off the lent `World`.
    fn a_filed_swap_with_both_ends_locked() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (mut app, rx) = axe_world(Some(2), false);
        let main_hand = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
        let me = app
            .world_mut()
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (F_PACK_SLOT_1, AXE_GUID as u32),
                (F_PACK_SLOT_1 + 1, (AXE_GUID >> 32) as u32),
                (main_hand, SWORD_GUID as u32),
                (main_hand + 1, (SWORD_GUID >> 32) as u32),
            ])));
        crate::items::test_spawn_item(
            app.world_mut(),
            SWORD_GUID,
            ObjectFields::from_pairs(&[(F_OBJECT_ENTRY, 25)]),
            false,
        );
        let lua = app.world().non_send_resource::<UiScript>().lua().clone();
        let locked = lua
            .create_function(|_, which: String| {
                let guid = if which == "axe" { AXE_GUID } else { SWORD_GUID };
                Ok(benilla_ui::script::read_live(|l| l.item_locked(guid)).flatten())
            })
            .unwrap();
        lua.globals().set("Locked", locked).unwrap();
        crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run("PickupContainerItem(0, 1) PickupInventoryItem(16)")
                .unwrap();
        })
        .unwrap();
        let mut pending = app.world_mut().resource_mut::<PendingItemOps>();
        pending.lock(AXE_GUID);
        pending.lock(SWORD_GUID);
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            1
        );
        (app, rx)
    }

    /// The cancel unlocks its first occupant and signals it (`0x6e0273` -> `0x707030`, `0x707041`) with the second still locked, then unlocks the second (`0x6e02cd`), and frees the record after both (`0x6e02e2`).
    #[test]
    fn a_cancel_signals_each_unlock_before_the_next() {
        let (mut app, rx) = a_filed_swap_with_both_ends_locked();
        let log = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run(
                    r#"Log = {}
                       local f = CreateFrame("Frame")
                       f:RegisterEvent("ITEM_LOCK_CHANGED")
                       f:RegisterEvent("ITEM_UNLOCKED")
                       f:SetScript("OnEvent", function(_, e, a, b)
                           Log[#Log + 1] = table.concat({ e, tostring(a), tostring(b),
                               tostring(Locked("axe")), tostring(Locked("sword")) }, " ")
                       end)
                       CancelPendingEquip(0) Log[#Log + 1] = "after""#,
                )
                .unwrap();
            script.eval::<Vec<String>>("return Log").unwrap()
        })
        .unwrap();
        assert_eq!(
            log,
            [
                "ITEM_LOCK_CHANGED 0 1 false true",
                "ITEM_UNLOCKED 0 1 false true",
                "ITEM_LOCK_CHANGED 16 nil false false",
                "ITEM_UNLOCKED 16 nil false false",
                "after",
            ]
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
        assert!(rx.try_iter().next().is_none());
    }

    /// The axe's world with a slotted equip filed for it and `Sent()` counting what has gone out.
    fn a_filed_slotted_equip() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (mut app, rx) = axe_world(Some(2), false);
        let index = app
            .world_mut()
            .resource_mut::<crate::windows::bind_confirm::PendingEquips>()
            .add(crate::windows::bind_confirm::PendingEquip::Slot {
                bag: 0,
                slot: 1,
                dst: 15,
            });
        assert_eq!(index, 0);
        let lua = app.world().non_send_resource::<UiScript>().lua().clone();
        let out = rx.clone();
        let sent = lua.create_function(move |_, ()| Ok(out.len())).unwrap();
        lua.globals().set("Sent", sent).unwrap();
        (app, rx)
    }

    const LOG_THE_LOCK: &str = r#"Log = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("ITEM_LOCK_CHANGED")
        f:RegisterEvent("ITEM_LOCKED")
        f:SetScript("OnEvent", function(_, e) Log[#Log + 1] = e .. " " .. Sent() end)
        EquipPendingItem(0) Log[#Log + 1] = "after " .. Sent()"#;

    /// A slotted equip's accept locks the item and signals the edge (`0x6e0136`) before its packet goes out (`0x6e016e`), and frees the record (`0x6e02e2`).
    #[test]
    fn a_slotted_accept_signals_its_lock_before_it_sends() {
        let (mut app, rx) = a_filed_slotted_equip();
        let log = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script.run(LOG_THE_LOCK).unwrap();
            script.eval::<Vec<String>>("return Log").unwrap()
        })
        .unwrap();
        assert_eq!(log, ["ITEM_LOCK_CHANGED 0", "ITEM_LOCKED 0", "after 1"]);
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::AutoEquipItemSlot {
                item: AXE_GUID,
                slot: 15
            })
        ));
        assert!(app.world().resource::<PendingItemOps>().is_locked(AXE_GUID));
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
    }

    /// The accept's re-run refuses an item put in our trade offer since the question (`0x6dffb8`): no lock, no packet, the record freed.
    #[test]
    fn a_slotted_accept_refuses_an_item_in_our_trade_offer() {
        let (mut app, rx) = a_filed_slotted_equip();
        let mut trade = crate::windows::trade::TradeSession::default();
        // The offered test needs a partner (`0x5864d3`).
        trade.begin(0x7);
        trade.open_window(0);
        trade.offer_item_for_test(AXE_GUID);
        app.insert_resource(trade);
        let log = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script.run(LOG_THE_LOCK).unwrap();
            script.eval::<Vec<String>>("return Log").unwrap()
        })
        .unwrap();
        assert_eq!(log, ["after 0"]);
        assert!(rx.try_iter().next().is_none());
        assert!(!app.world().resource::<PendingItemOps>().is_locked(AXE_GUID));
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
    }

    /// A listener that cancels the same record inside the first unlock's signal finds it still filed (`0x6e02e2` comes last): its own cancel unlocks the second occupant, and the outer one then finds the record zeroed.
    #[test]
    fn a_cancel_from_the_first_unlocks_listener_finds_the_record_filed() {
        let (mut app, _rx) = a_filed_swap_with_both_ends_locked();
        let log = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run(
                    r#"Log = {}
                       local f = CreateFrame("Frame")
                       f:RegisterEvent("ITEM_UNLOCKED")
                       f:SetScript("OnEvent", function(_, e, a)
                           Log[#Log + 1] = "in " .. a
                           if a == 0 then CancelPendingEquip(0) end
                           Log[#Log + 1] = "out " .. a
                       end)
                       CancelPendingEquip(0) Log[#Log + 1] = "after""#,
                )
                .unwrap();
            script.eval::<Vec<String>>("return Log").unwrap()
        })
        .unwrap();
        assert_eq!(log, ["in 0", "in 16", "out 16", "out 0", "after"]);
        assert!(!app
            .world()
            .resource::<PendingItemOps>()
            .is_locked(SWORD_GUID));
    }

    /// The same put-down of an item that binds nothing sends and clears the cursor, the item locked until the answer (`0x6dfc04`, `0x6dfc0d`).
    #[test]
    fn placing_an_item_that_binds_nothing_sends_and_clears_the_cursor() {
        let (mut app, rx) = axe_world(Some(0), false);
        let held = crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script
                .run("PickupContainerItem(0, 1) PickupInventoryItem(16)")
                .unwrap();
            script.cursor_payload()
        })
        .unwrap();
        assert!(held.is_none());
        run_container_clicks(app.world_mut());
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::SwapInvItem { .. })
        ));
        assert!(app.world().resource::<PendingItemOps>().is_locked(AXE_GUID));
    }

    /// A two-hander dropped on the off hand swaps only with the bypass spell known (`0x6d4a00`), else auto-equips (`0x5e89f3`).
    #[test]
    fn dropping_a_two_hander_on_the_off_hand_sends_the_swap_with_the_spell() {
        for (knows, sent_want) in [
            (true, "SwapInvItem { src_slot: 23, dst_slot: 16 }"),
            (false, "AutoEquipItem { bag_index: 255, slot: 23 }"),
        ] {
            let (mut app, rx) = axe_world(Some(0), false);
            app.world_mut().resource_mut::<Items>().insert_template(
                FLURRY_AXE,
                Some(ItemInfo {
                    class: 2,
                    subclass: 8,
                    inventory_type: 17,
                    ..crate::items::test_template("Flurry Axe")
                }),
            );
            let mut spells = crate::windows::action::Spells::empty_for_tests();
            spells.catalog =
                benilla_formats::SpellCatalog::from_displays(std::collections::HashMap::from([(
                    46917u32,
                    benilla_formats::SpellDisplay {
                        effects: [155, 0, 0],
                        equipped_item_class: 2,
                        equipped_item_subclass_mask: 0xa1b3,
                        equipped_item_inventory_type_mask: (1 << 21) | (1 << 22),
                        ..Default::default()
                    },
                )]));
            app.insert_resource(spells);
            app.insert_resource(crate::windows::action::PlayerActions {
                spells: if knows {
                    [46917].into_iter().collect()
                } else {
                    Default::default()
                },
                ..Default::default()
            });
            let main_two_hand = 0x4000_0000_0000_0aaa_u64;
            let me = app
                .world_mut()
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(app.world())
                .unwrap();
            {
                let main_field = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
                let mut entity = app.world_mut().entity_mut(me);
                let mut store = entity.get_mut::<ObjectStore>().unwrap();
                store.0.merge(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x8),
                    (main_field, main_two_hand as u32),
                    (main_field + 1, (main_two_hand >> 32) as u32),
                ]));
            }
            crate::items::test_spawn_item(
                app.world_mut(),
                main_two_hand,
                ObjectFields::from_pairs(&[(F_OBJECT_ENTRY, FLURRY_AXE)]),
                false,
            );
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                1,
                ContainerSlot {
                    guid: AXE_GUID,
                    item_id: FLURRY_AXE,
                    count: 1,
                    ..Default::default()
                },
            );
            let bag = ContainerState {
                bag_family: 0,
                name: Some("Backpack".into()),
                num_slots: 16,
                slots,
            };
            let mut inv: benilla_ui::script::InventorySlots = Default::default();
            inv[16] = Some(benilla_ui::script::InvSlotView {
                item_id: FLURRY_AXE,
                guid: main_two_hand,
                ..Default::default()
            });
            let (cursor, fits, locked) =
                crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
                    script.set_container(0, Some(bag));
                    script.set_inventory_slots(inv);
                    script.run("PickupContainerItem(0, 1)").unwrap();
                    let fits = script.eval::<bool>("return CursorCanGoInSlot(17)").unwrap();
                    let locked = script
                        .eval::<bool>("return IsInventoryItemLocked(17)")
                        .unwrap();
                    script.run("PickupInventoryItem(17)").unwrap();
                    (script.cursor_payload(), fits, locked)
                })
                .unwrap();
            assert_eq!(fits, knows, "the off-hand slot, spell known {knows}");
            assert!(!locked, "the empty off-hand slot is unlocked");
            assert!(
                cursor.is_none(),
                "the drop took the cursor's item: cursor {cursor:?}"
            );
            run_container_clicks(app.world_mut());
            let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
            assert_eq!(sent, [sent_want], "spell known {knows}");
        }
    }

    /// A swap no verb gated, its item's record not cached: the drain's gate keeps it on the record's callback and asks for the record, sending no swap (`0x6dfa1d`); the callback runs it again and it goes out (`0x6db6f0`).
    #[test]
    fn a_drained_swap_whose_record_is_not_cached_waits_for_it() {
        let (mut app, rx) = axe_world(None, false);
        app.init_non_send_resource::<crate::items::RecordWaits>();
        // The drain's steps fire their raises off the handler queue, with the `World` lent.
        app.init_resource::<crate::ui_host::script::live::UiEvents>();
        {
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            script.set_container(0, Some(bag_with_the_axe(1)));
            script.set_inventory_slots(Default::default());
            // No `World` is lent: the verb's own gate reads nothing and the move waits for the drain.
            script
                .run("PickupContainerItem(0, 1) PickupInventoryItem(16)")
                .unwrap();
        }
        run_container_clicks(app.world_mut());
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        assert!(
            sent.iter().all(|c| !c.starts_with("Swap")) && sent.iter().any(|c| c.contains("871")),
            "the record is asked for and no swap goes out: {sent:?}"
        );
        let waits = app
            .world()
            .non_send_resource::<crate::items::RecordWaits>()
            .waiting()
            .to_vec();
        let [(FLURRY_AXE, crate::items::RecordWait::Ui(wait))] = waits[..] else {
            panic!("one wait on the axe's record: {waits:?}");
        };
        assert!(matches!(wait, benilla_ui::script::ItemRecordWait::Swap(_)));

        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(FLURRY_AXE, Some(crate::items::test_template("Flurry Axe")));
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .item_record_callback(FLURRY_AXE, true, wait);
        run_container_clicks(app.world_mut());
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(sent, ["SwapInvItem { src_slot: 23, dst_slot: 15 }"]);
    }

    fn load_ui(s: &UiScript) {
        // Chain files, so through the chain-aware reader.
        for file in [
            "Interface\\FrameXML\\GlobalStrings.lua",
            "Interface\\FrameXML\\Fonts.xml",
            "Interface\\FrameXML\\BasicControls.xml",
            "Interface\\FrameXML\\LocaleProperties.lua",
            r"Interface\FrameXML\UIParent.xml",
            r"Interface\FrameXML\MoneyFrame.lua",
            r"Interface\FrameXML\MoneyFrame.xml",
            "Interface\\FrameXML\\StaticPopup.xml",
        ] {
            crate::ui_host::script::load_ui_for_test(s, file);
        }
    }

    fn bag_with_the_axe(quality: u32) -> ContainerState {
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
                texture: Some("Interface\\Icons\\INV_Axe_01".into()),
                count: 1,
                quality: Some(quality),
                item_id: FLURRY_AXE,
                link: Some("|cffa335ee|Hitem:871:0:0:0:0:0:0:0:0|h[Flurry Axe]|h|r".into()),
                locked: false,
                equip: benilla_ui::script::EquipFacts::new(2, 8, 17, 0),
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

    /// Places the axe from backpack slot 1 on the empty main hand and runs the move drain.
    fn place_the_axe_on_the_doll() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        place_the_axe_with(2, 4, false)
    }

    fn place_the_axe_with_bonding(
        bonding: u32,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        place_the_axe_with(bonding, 4, false)
    }

    /// The place, over everything the gate reads; `quality` must not matter.
    fn place_the_axe_with(
        bonding: u32,
        quality: u32,
        already_bound: bool,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<PendingItemOps>()
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            .init_resource::<Items>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(NetCommands(tx));

        app.world_mut().spawn((
            SelfPlayer,
            ObjectStore(ObjectFields::from_pairs(&[
                (F_PACK_SLOT_1, AXE_GUID as u32),
                (F_PACK_SLOT_1 + 1, (AXE_GUID >> 32) as u32),
            ])),
        ));
        crate::items::test_spawn_item(
            app.world_mut(),
            AXE_GUID,
            ObjectFields::from_pairs(&[
                (F_OBJECT_ENTRY, FLURRY_AXE),
                (F_ITEM_FLAGS, u32::from(already_bound)),
            ]),
            false,
        );
        let mut items = app.world_mut().resource_mut::<Items>();
        items.insert_template(
            FLURRY_AXE,
            Some(ItemInfo {
                quality,
                bonding,
                ..crate::items::test_template("Flurry Axe")
            }),
        );

        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        load_ui(&script);
        script.set_container(0, Some(bag_with_the_axe(quality)));
        let doll: benilla_ui::script::InventorySlots = Default::default();
        script.set_inventory_slots(doll);
        // Pick up and drop on the main hand: a queued move and a pending CURSOR_UPDATE.
        script.run("PickupContainerItem(0, 1)").unwrap();
        script.run("PickupInventoryItem(16)").unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());
        (app, rx)
    }

    fn shown(app: &mut App, which: &str) -> bool {
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .eval::<bool>(&format!(
                "return StaticPopup_FindVisible(\"{which}\") ~= nil"
            ))
            .unwrap()
    }

    /// The question is queued behind the place's own `CURSOR_UPDATE`, whose `StaticPopup_Hide`
    /// (`UIParent.lua:357-359`) would otherwise cancel it unseen: benilla drains a step after the
    /// input pass, where the reference defers inside the call. A later cursor change retires it.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn placing_a_boe_on_the_doll_asks_and_survives_its_own_cursor_update() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_on_the_doll();
        assert!(
            rx.try_iter().next().is_none(),
            "the deferred place sends nothing"
        );
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "the question is queued, so it is not up in the drain's own frame"
        );

        // The next tick flushes the place's CURSOR_UPDATE, then the question.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            shown(&mut app, "EQUIP_BIND"),
            "the dialog survives its own place's CURSOR_UPDATE and shows"
        );
        assert_eq!(
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .eval::<i64>("return StaticPopup_FindVisible(\"EQUIP_BIND\").data")
                .unwrap(),
            0,
            "carrying the pending-array index, which is 0 for the first record"
        );

        // A quiet frame changes nothing.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(shown(&mut app, "EQUIP_BIND"), "and stays up");

        // A later cursor change retires it, and its OnHide cancels the record.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .fire_event("CURSOR_UPDATE", vec![]);
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "a later cursor change still retires the stale question"
        );
        run_container_clicks(app.world_mut());
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0,
            "and the record it was holding is freed, not leaked"
        );
        assert!(
            rx.try_iter().next().is_none(),
            "a retired question never sends"
        );
    }

    /// The accept re-issues the place (1.12 has no confirm opcode); `suppress` stops a second ask.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn accepting_re_issues_the_place_and_does_not_ask_again() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_on_the_doll();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(shown(&mut app, "EQUIP_BIND"));

        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("StaticPopup_OnClick(StaticPopup_FindVisible(\"EQUIP_BIND\"), 1)")
            .unwrap();
        run_container_clicks(app.world_mut());

        // Backpack slot 1 is 255/23 and the main hand 255/15, both in the player's own array.
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                sent[..],
                [ClientCommand::SwapInvItem {
                    src_slot: 23,
                    dst_slot: 15
                }]
            ),
            "the accept sends the original swap, once: {sent:?}"
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0,
            "and frees its record — the OnHide's cancel finds nothing left to cancel"
        );
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "and no second question is queued: the re-issue was suppressed"
        );
    }

    /// The stock popup cancels twice, from `OnCancel` and `OnHide`; the second finds the record
    /// already free.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn cancelling_sends_nothing_and_the_doubled_cancel_is_harmless() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_on_the_doll();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("StaticPopup_OnClick(StaticPopup_FindVisible(\"EQUIP_BIND\"), 2)")
            .unwrap();
        assert_eq!(
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .waiting_equip_answers()
                .len(),
            2,
            "OnCancel and OnHide both fire"
        );
        run_container_clicks(app.world_mut());
        assert!(rx.try_iter().next().is_none(), "a cancel never sends");
    }

    /// The equip predicate is `bonding == 2` alone, with no quality leg.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn only_bind_on_equip_defers_the_place() {
        benilla_formats::wow_data_or_skip!();
        for (bonding, why) in [
            (0u32, "no bind"),
            (1, "bind on PICKUP is the loot arm's value, not this one"),
            (3, "bind on USE is the use arm's"),
            (4, "quest item"),
        ] {
            let (mut app, rx) = place_the_axe_with_bonding(bonding);
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .tick(0.01);
            assert!(
                !shown(&mut app, "EQUIP_BIND"),
                "bonding {bonding} must not ask ({why})"
            );
            assert!(
                rx.try_iter().next().is_some(),
                "bonding {bonding} places straight through ({why})"
            );
        }
    }

    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn a_white_bind_on_equip_item_still_asks() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_with(2, 1, false);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            shown(&mut app, "EQUIP_BIND"),
            "quality 1 is irrelevant to the equip arm"
        );
        assert!(rx.try_iter().next().is_none());
    }

    /// The predicate the tooltip's Soulbound override also uses.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn an_already_bound_item_places_without_asking() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_with(2, 4, true);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "there is nothing left to bind"
        );
        assert!(rx.try_iter().next().is_some(), "and it places");
    }

    /// The auto-equip arm (event 289): the same predicate and re-issue, its own dialog.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn auto_equipping_a_boe_asks_and_the_accept_re_issues() {
        benilla_formats::wow_data_or_skip!();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<PendingItemOps>()
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            .init_resource::<Items>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(NetCommands(tx));
        app.world_mut().spawn((
            SelfPlayer,
            ObjectStore(ObjectFields::from_pairs(&[
                (F_PACK_SLOT_1, AXE_GUID as u32),
                (F_PACK_SLOT_1 + 1, (AXE_GUID >> 32) as u32),
            ])),
        ));
        crate::items::test_spawn_item(
            app.world_mut(),
            AXE_GUID,
            ObjectFields::from_pairs(&[(F_OBJECT_ENTRY, FLURRY_AXE)]),
            false,
        );
        let mut items = app.world_mut().resource_mut::<Items>();
        items.insert_template(
            FLURRY_AXE,
            Some(ItemInfo {
                quality: 4,
                bonding: 2,
                ..crate::items::test_template("Flurry Axe")
            }),
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        load_ui(&script);
        script.set_container(0, Some(bag_with_the_axe(4)));
        script.run("PickupContainerItem(0, 1)").unwrap();
        script.run("AutoEquipCursorItem()").unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());

        assert!(
            rx.try_iter().next().is_none(),
            "the deferred equip sends nothing"
        );
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            shown(&mut app, "AUTOEQUIP_BIND"),
            "the auto-equip arm raises its OWN dialog, not the placement one"
        );
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "and the two are distinct entries"
        );

        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("StaticPopup_OnClick(StaticPopup_FindVisible(\"AUTOEQUIP_BIND\"), 1)")
            .unwrap();
        run_container_clicks(app.world_mut());
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                sent[..],
                [ClientCommand::AutoEquipItem {
                    bag_index: 255,
                    slot: 23
                }]
            ),
            "the accept re-issues the auto-equip on the item's wire position: {sent:?}"
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
    }

    /// The conjunct, driven by its level leg.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn an_unusable_item_is_never_asked_about() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = place_the_axe_with(2, 4, false);
        // A real player level (the fixture's 0 declines to judge) and a template it refuses.
        {
            let mut s = app.world_mut().non_send_resource_mut::<UiScript>();
            s.set_player_req_state(benilla_ui::script::PlayerReqState {
                level: 10,
                class_id: 1,
                race_id: 1,
                ..Default::default()
            });
            s.set_item_template(
                FLURRY_AXE,
                benilla_ui::script::ItemTemplateView {
                    required_level: 60,
                    allowable_class: -1,
                    allowable_race: -1,
                    ..Default::default()
                },
            );
        }
        // Re-run the place now that the item is out of reach.
        {
            let s = app.world_mut().non_send_resource_mut::<UiScript>();
            s.run("PickupContainerItem(0, 1)").unwrap();
            s.run("PickupInventoryItem(16)").unwrap();
        }
        let _ = rx.try_iter().count();
        run_container_clicks(app.world_mut());
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            !shown(&mut app, "EQUIP_BIND"),
            "a level-60 axe on a level-10 player asks nothing"
        );
        assert!(
            rx.try_iter().next().is_some(),
            "it places, and the server refuses it — which is where that refusal belongs"
        );
    }

    /// Right-clicks a bind-on-use item in a bag (the use arm, event 290); `no_use_spell` drops its
    /// on-use spell, since four of the five paths into the reference's question are failed spell
    /// lookups and it still asks.
    fn right_click_a_bind_on_use_item(
        no_use_spell: bool,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let mut template = crate::items::test_template("A Bind-On-Use Thing");
        template.bonding = 3;
        template.quality = 3;
        template.inventory_type = 0; // not equippable, so the equip fork above cannot claim it
        if !no_use_spell {
            template.spells = vec![benilla_protocol::messages::ItemSpellEntry {
                index: 0,
                spell_id: 4321,
                trigger: 0, // ON_USE
                charges: 0,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            }];
            template.use_spell = Some(benilla_protocol::messages::ItemUseSpell {
                spell_id: 4321,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            });
        }
        let (mut app, rx) = bag_click_world(template, 0);
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        load_ui(&script);
        script.set_container(0, Some(bag_with_the_axe(3)));
        script.run("UseContainerItem(0, 1)").unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());
        (app, rx)
    }

    /// The axe in the backpack's first slot with `template`, held by a player of `level`, and
    /// what a bag click's applier reads.
    fn bag_click_world(
        template: ItemInfo,
        level: u32,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.add_message::<crate::units::creature_anim::SheathRequest>()
            .init_resource::<crate::windows::merchant::MerchantOpen>()
            .init_non_send_resource::<crate::windows::bank::BankOpen>()
            .init_resource::<crate::windows::item_text::ItemText>()
            .init_resource::<PendingItemOps>()
            .init_resource::<crate::windows::bind_confirm::PendingEquips>()
            .init_resource::<crate::windows::bind_confirm::PendingBindOnUse>()
            .init_resource::<crate::windows::loot::LootLatch>()
            .init_resource::<crate::windows::loot::LootState>()
            .init_resource::<crate::windows::loot::LootConfig>()
            .init_resource::<crate::target::Selection>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .init_resource::<crate::spell::cast_target::AutoSelfCast>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<crate::player::Player>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<crate::windows::chat::ChatLog>()
            .init_resource::<crate::spell::AutoRepeatActive>()
            .init_resource::<crate::spell::targeting::SpellTargeting>()
            .init_resource::<crate::spell::HeldForPick>()
            .init_resource::<Items>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .insert_resource(NetCommands(tx));
        app.world_mut().spawn((
            SelfPlayer,
            ObjectStore(ObjectFields::from_pairs(&[
                (F_PACK_SLOT_1, AXE_GUID as u32),
                (F_PACK_SLOT_1 + 1, (AXE_GUID >> 32) as u32),
                (benilla_protocol::field::FIELD_UNIT_LEVEL, level),
                // A human warrior: the can-use test refuses class and race 0.
                (benilla_protocol::field::FIELD_UNIT_BYTES_0, 1 | 1 << 8),
            ])),
        ));
        crate::items::test_spawn_item(
            app.world_mut(),
            AXE_GUID,
            ObjectFields::from_pairs(&[(F_OBJECT_ENTRY, FLURRY_AXE)]),
            false,
        );
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(FLURRY_AXE, Some(template));
        (app, rx)
    }

    /// Right-clicks a bind-on-equip bracer in a bag with the `World` lent and held by the
    /// applier, as the verb's call applies (`AUTOEQUIP_BIND`'s arm, `0x6dfdc8`/`0x6dfe31`); the
    /// can-use test (`0x6dc3f0`) reads the held `World`, not the VM's view of it.
    fn right_click_a_bind_on_equip_bracer(
        level: u32,
        required_level: u32,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>, Option<i64>) {
        let template = ItemInfo {
            bonding: crate::windows::bind_confirm::BIND_WHEN_EQUIPPED,
            quality: 2,
            inventory_type: 9, // INVTYPE_WRISTS
            required_level,
            ..crate::items::test_template("Vizier Bracelets")
        };
        let (mut app, rx) = bag_click_world(template, level);
        let mut script = UiScript::new().unwrap();
        script.set_container(0, Some(bag_with_the_axe(2)));
        script
            .run(
                r#"local f = CreateFrame("Frame")
                   f:RegisterEvent("AUTOEQUIP_BIND_CONFIRM")
                   f:SetScript("OnEvent", function(_, _, index) ASKED = index end)
                   UseContainerItem(0, 1)"#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());
        let asked = app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<Option<i64>>("return ASKED")
            .unwrap();
        (app, rx, asked)
    }

    /// The reported crash: right-clicking an unbound bind-on-equip item the player can wear asks
    /// `AUTOEQUIP_BIND_CONFIRM` and sends nothing, with the applier holding the lent `World`.
    #[test]
    fn right_clicking_a_bind_on_equip_item_asks_before_equipping_it() {
        let (app, rx, asked) = right_click_a_bind_on_equip_bracer(80, 79);
        assert_eq!(asked, Some(0), "the question signals with its index");
        assert_eq!(
            app.world()
                .non_send_resource::<UiScript>()
                .cursor_item()
                .map(|i| (i.bag, i.slot, i.item_id)),
            Some((0, 1, FLURRY_AXE)),
            "the bracer went up on the cursor and stays there under the question (`0x6dfee0`)"
        );
        assert!(
            rx.try_iter().next().is_none(),
            "the deferred equip sends nothing"
        );
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            1
        );
    }

    /// The question's accept re-runs the bag item's auto-equip suppressed (`0x6e01a0` ->
    /// `0x6dfee0`): the equip goes out and the cursor it holds clears.
    #[test]
    fn accepting_the_right_clicked_bracer_equips_it_and_empties_the_cursor() {
        let (mut app, rx, asked) = right_click_a_bind_on_equip_bracer(80, 79);
        assert_eq!(asked, Some(0));
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("EquipPendingItem(0)")
            .unwrap();
        run_container_clicks(app.world_mut());
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::AutoEquipItem {
                bag_index: 255,
                slot: 23
            })
        ));
        assert!(app
            .world()
            .non_send_resource::<UiScript>()
            .cursor_item()
            .is_none());
        assert!(
            app.world().resource::<PendingItemOps>().is_locked(AXE_GUID),
            "the accepted equip locks the item before its send (`0x6dfc40`)"
        );
    }

    /// A right-clicked bag item's equip locks it before the send (`0x6dfc40` calls `0x513740`), so
    /// its slot dims and its lock edge fires at its place while the equip is in flight.
    #[test]
    fn a_right_clicked_equip_locks_the_item_before_it_goes_out() {
        let template = ItemInfo {
            inventory_type: 9, // INVTYPE_WRISTS
            ..crate::items::test_template("Plain Bracers")
        };
        let (mut app, rx) = bag_click_world(template, 80);
        let mut script = UiScript::new().unwrap();
        script.set_container(0, Some(bag_with_the_axe(2)));
        script
            .run(
                r#"Locked = {}
                   local f = CreateFrame("Frame")
                   f:RegisterEvent("ITEM_LOCK_CHANGED")
                   f:SetScript("OnEvent", function(_, _, bag, slot)
                       Locked[#Locked + 1] = bag .. "/" .. tostring(slot)
                   end)
                   UseContainerItem(0, 1)"#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        run_container_clicks(app.world_mut());
        assert!(
            app.world().resource::<PendingItemOps>().is_locked(AXE_GUID),
            "the equip in flight holds the item locked"
        );
        assert_eq!(
            app.world()
                .non_send_resource::<UiScript>()
                .eval::<Vec<String>>("return Locked")
                .unwrap(),
            ["0/1"],
            "the lock edge fires once, at the item's bag and slot"
        );
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::AutoEquipItem {
                bag_index: 255,
                slot: 23
            })
        ));
    }

    /// Right-clicks the item at player slot `at`, Lua (`bag`, `slot`), twice before any answer, with
    /// a vendor or a banker open. Answers the sends, each lock edge's place with the count of sends
    /// its listener saw, and whether the item ends locked.
    fn right_click_twice(
        (vendor, banker): (Option<u64>, Option<u64>),
        at: u8,
        (bag, slot): (i64, u32),
    ) -> (Vec<String>, Vec<String>, bool) {
        let (mut app, rx) = bag_click_world(crate::items::test_template("Hearthstone"), 80);
        app.insert_resource(benilla_session::net::SelfGuid(Some(0x42)))
            .init_resource::<crate::units::names::NameCache>();
        let world = app.world_mut();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .unwrap();
        let field = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(at);
        world.get_mut::<ObjectStore>(me).unwrap().0 = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x8),
            (field, AXE_GUID as u32),
            (field + 1, (AXE_GUID >> 32) as u32),
        ]);
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(0x42, me);
        world
            .resource_mut::<crate::windows::merchant::MerchantOpen>()
            .vendor = vendor;
        world
            .non_send_resource_mut::<crate::windows::bank::BankOpen>()
            .banker = banker;
        world.insert_non_send_resource(UiScript::new().unwrap());
        let sends = rx.clone();
        crate::ui_host::script::live::with_live_world(world, |script| {
            let lua = script.lua();
            let sent = lua.create_function(move |_, ()| Ok(sends.len())).unwrap();
            lua.globals().set("Sent", sent).unwrap();
            script
                .run(
                    r#"Edges = {}
                       local f = CreateFrame("Frame")
                       f:RegisterEvent("ITEM_LOCK_CHANGED")
                       f:SetScript("OnEvent", function(_, _, bag, slot)
                           Edges[#Edges + 1] = bag .. "/" .. slot .. " after " .. Sent()
                       end)"#,
                )
                .unwrap();
        });
        // Each click is its own call, so the second reads the first one's lock (`0x5d870c`).
        for _ in 0..2 {
            crate::ui_host::script::live::with_live_world(world, |script| {
                script
                    .run(&format!("UseContainerItem({bag}, {slot})"))
                    .unwrap();
            });
            run_container_clicks(world);
        }
        let edges = world
            .non_send_resource::<UiScript>()
            .eval::<Vec<String>>("return Edges")
            .unwrap();
        let locked = world.resource::<PendingItemOps>().is_locked(AXE_GUID);
        let sent = rx.try_iter().map(|c| format!("{c:?}")).collect();
        (sent, edges, locked)
    }

    /// A right-click sale locks the item once the sale is out (`0x5d8891`, `0x5d8898`), and the
    /// locked item ends the next click (`0x5d870c`).
    #[test]
    fn a_right_click_sale_locks_the_item_after_the_send() {
        let (sent, edges, locked) = right_click_twice((Some(0x7), None), 23, (0, 1));
        assert!(locked, "the sold item is locked");
        assert_eq!(
            edges,
            ["0/1 after 1"],
            "one lock edge, the sale already out"
        );
        assert_eq!(
            sent,
            [format!(
                "SellItem {{ vendor: 7, item_guid: {AXE_GUID}, count: 0 }}"
            )]
        );
    }

    /// A deposit locks the item once it is out (`0x5d8857`, `0x5d8869`).
    #[test]
    fn a_right_click_deposit_locks_the_item_after_the_send() {
        let (sent, edges, locked) = right_click_twice((None, Some(0x9)), 23, (0, 1));
        assert!(locked, "the deposited item is locked");
        assert_eq!(edges, ["0/1 after 1"]);
        assert_eq!(sent, ["AutoBankItem { bag: 255, slot: 23 }"]);
    }

    /// A withdrawal locks the item once it is out (`0x5d882f`, `0x5d8869`).
    #[test]
    fn a_right_click_withdrawal_locks_the_item_after_the_send() {
        let (sent, edges, locked) = right_click_twice((None, Some(0x9)), 39, (-1, 1));
        assert!(locked, "the withdrawn item is locked");
        assert_eq!(edges, ["-1/1 after 1"]);
        assert_eq!(sent, ["AutoStoreBankItem { bag: 255, slot: 39 }"]);
    }

    /// A right-click on an equippable bracer with a trade in `trade`'s state: whether the axe is
    /// offered, whether the partner stands. Answers the app, its sends and the lines shown.
    fn right_click_with_a_trade(
        offered: bool,
        partner: bool,
    ) -> (
        App,
        crossbeam_channel::Receiver<ClientCommand>,
        Vec<benilla_ui::frames::action::errors::UiError>,
    ) {
        let template = ItemInfo {
            inventory_type: 9, // INVTYPE_WRISTS
            ..crate::items::test_template("Plain Bracers")
        };
        let (mut app, rx) = bag_click_world(template, 80);
        let mut trade = crate::windows::trade::TradeSession::default();
        // The offered test needs a partner (`0x5864d3`).
        trade.begin(0x7);
        trade.open_window(0);
        if offered {
            trade.offer_item_for_test(AXE_GUID);
        }
        if !partner {
            // A close zeroes the partner alone: the offered guid stands (`0x587102`).
            trade.close_window();
        }
        app.insert_resource(trade);
        let mut script = UiScript::new().unwrap();
        script.set_container(0, Some(bag_with_the_axe(2)));
        script.run("UseContainerItem(0, 1)").unwrap();
        app.insert_non_send_resource(script);
        let _ = crate::windows::action::take_lines_in_turn();
        run_container_clicks(app.world_mut());
        let lines = crate::windows::action::take_lines_in_turn();
        (app, rx, lines)
    }

    /// An item in our trade offer is refused before it goes up on the cursor (`0x6dff3b` ->
    /// `0x5864d0`): `ERR_EQUIP_TRADE_ITEM` (`0x6dff47`), no cursor, no lock, nothing sent.
    #[test]
    fn a_right_clicked_item_in_our_trade_offer_is_refused() {
        let (app, rx, lines) = right_click_with_a_trade(true, true);
        assert_eq!(
            lines,
            [benilla_ui::frames::action::errors::UiError::key(
                "ERR_EQUIP_TRADE_ITEM"
            )]
        );
        assert!(rx.try_iter().next().is_none(), "nothing is sent");
        assert!(app
            .world()
            .non_send_resource::<UiScript>()
            .cursor_item()
            .is_none());
        assert!(!app.world().resource::<PendingItemOps>().is_locked(AXE_GUID));
    }

    /// With no partner the offered test answers no (`0x5864d3`-`0x5864de`), and an item not in the
    /// offer passes the walk (`0x5864f0`-`0x58650a`): both equip.
    #[test]
    fn a_closed_trade_or_an_item_not_offered_equips() {
        for (offered, partner) in [(true, false), (false, true)] {
            let (_app, rx, lines) = right_click_with_a_trade(offered, partner);
            assert!(lines.is_empty(), "{offered} {partner}: {lines:?}");
            assert!(
                matches!(
                    rx.try_iter().next(),
                    Some(ClientCommand::AutoEquipItem {
                        bag_index: 255,
                        slot: 23
                    })
                ),
                "{offered} {partner}"
            );
        }
    }

    /// The conjunct's can-use leg off the player's fields: a level-79 bracer on a level-10 player
    /// is not asked about, and the equip goes out for the server to refuse.
    #[test]
    fn a_bind_on_equip_item_the_player_cannot_use_is_not_asked_about() {
        let (app, rx, asked) = right_click_a_bind_on_equip_bracer(10, 79);
        assert_eq!(asked, None);
        assert!(
            app.world()
                .non_send_resource::<UiScript>()
                .cursor_item()
                .is_none(),
            "the send clears the cursor it set (`0x6dfebd`)"
        );
        assert!(matches!(
            rx.try_iter().next(),
            Some(ClientCommand::AutoEquipItem {
                bag_index: 255,
                slot: 23
            })
        ));
        assert_eq!(
            app.world()
                .resource::<crate::windows::bind_confirm::PendingEquips>()
                .live(),
            0
        );
    }

    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn right_clicking_a_bind_on_use_item_asks_before_using_it() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = right_click_a_bind_on_use_item(false);
        assert!(
            rx.try_iter().next().is_none(),
            "the deferred use sends nothing"
        );
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(shown(&mut app, "USE_BIND"), "USE_BIND is raised");
        assert_eq!(
            app.world_mut()
                .non_send_resource_mut::<UiScript>()
                .eval::<String>(
                    "return getglobal(StaticPopup_FindVisible(\"USE_BIND\"):GetName() .. \"Text\"):GetText()"
                )
                .unwrap(),
            "Using this item will bind it to you.",
            "the real GlobalStrings USE_NO_DROP"
        );

        // Accept → ConfirmBindOnUse() → the use is re-issued with suppress set.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("StaticPopup_OnClick(StaticPopup_FindVisible(\"USE_BIND\"), 1)")
            .unwrap();
        run_container_clicks(app.world_mut());
        assert!(
            rx.try_iter().count() > 0,
            "the accept re-issues the use rather than sending a confirm packet"
        );
    }

    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn a_bind_on_use_item_with_no_on_use_spell_still_asks() {
        benilla_formats::wow_data_or_skip!();
        let (mut app, rx) = right_click_a_bind_on_use_item(true);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .tick(0.01);
        assert!(
            shown(&mut app, "USE_BIND"),
            "the reference's bind arm sits BELOW the on-use lookup's failure exits, not above them"
        );
        assert!(rx.try_iter().next().is_none());
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use crate::windows::bind_confirm::PendingEquip;
    use benilla_protocol::field::{FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1};
    use benilla_protocol::ObjectFields;
    use bevy::ecs::system::RunSystemOnce;

    const ITEM: u64 = 0x4000_0000_0000_0101;
    const SWORD: u64 = 0x4000_0000_0000_0102;

    /// The cancel unlocks the record's occupants as 12340 files them: a swap's two ends, a slotted equip's equip slot in the item's own container, an auto-equip's source.
    #[test]
    fn a_cancel_names_the_records_occupants() {
        let mut world = World::new();
        world.init_resource::<benilla_session::net::GuidIndex>();
        let pair = |f: u16, g: u64| [(f, g as u32), (f + 1, (g >> 32) as u32)];
        let mut fields = pair(FIELD_PLAYER_PACK_SLOT_1, ITEM).to_vec();
        fields.extend(pair(FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15, SWORD));
        world.spawn((SelfPlayer, ObjectStore(ObjectFields::from_pairs(&fields))));
        let occupants = |world: &mut World, rec: PendingEquip| {
            world
                .run_system_once(
                    move |q: Query<&ObjectStore, With<SelfPlayer>>, objects: Objects| {
                        cancel_occupants(q.iter().next(), &objects, &rec)
                    },
                )
                .unwrap()
        };
        let swap = PendingEquip::Swap {
            src_bag: 0,
            src_slot: 1,
            dst_bag: EQUIPMENT_BAG,
            dst_slot: 16,
        };
        assert_eq!(occupants(&mut world, swap), [ITEM, SWORD]);
        let slotted = PendingEquip::Slot {
            bag: 0,
            slot: 1,
            dst: 15,
        };
        assert_eq!(occupants(&mut world, slotted), [SWORD]);
        let auto = PendingEquip::AutoEquip {
            bag_index: BAG_PLAYER_INVENTORY,
            slot: 23,
            guid: ITEM,
        };
        assert_eq!(occupants(&mut world, auto), [ITEM]);
    }
}
