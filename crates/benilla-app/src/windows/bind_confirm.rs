//! The equip, auto-equip and use soulbind confirmations (`EQUIP_BIND`, `AUTOEQUIP_BIND`,
//! `USE_BIND`). Unlike the loot arm (`bonding == 1` and `quality >= 2`), they read only the
//! template's bonding at `+0x194`, never quality: the item swap and `AutoEquipCursorItem` ask on 2,
//! the item use on 3.
//!
//! There is no confirm packet: `EquipPendingItem(index)` re-runs the original action with the
//! suppress flag set, and `CancelPendingEquip(index)` sends nothing and drops the record. The
//! dialogs are `exclusive`, so a new question hides the standing one, whose `OnHide` cancels it.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_ui::script::ScriptValue;

use crate::items::{Enchants, Items};
use crate::net::Objects;

/// The equip arms' `item_template.bonding` (vmangos `ItemPrototype.h` `ItemBondingType`).
pub(crate) const BIND_WHEN_EQUIPPED: u32 = 2;
/// The use arm's value.
pub(crate) const BIND_WHEN_USE: u32 = 3;

/// One deferred action, stored as its own coordinates rather than a built packet: accept re-runs
/// the same sender with `suppress` set, so a slot that changed under the dialog is re-judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingEquip {
    /// `EQUIP_BIND_CONFIRM`, in Lua space so the re-issue goes back through the move drain's own
    /// sender, which re-derives the wire pair and takes the pending-op lock.
    Swap {
        src_bag: i64,
        src_slot: u32,
        dst_bag: i64,
        dst_slot: u32,
    },
    /// `EQUIP_BIND_CONFIRM` for `EquipItemByName`'s slotted send (`0x6dff90`).
    Slot { bag: i64, slot: u32, dst: u8 },
    /// `AUTOEQUIP_BIND_CONFIRM`, in wire space: the action bar's sender resolves an item entry to
    /// a position and has no Lua pair. The guid lets the re-issue re-take the ammo fork.
    AutoEquip { bag_index: u8, slot: u8, guid: u64 },
}

/// The client's pending-equip array (stride `0x20`), allocated: the event's `arg1` is a 0-based
/// index into it, passed through Lua untouched. Not reset on world enter or leave: the reference
/// zeroes it once at static init.
#[derive(Resource, Default)]
pub(crate) struct PendingEquips {
    slots: Vec<Option<PendingEquip>>,
}

impl PendingEquips {
    /// Files into the first free index, growing only when none is free, as the reference does.
    pub(crate) fn add(&mut self, rec: PendingEquip) -> u32 {
        let idx = match self.slots.iter().position(Option::is_none) {
            Some(i) => {
                self.slots[i] = Some(rec);
                i
            }
            None => {
                self.slots.push(Some(rec));
                self.slots.len() - 1
            }
        };
        u32::try_from(idx).unwrap_or(u32::MAX)
    }

    /// The record at `index`, left filed: the answer reads it at each step and zeroes it last (`0x6e02e2`).
    pub(crate) fn get(&self, index: u32) -> Option<PendingEquip> {
        *self.slots.get(index as usize)?
    }

    /// Frees the element. An index nobody filed does nothing, as the reference bounds-checks the
    /// index.
    pub(crate) fn take(&mut self, index: u32) -> Option<PendingEquip> {
        self.slots.get_mut(index as usize)?.take()
    }

    /// Live records: a cancelled or accepted question must free its element.
    #[cfg(test)]
    pub(crate) fn live(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

/// The use arm's pending state, one cell with no index and no cancel verb: the reference stamps the
/// item guid and target guid and `ConfirmBindOnUse()` re-issues the item use on that target, with
/// suppress set, off them.
#[derive(Resource, Default)]
pub(crate) struct PendingBindOnUse(pub(crate) Option<PendingUse>);

/// The deferred use: the [`crate::windows::items::ItemUse`] call about to be made, which carries
/// what the reference's item and target guids do.
pub(crate) type PendingUse = benilla_ui::frames::items::ItemUse;

/// The deferral's resources in one system parameter. [`Items`] is not in it: every caller already
/// holds it, and a second `ResMut<Items>` in one system conflicts.
#[derive(SystemParam)]
pub(crate) struct BindGate<'w, 's> {
    pub(crate) equips: ResMut<'w, PendingEquips>,
    pub(crate) on_use: ResMut<'w, PendingBindOnUse>,
    /// An enchant can soulbind its item, and the reference walks all seven enchant slots; without
    /// client data only the instance flag counts.
    pub(crate) enchants: Option<Res<'w, Enchants>>,
    /// The can-use test's reads (`0x6dc3f0`), off the `World` the caller holds: the gate runs inside
    /// a verb's applier, where the lent `World` is already borrowed and the VM's view cannot read it.
    reqs: crate::windows::items::feed::UseReqs<'w, 's>,
    /// The trade window, whose offered-item test (`0x5864d0`) refuses an auto-equip (`0x6dff3b`).
    trade: Option<Res<'w, crate::windows::trade::TradeSession>>,
}

impl BindGate<'_, '_> {
    /// Whether `guid` sits in our trade offer (`0x5864d0`): no with no trade partner.
    pub(crate) fn offered(&self, guid: u64) -> bool {
        self.trade.as_deref().is_some_and(|t| t.offers(guid))
    }

    /// The client's item-usable predicate (`0x6dc3f0`) on item `entry`: an item the player cannot
    /// use is never asked about. A record not yet cached and an unpushed player read usable.
    pub(crate) fn usable(&self, entry: u32) -> bool {
        use benilla_ui::frames::items::UseRefusal;
        self.reqs.refusal(entry).is_none()
    }

    /// Whether this equip must ask first: not already bound, `bonding == 2` and equippable.
    /// `item_guid` is the item that would bind (a swap's non-equip side, an auto-equip's clicked
    /// slot); an unknown item or uncached template fails open, as the reference's cache-hit
    /// conjunct does.
    pub(crate) fn equip_binds(
        &self,
        objects: &Objects,
        items: &Items,
        commands: &benilla_session::net::NetCommands,
        item_guid: u64,
    ) -> bool {
        let Some(fields) = objects.object(item_guid) else {
            return false;
        };
        if crate::items::already_bound(fields, self.enchants.as_deref()) {
            return false;
        }
        let Some(entry) = objects.object(item_guid).and_then(|o| o.object_entry()) else {
            return false;
        };
        let Some(t) = items.template(entry, item_guid, commands) else {
            return false;
        };
        t.bonding == BIND_WHEN_EQUIPPED && self.usable(entry)
    }

    /// The use arm's predicate: the reference's item use holds exactly three branches to the cast,
    /// `bonding == 3`, not already bound and `suppress == 0`. There is no can-use leg: that failure
    /// exits before the bind arm.
    pub(crate) fn use_binds(
        &self,
        objects: &Objects,
        items: &Items,
        commands: &benilla_session::net::NetCommands,
        item_guid: u64,
    ) -> bool {
        let Some(fields) = objects.object(item_guid) else {
            return false;
        };
        if crate::items::already_bound(fields, self.enchants.as_deref()) {
            return false;
        }
        let Some(entry) = objects.object(item_guid).and_then(|o| o.object_entry()) else {
            return false;
        };
        items
            .template(entry, item_guid, commands)
            .is_some_and(|t| t.bonding == BIND_WHEN_USE)
    }

    /// Files a deferred equip and raises its dialog. The two equip arms differ only in the event
    /// (`UIParent.lua:324-339`, where each hides the other's dialog first).
    pub(crate) fn defer_equip(
        &mut self,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
        rec: PendingEquip,
    ) {
        let index = self.equips.add(rec);
        let event = match rec {
            PendingEquip::Swap { .. } | PendingEquip::Slot { .. } => "EQUIP_BIND_CONFIRM",
            PendingEquip::AutoEquip { .. } => "AUTOEQUIP_BIND_CONFIRM",
        };
        debug!("ui_bind_confirm: {event} index {index} for {rec:?}");
        // Signalled where it is filed (`0x6dfb3d`, `0x6dfe31`).
        sink.fire(event, vec![ScriptValue::Int(i64::from(index))]);
    }

    /// Files the deferred use and raises `USE_BIND`, with no argument: a second deferred use
    /// replaces the first.
    pub(crate) fn defer_use(
        &mut self,
        sink: &mut dyn crate::windows::action::signals::SignalSink,
        pending: PendingUse,
    ) {
        debug!(
            "ui_bind_confirm: USE_BIND_CONFIRM for wire {}/{}",
            pending.bag_index, pending.slot
        );
        self.on_use.0 = Some(pending);
        // Signalled where it is filed (`0x709387`).
        sink.fire("USE_BIND_CONFIRM", vec![]);
    }
}

/// A swap's bind question filed inside the verb that asked (`0x6dface`): its index, which the verb signals `EQUIP_BIND_CONFIRM` with (`0x6dfb3d`).
pub(crate) fn file_swap(
    In(mv): In<benilla_ui::script::ContainerMove>,
    mut equips: ResMut<PendingEquips>,
) -> u32 {
    equips.add(PendingEquip::Swap {
        src_bag: mv.src_bag,
        src_slot: mv.src_slot,
        dst_bag: mv.dst_bag,
        dst_slot: mv.dst_slot,
    })
}

/// `AutoEquipCursorItem`'s bind question filed inside the verb (`0x6dfdc8`): its index, which the verb signals `AUTOEQUIP_BIND_CONFIRM` with (`0x6dfe31`); `None` when the slot holds no item object.
pub(crate) fn file_auto_equip(
    In((bag, slot)): In<(i64, u32)>,
    mut equips: ResMut<PendingEquips>,
    objects: Objects,
    self_q: Query<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>,
) -> Option<u32> {
    let (bag_index, wire_slot) = benilla_ui::frames::items::wire_pos(bag, slot)?;
    let slot0 = u8::try_from(slot.checked_sub(1)?).ok()?;
    let store = self_q.iter().next()?;
    let guid = crate::windows::items::slot_guid(&store.0, bag, slot0, &objects)?;
    Some(equips.add(PendingEquip::AutoEquip {
        bag_index,
        slot: wire_slot,
        guid,
    }))
}
