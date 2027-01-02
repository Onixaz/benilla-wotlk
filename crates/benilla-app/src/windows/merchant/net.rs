//! The vendor window's packet handlers: each writes the merchant globals and fires its events in its turn.

use benilla_protocol::messages::VendorList;
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use crate::net::NetHandlerApp;

/// Register the vendor handlers and the session-end listener.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::VendorInventory, on_inventory)
        .net_handler(K::VendorBuyResult, on_buy_result)
        .net_handler(K::VendorBuyFailed, on_buy_failed)
        .net_handler(K::VendorSellFailed, on_sell_failed)
        .net_handler(K::Disconnected, on_session_end);
}

/// `SMSG_LIST_INVENTORY` (`0x6d92d0`): a list sets the merchant (`0x6d9af8`); an empty list's refusal opens nothing (`0x6d9ad2`) and only reaches the console.
fn on_inventory(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::VendorInventory {
        vendor,
        items,
        error,
    } = ev
    else {
        return;
    };
    let list = VendorList {
        vendor,
        items,
        error,
    };
    if !list.opens() {
        debug!(
            "net: vendor {:#x} refused its list (reason {:?})",
            list.vendor, list.error
        );
        return;
    }
    debug!(
        "net: vendor {:#x} listed {} items",
        list.vendor,
        list.items.len()
    );
    super::set_merchant(world, list.vendor, list.items);
}

/// `SMSG_BUY_ITEM` (`0x6cdd10`): the row's new count through `0x5840e0`; the bought item itself arrives as an object create.
fn on_buy_result(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::VendorBuyResult {
        vendor,
        slot,
        new_count,
        ..
    } = ev
    {
        super::update_item_quantity(world, vendor, slot, new_count);
    }
}

/// `SMSG_BUY_FAILED` (`0x6cdba0`): `ITEM_ALREADY_SOLD` zeroes each matching row through `0x5840e0`, its `MERCHANT_UPDATE` with each (`0x6cdc06`), then the code's line shows (`0x6cdc23`).
///
/// Deviation: the row is matched by item entry, where the reference matches its vendor slot word
/// (`+0x00`), because the server writes the item entry in that field.
fn on_buy_failed(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::VendorBuyFailed {
        vendor,
        item_entry,
        reason,
    } = ev
    else {
        return;
    };
    debug!("net: buy failed (entry {item_entry}, reason {reason})");
    if reason == benilla_protocol::messages::buy_result::ITEM_ALREADY_SOLD {
        let slots: Vec<u32> = world
            .get_resource::<super::MerchantOpen>()
            .filter(|m| m.vendor == Some(vendor))
            .map(|m| {
                m.items
                    .iter()
                    .filter(|r| r.entry == item_entry)
                    .map(|r| r.slot)
                    .collect()
            })
            .unwrap_or_default();
        for slot in slots {
            super::update_item_quantity(world, vendor, slot, 0);
        }
    }
    if let (Some(key), Some(mut ui)) = (
        super::buy_error_key(reason),
        world.get_resource_mut::<crate::ui_host::script::live::UiEvents>(),
    ) {
        crate::windows::action::show_in_turn(
            &mut ui,
            "ui_merchant",
            benilla_ui::frames::action::errors::UiError::key(key),
        );
    }
}

/// `SMSG_SELL_ITEM`'s error path (`0x6d1540`): a nonzero reason's line shows (`0x6d15f7`) when the vendor it names is a unit in view (`0x6d15d3`-`0x6d15df`), then the named item unlocks, line or none (`0x6d1600`-`0x6d160e`).
fn on_sell_failed(
    In(ev): In<SessionEvent>,
    objects: crate::net::Objects,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::VendorSellFailed {
        vendor,
        item_guid,
        reason,
    } = ev
    {
        debug!("net: sell failed (reason {reason})");
        let in_view = objects
            .object(vendor)
            .is_some_and(|o| o.type_mask() & 0x8 != 0);
        if let Some(key) = super::sell_error_key(reason).filter(|_| in_view) {
            crate::windows::action::show_in_turn(
                &mut ui,
                "ui_merchant",
                benilla_ui::frames::action::errors::UiError::key(key),
            );
        }
        // Reason 0 ends the handler (`0x6d1570`), a zero guid unlocks nothing (`0x6d160a`).
        if reason != 0 && item_guid != 0 {
            ui.world(move |world| crate::windows::items::watch::unlock_item(world, item_guid));
        }
    }
}

/// The vendor is dropped with the connection.
fn on_session_end(In(_): In<SessionEvent>, mut merchant: ResMut<super::MerchantOpen>) {
    merchant.vendor = None;
    merchant.items.clear();
}

#[cfg(test)]
mod tests {
    use benilla_protocol::messages::sell_result;
    use benilla_protocol::SessionEvent;
    use bevy::prelude::*;

    use crate::items::pending_item_ops::PendingItemOps;

    const ITEM: u64 = 0x4000_0000_0000_0007;

    const VENDOR: u64 = 0xf130_0000_0000_0008;

    /// A refusal of `reason` by `vendor` naming the locked item, as a cursor sale leaves it
    /// (`0x585421`), with [`VENDOR`] in view: what the handler showed and whether the item is still
    /// locked.
    fn refuse_by(
        vendor: u64,
        reason: u8,
    ) -> (Vec<benilla_ui::frames::action::errors::UiError>, bool) {
        let mut app = App::new();
        let unit = benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_OBJECT_TYPE,
            0x8,
        )]);
        let unit = app
            .world_mut()
            .spawn(benilla_session::net::ObjectStore(unit))
            .id();
        app.insert_resource(benilla_session::net::GuidIndex([(VENDOR, unit)].into()))
            .init_resource::<benilla_session::net::SelfGuid>()
            .init_resource::<PendingItemOps>()
            .init_resource::<crate::ui_host::script::live::UiEvents>();
        app.insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());
        super::register(&mut app);
        app.world_mut().resource_mut::<PendingItemOps>().lock(ITEM);
        let _ = crate::windows::action::take_lines_in_turn();
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![SessionEvent::VendorSellFailed {
                vendor,
                item_guid: ITEM,
                reason,
            }],
        );
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        let locked = app.world().resource::<PendingItemOps>().is_locked(ITEM);
        (crate::windows::action::take_lines_in_turn(), locked)
    }

    fn refuse(reason: u8) -> (Vec<benilla_ui::frames::action::errors::UiError>, bool) {
        refuse_by(VENDOR, reason)
    }

    /// A vendor that is no unit in view, as the server's zero guid, shows no line (`0x6d15df`); the
    /// item unlocks all the same.
    #[test]
    fn a_refusal_by_no_vendor_in_view_shows_no_line() {
        for vendor in [0, VENDOR + 1] {
            let (lines, locked) = refuse_by(vendor, sell_result::CANT_SELL_ITEM);
            assert!(lines.is_empty() && !locked, "{vendor:#x}: {lines:?}");
        }
    }

    /// `0x6d1600`-`0x6d160e`: the refusal shows its line and unlocks the item it names.
    #[test]
    fn a_refused_cursor_sale_leaves_the_item_unlocked() {
        let (lines, locked) = refuse(sell_result::CANT_SELL_ITEM);
        assert_eq!(
            lines,
            [benilla_ui::frames::action::errors::UiError::key(
                "ERR_VENDOR_NOT_INTERESTED"
            )]
        );
        assert!(!locked);
    }

    /// A reason with no line unlocks too: its case goes straight to `0x6d1600` (`0x6d1581`).
    #[test]
    fn a_refusal_without_a_line_unlocks_the_item() {
        let (lines, locked) = refuse(sell_result::UNK);
        assert!(lines.is_empty(), "{lines:?}");
        assert!(!locked);
    }

    /// `0x6d1570`: reason 0 ends the handler.
    #[test]
    fn a_zero_reason_unlocks_nothing() {
        let (lines, locked) = refuse(0);
        assert!(lines.is_empty() && locked, "{lines:?}");
    }
}
