//! The item seam, and its two confirm popups. The bag click (`PickupContainerItem`) and the
//! paper-doll click both call it when the targeting check and the item-wanted test hold, and pick
//! nothing up; the VM half of that reroute is in `benilla_ui`'s cursor seam.

use bevy::prelude::*;

use benilla_session::net::SelfPlayer;

use super::TargetingWants;

/// Item class Trade Goods, the class of the vellums (`0x52118a`).
const ITEM_CLASS_TRADE_GOODS: u32 = 7;

/// The item guid a confirm popup stands over, written by both confirm exits. The reference never
/// clears it, since the target bind re-tests the word before binding; here every reader goes
/// through [`SpellTargeting::pending_for`], so a stale guid is inert.
#[derive(Resource, Default)]
pub(crate) struct EnchantConfirmItem(Option<u64>);

#[cfg(test)]
impl EnchantConfirmItem {
    /// A confirm popup standing over `guid`.
    pub(crate) fn parked(guid: u64) -> Self {
        Self(Some(guid))
    }
}

/// The clicked item as the reference reads it: template type fields, the rest off the item object.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClickedItem {
    /// Template Class, SubClass and InventoryType.
    pub(crate) class: u32,
    pub(crate) subclass: u32,
    pub(crate) inventory_type: u32,
    /// `ITEM_FIELD_FLAGS & 1` (soulbound), or any of the seven enchantment slots names a row that
    /// [`benilla_formats::EnchantCatalog::binds_the_item`].
    pub(crate) already_bound: bool,
    /// `ITEM_FIELD_ENCHANTMENT` PERM (0) and TEMP (1); `None` for empty, a negative id, or an id
    /// with no `SpellItemEnchantment` row.
    pub(crate) existing_enchant: [Option<u32>; 2],
    /// A purchase whose refund window is open (`item+0x3d4`, `0x5215ad`).
    pub(crate) refund_open: bool,
    /// Bound, but still in its trade window (`0x5210d0`).
    pub(crate) bound_tradeable: bool,
}

/// The enchant the cast would apply, `SpellItemEnchantment[EffectMiscValue]`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NewEnchant {
    pub(crate) id: u32,
    /// `Flags & 1`.
    pub(crate) binds: bool,
}

/// The reference's verdict. Every exit but `Bind` returns before the target bind: a refusal ends
/// the cast and clears the cursor (`0x808200` -> `0x7fee74`), while both popups leave it up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemBind {
    /// The target bind: bind the item and send.
    Bind,
    /// `(spell, 0x0a)`, no packet.
    Refuse(u8),
    /// Park the guid and fire `BIND_ENCHANT` (event 402, no args); its Yes, `BindEnchant`, re-runs
    /// the gate confirmed.
    ConfirmBind,
    /// Park the guid and fire `END_REFUND` with 1; its Yes, `EndRefund(1)`, re-runs the gate
    /// confirmed.
    ConfirmEndRefund,
    /// Park the guid and fire `END_BOUND_TRADEABLE` with `"itemenchant"`; its Yes re-runs the gate
    /// confirmed.
    ConfirmEndBoundTradeable,
    /// Park the guid and fire `REPLACE_ENCHANT` (event 403, old name then new); its Yes,
    /// `ReplaceEnchant`, skips the gate and binds.
    ConfirmReplace { existing: u32, new: u32 },
}

/// Run at the click, for an `ENCHANT_ITEM` (53) or `ENCHANT_ITEM_TEMPORARY` (54) effect, in this
/// order:
///
/// 1. The equip gate: with a nonzero `EquippedItemSubClassMask` the class must match and the
///    subclass bit be set; with a nonzero `EquippedItemInventoryTypeMask` the InventoryType bit
///    must be set. A miss is [`ItemBind::Refuse`], "Invalid target", no packet. The vellum the
///    effect's `EffectMiscValueB` names passes both.
/// 2. The bind confirm: the new enchant's row binds, the item is not
///    [`ClickedItem::already_bound`], the confirmed flag is clear and the InventoryType is nonzero.
/// 3. The replace confirm: the slot is PERM for 53 and TEMP for 54, and both it and the new
///    enchant name a row. It ignores the confirmed flag, so the bind popup's Yes can raise it next.
///
/// A spell with no enchant effect (Disenchant, the `0x4000` lockbox openers) binds outright.
/// The reference walks all three effect slots; [`benilla_formats::SpellDisplay`] carries only
/// slot 0, and a formats test fails if any item-target row puts its enchant in slot 1 or 2.
pub(crate) fn item_bind_verdict(
    def: &benilla_formats::SpellDisplay,
    item: &ClickedItem,
    new: Option<NewEnchant>,
    confirmed: bool,
) -> ItemBind {
    let perm = def.effects[0] == benilla_formats::SPELL_EFFECT_ENCHANT_ITEM;
    if !perm && def.effects[0] != benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY {
        return ItemBind::Bind;
    }
    // A nonzero `EffectMiscValueB` is the subclass of the class 7 item, a vellum, that passes both
    // gates below (`0x52117d`-`0x5211b2`, `ItemSubClass.dbc` through `0x681090`).
    let vellum = def.effect_misc_value_b[0] != 0
        && item.class == ITEM_CLASS_TRADE_GOODS
        && i64::from(item.subclass) == i64::from(def.effect_misc_value_b[0]);
    if !vellum && def.equipped_item_subclass_mask != 0 {
        let class_ok = i64::from(item.class) == i64::from(def.equipped_item_class);
        let sub_ok =
            item.subclass < 32 && def.equipped_item_subclass_mask & (1u32 << item.subclass) != 0;
        if !(class_ok && sub_ok) {
            return ItemBind::Refuse(crate::spell::cast_target::ERR_INVALID_TARGET);
        }
    }
    if !vellum
        && def.equipped_item_inventory_type_mask != 0
        && !(item.inventory_type < 32
            && def.equipped_item_inventory_type_mask & (1u32 << item.inventory_type) != 0)
    {
        return ItemBind::Refuse(crate::spell::cast_target::ERR_INVALID_TARGET);
    }
    if new.is_some_and(|n| n.binds) && !item.already_bound && !confirmed && item.inventory_type != 0
    {
        return ItemBind::ConfirmBind;
    }
    // A temporary enchant leaves a refund open; a bound item's trade window ends unless it is a
    // temporary enchant that does not bind (`0x5210d0`).
    if item.refund_open && perm && !confirmed {
        return ItemBind::ConfirmEndRefund;
    }
    if item.bound_tradeable && !confirmed && (perm || new.is_some_and(|n| n.binds)) {
        return ItemBind::ConfirmEndBoundTradeable;
    }
    if let Some(new) = new {
        if let Some(existing) = item.existing_enchant[usize::from(!perm)] {
            return ItemBind::ConfirmReplace {
                existing,
                new: new.id,
            };
        }
    }
    ItemBind::Bind
}

/// The item seam's step inside the verb's call that made it, each its own press: the bag and
/// paper-doll pick resolves the clicked slot's item, runs [`item_bind_verdict`] and on a pass binds
/// it for the cast send (`CMSG_CAST_SPELL` for an enchant, `CMSG_USE_ITEM` for a poison bottle);
/// `BindEnchant` re-runs the gate confirmed, `ReplaceEnchant` binds outright, and the trade
/// window's not-traded slot (`0x5198a0`) raises the replace popup over an enchant, whose Accept
/// casts (`0x80c5f0`). An empty slot (the reference's null-item guard), a refusal or a confirm keeps
/// the mode.
pub(crate) fn commit_item_pick(world: &mut World, pick: benilla_ui::script::ItemPick) {
    use crate::ui_host::script_calls::press_step;
    use benilla_ui::script::{EnchantConfirm, ItemPick};
    let leg = match pick {
        ItemPick::TradeSlot { accepted } => PickLeg::TradeSlot(accepted),
        ItemPick::Slot { bag, slot } => {
            let Some(guid) = world
                .run_system_cached_with(pick_guid, (bag, slot))
                .ok()
                .flatten()
            else {
                return;
            };
            PickLeg::Ask(guid, false)
        }
        // `0x52345b`: the parked imbue at the parked item.
        ItemPick::Confirm(EnchantConfirm::SpellEnchant) => PickLeg::SpellEnchant,
        ItemPick::Confirm(answer) => {
            let Some(guid) = world.get_resource::<EnchantConfirmItem>().and_then(|p| p.0) else {
                return;
            };
            match answer {
                EnchantConfirm::Bind => PickLeg::Ask(guid, true),
                _ => PickLeg::Outright(guid),
            }
        }
    };
    press_step(world, item_leg, leg);
}

/// One leg of [`commit_item_pick`], run as its own press.
#[derive(Clone, Copy, Debug)]
enum PickLeg {
    TradeSlot(bool),
    SpellEnchant,
    Ask(u64, bool),
    Outright(u64),
}

/// The picked slot's item guid; an empty slot keeps the mode.
fn pick_guid(
    In((bag, slot)): In<(i64, u32)>,
    self_q: Query<&benilla_session::net::ObjectStore, With<SelfPlayer>>,
    objects: crate::net::Objects,
) -> Option<u64> {
    let slot0 = u8::try_from(slot.saturating_sub(1)).unwrap_or(0);
    let guid = self_q
        .iter()
        .next()
        .and_then(|store| crate::frames::items::slot_guid(&store.0, bag, slot0, &objects));
    if guid.is_none() {
        debug!("ui_action: item pick on an empty slot (bag {bag} slot {slot}) — mode kept");
    }
    guid
}

#[allow(clippy::too_many_arguments)]
fn item_leg(
    In(leg): In<PickLeg>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    refunds: Option<NonSend<crate::frames::socket::RefundRecords>>,
    self_q: Query<&benilla_session::net::ObjectStore, With<SelfPlayer>>,
    enchants: Option<Res<crate::items::Enchants>>,
    mut parked: ResMut<EnchantConfirmItem>,
    windows: (
        Res<benilla_session::net::PlayedClock>,
        Option<Res<crate::frames::trade::TradeSession>>,
    ),
    mut ladder: crate::spell::CastLadder,
) {
    let (played, trade) = windows;
    let played_now = played.now();
    'leg: {
        match leg {
            PickLeg::TradeSlot(accepted) => {
                let Some(current) = trade.as_deref().and_then(|t| t.their_enchant_slot()) else {
                    break 'leg;
                };
                let held = ladder.ground.pending_for(TargetingWants::Item);
                let Some((spell_id, commit)) = held else {
                    break 'leg;
                };
                let replaced = (!accepted && current != 0)
                    .then(|| {
                        let def = ladder.spells.as_deref()?.catalog.get(spell_id)?;
                        let catalog = &enchants.as_deref()?.0;
                        let existing = catalog.name(current)?;
                        (0..3)
                            .filter(|&i| {
                                def.effects[i] == benilla_formats::SPELL_EFFECT_ENCHANT_ITEM
                            })
                            .find_map(|i| {
                                let id = u32::try_from(def.effect_misc_value[i]).ok()?;
                                Some((existing.to_string(), catalog.name(id)?.to_string()))
                            })
                    })
                    .flatten();
                match replaced {
                    Some((existing, new)) => ui.fire(
                        "TRADE_REPLACE_ENCHANT",
                        vec![
                            benilla_ui::script::ScriptValue::Str(existing),
                            benilla_ui::script::ScriptValue::Str(new),
                        ],
                    ),
                    None => ladder.commit_targeted(
                        spell_id,
                        commit,
                        crate::spell::cast_send::TargetedBind::TradeItem,
                    ),
                }
            }
            PickLeg::SpellEnchant => {
                // `0x52345b`: the parked imbue cast at the parked item, confirmed; nothing parked, nothing cast.
                let parked = ladder
                    .spell_enchant
                    .as_deref_mut()
                    .and_then(|c| c.parked.take());
                if let Some((spell_id, item)) = parked {
                    debug!("ui_action: imbue {spell_id} confirmed onto {item:#x}");
                    ladder.commit_targeted(
                        spell_id,
                        crate::spell::CastCommit::Spell,
                        crate::spell::cast_send::TargetedBind::Item(item),
                    );
                }
            }
            PickLeg::Ask(item_guid, confirmed) => {
                let held = ladder.ground.pending_for(TargetingWants::Item);
                let Some((spell_id, commit)) = held else {
                    break 'leg; // a click raced a cancel
                };
                // An unresolved template binds ungated and the server judges.
                let entry = ladder
                    .objects
                    .object(item_guid)
                    .and_then(|o| o.object_entry());
                let clicked = match entry {
                    Some(entry) => ladder
                        .items
                        .template(entry, item_guid, &ladder.commands)
                        .map(|t| (t.class, t.subclass, t.inventory_type)),
                    None => None,
                };
                let def = ladder
                    .spells
                    .as_deref()
                    .and_then(|s| s.catalog.get(spell_id));
                let (Some(def), Some((class, subclass, inventory_type))) = (def, clicked) else {
                    debug!(
                        "ui_action: item pick — cast {spell_id} at item {item_guid:#x} (ungated)"
                    );
                    ladder.commit_targeted(
                        spell_id,
                        commit,
                        crate::spell::cast_send::TargetedBind::Item(item_guid),
                    );
                    break 'leg;
                };
                let cat = enchants.as_deref();
                let fields = ladder.objects.object(item_guid);
                let item = ClickedItem {
                    class,
                    subclass,
                    inventory_type,
                    // The same predicate as the tooltip's Soulbound line.
                    already_bound: fields.is_some_and(|f| crate::items::already_bound(f, cat)),
                    existing_enchant: [0u8, 1]
                        .map(|slot| fields.and_then(|f| crate::items::live_enchant(f, slot, cat))),
                    // The record on the item (`item+0x3d4`).
                    refund_open: refunds
                        .as_deref()
                        .is_some_and(|r| r.open(item_guid, played_now)),
                    bound_tradeable: fields.is_some_and(|f| {
                        crate::frames::socket::bound_tradeable(
                            f,
                            self_q.iter().next().and_then(|s| s.0.object_guid()),
                            entry.and_then(|e| ladder.items.template_cached(e)),
                            cat,
                            played_now,
                        )
                    }),
                };
                // `EffectMiscValue` is signed; the reference rejects a negative one before the row lookup.
                let new = u32::try_from(def.effect_misc_value[0])
                    .ok()
                    .filter(|&id| cat.is_some_and(|c| c.0.has_row(id)))
                    .map(|id| NewEnchant {
                        id,
                        binds: crate::items::binds(id, cat),
                    });
                match item_bind_verdict(def, &item, new, confirmed) {
                    ItemBind::Refuse(reason) => {
                        debug!("ui_action: cast {spell_id} refused at the item bind ({reason:#x})");
                        ladder.refuse_targeted(
                            spell_id,
                            commit,
                            None,
                            crate::frames::action::CastFail::local(spell_id, reason),
                        );
                    }
                    ItemBind::ConfirmBind => {
                        debug!(
                            "ui_action: item bind confirm for {spell_id} on item {item_guid:#x}"
                        );
                        parked.0 = Some(item_guid);
                        ui.fire("BIND_ENCHANT", vec![]);
                    }
                    ItemBind::ConfirmEndRefund => {
                        debug!(
                            "ui_action: end-refund confirm for {spell_id} on item {item_guid:#x}"
                        );
                        parked.0 = Some(item_guid);
                        ui.fire("END_REFUND", vec![benilla_ui::script::ScriptValue::Int(1)]);
                    }
                    ItemBind::ConfirmEndBoundTradeable => {
                        debug!(
                            "ui_action: end-bound-tradeable confirm for {spell_id} on {item_guid:#x}"
                        );
                        parked.0 = Some(item_guid);
                        ui.fire(
                            "END_BOUND_TRADEABLE",
                            vec![benilla_ui::script::ScriptValue::Str("itemenchant".into())],
                        );
                    }
                    ItemBind::ConfirmReplace { existing, new } => {
                        // Old name first, then new: "Do you want to replace %s with %s?".
                        let name = |id: u32| {
                            cat.and_then(|c| c.0.name(id))
                                .unwrap_or_default()
                                .to_string()
                        };
                        debug!(
                            "ui_action: replace-enchant confirm {existing} -> {new} on {item_guid:#x}"
                        );
                        parked.0 = Some(item_guid);
                        ui.fire(
                            "REPLACE_ENCHANT",
                            vec![
                                benilla_ui::script::ScriptValue::Str(name(existing)),
                                benilla_ui::script::ScriptValue::Str(name(new)),
                            ],
                        );
                    }
                    ItemBind::Bind => {
                        debug!("ui_action: item pick — cast {spell_id} at item {item_guid:#x}");
                        ladder.commit_targeted(
                            spell_id,
                            commit,
                            crate::spell::cast_send::TargetedBind::Item(item_guid),
                        );
                    }
                }
            }
            PickLeg::Outright(item_guid) => {
                let held = ladder.ground.pending_for(TargetingWants::Item);
                let Some((spell_id, commit)) = held else {
                    break 'leg;
                };
                debug!(
                    "ui_action: replace-enchant accepted — cast {spell_id} at item {item_guid:#x}"
                );
                ladder.commit_targeted(
                    spell_id,
                    commit,
                    crate::spell::cast_send::TargetedBind::Item(item_guid),
                );
            }
        }
    }
    // The leg's cast-bar edges, fired at its step (`0x80b556`).
    ladder.press.defer(&mut ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_bind_gate_mirrors_0x495d60() {
        use benilla_formats::SpellDisplay;
        fn item_target_refusal(
            def: &SpellDisplay,
            class: u32,
            subclass: u32,
            inventory_type: u32,
        ) -> Option<u8> {
            let item = ClickedItem {
                class,
                subclass,
                inventory_type,
                ..Default::default()
            };
            match item_bind_verdict(def, &item, None, false) {
                ItemBind::Refuse(code) => Some(code),
                ItemBind::Bind => None,
                other => panic!("no enchant row resolved — {other:?} is unreachable"),
            }
        }
        // Item classes/subclasses/inventory types, 1.12 values.
        const CLASS_WEAPON: u32 = 2;
        const CLASS_ARMOR: u32 = 4;
        const SUB_DAGGER: u32 = 15;
        const SUB_SHIELD: u32 = 6;
        const INVTYPE_WRIST: u32 = 9;
        const INVTYPE_CHEST: u32 = 5;
        const ENCHANT: u32 = benilla_formats::SPELL_EFFECT_ENCHANT_ITEM;

        // Enchant Bracer - Minor Health (7418): armor, any subclass, WRIST only.
        let bracer = SpellDisplay {
            effects: [ENCHANT, 0, 0],
            equipped_item_class: CLASS_ARMOR as i32,
            equipped_item_subclass_mask: 0x1f,
            equipped_item_inventory_type_mask: 1 << INVTYPE_WRIST,
            ..Default::default()
        };
        assert_eq!(
            item_target_refusal(&bracer, CLASS_ARMOR, 1, INVTYPE_WRIST),
            None,
            "a bracer takes the bracer enchant"
        );
        assert_eq!(
            item_target_refusal(&bracer, CLASS_ARMOR, 1, INVTYPE_CHEST),
            Some(crate::spell::cast_target::ERR_INVALID_TARGET),
            "the inventory-type leg refuses a chestpiece"
        );
        assert_eq!(
            item_target_refusal(&bracer, CLASS_WEAPON, 1, INVTYPE_WRIST),
            Some(crate::spell::cast_target::ERR_INVALID_TARGET),
            "the class leg refuses a weapon"
        );

        // Instant Poison (8679): weapon class, a subclass mask, NO inventory-type requirement.
        let poison = SpellDisplay {
            effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, 0, 0],
            equipped_item_class: CLASS_WEAPON as i32,
            equipped_item_subclass_mask: 0x2a5f3,
            equipped_item_inventory_type_mask: 0,
            ..Default::default()
        };
        // Its real mask carries dagger (15), so a rogue's own weapon passes the subclass leg.
        assert_eq!(
            item_target_refusal(&poison, CLASS_WEAPON, SUB_DAGGER, 13),
            None
        );
        assert_eq!(
            item_target_refusal(&poison, CLASS_WEAPON, 1, 13),
            None,
            "and two-handed axe (1) is in it too — poisons are broad, the class leg is the fence"
        );
        assert_eq!(
            item_target_refusal(&poison, CLASS_ARMOR, SUB_SHIELD, 14),
            Some(crate::spell::cast_target::ERR_INVALID_TARGET),
            "a shield is armor — the class leg alone stops it"
        );

        // Disenchant (13262) has no enchant effect: anything binds and the server judges.
        let disenchant = SpellDisplay {
            effects: [99, 0, 0],
            equipped_item_class: -1,
            ..Default::default()
        };
        assert_eq!(
            item_target_refusal(&disenchant, CLASS_ARMOR, 1, INVTYPE_CHEST),
            None
        );
        assert_eq!(
            item_target_refusal(&disenchant, CLASS_WEAPON, SUB_DAGGER, 13),
            None
        );

        // A subclass past the mask's 32 bits is refused, not wrapped.
        assert_eq!(
            item_target_refusal(&poison, CLASS_WEAPON, 40, 13),
            Some(crate::spell::cast_target::ERR_INVALID_TARGET)
        );
    }

    /// The equip gate, then the bind confirm, then the replace confirm; the bind popup's Yes can
    /// raise the replace popup because only the bind confirm reads the confirmed flag.
    #[test]
    fn the_two_confirms_chain_in_the_references_order() {
        use benilla_formats::SpellDisplay;
        const ENCHANT: u32 = benilla_formats::SPELL_EFFECT_ENCHANT_ITEM;
        const TEMP: u32 = benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY;
        const INVTYPE_WEAPON: u32 = 13;

        // A permanent weapon enchant whose row binds the item (`Flags & 1`).
        let perm = SpellDisplay {
            effects: [ENCHANT, 0, 0],
            effect_misc_value: [1900, 0, 0],
            ..Default::default()
        };
        let binder = Some(NewEnchant {
            id: 1900,
            binds: true,
        });
        let plain = Some(NewEnchant {
            id: 1900,
            binds: false,
        });
        let bare = ClickedItem {
            inventory_type: INVTYPE_WEAPON,
            ..Default::default()
        };

        // 1. The bind confirm, and each of its four legs turned off in turn.
        assert_eq!(
            item_bind_verdict(&perm, &bare, binder, false),
            ItemBind::ConfirmBind
        );
        assert_eq!(
            item_bind_verdict(&perm, &bare, plain, false),
            ItemBind::Bind,
            "a row without the flag never asks"
        );
        assert_eq!(
            item_bind_verdict(&perm, &bare, None, false),
            ItemBind::Bind,
            "an EffectMiscValue naming no row never asks"
        );
        assert_eq!(
            item_bind_verdict(
                &perm,
                &ClickedItem {
                    already_bound: true,
                    ..bare
                },
                binder,
                false
            ),
            ItemBind::Bind,
            "the reference says it is already bound"
        );
        assert_eq!(
            item_bind_verdict(
                &perm,
                &ClickedItem {
                    inventory_type: 0,
                    ..bare
                },
                binder,
                false
            ),
            ItemBind::Bind,
            "a non-equippable item — a lockbox, a reagent — is never asked"
        );

        // 2. The bind popup's Yes re-enters confirmed and reaches the replace question.
        let enchanted = ClickedItem {
            existing_enchant: [Some(2564), None],
            ..bare
        };
        assert_eq!(
            item_bind_verdict(&perm, &enchanted, binder, false),
            ItemBind::ConfirmBind,
            "the bind question comes first"
        );
        assert_eq!(
            item_bind_verdict(&perm, &enchanted, binder, true),
            ItemBind::ConfirmReplace {
                existing: 2564,
                new: 1900
            },
            "and its Yes lands on the replace question — the reference's two-popup chain"
        );

        // 3. The slot fork, the one place effects 53 and 54 differ: PERM for 53, TEMP for 54.
        let temp_spell = SpellDisplay {
            effects: [TEMP, 0, 0],
            effect_misc_value: [1900, 0, 0],
            ..Default::default()
        };
        assert_eq!(
            item_bind_verdict(&temp_spell, &enchanted, plain, false),
            ItemBind::Bind,
            "a poison over a permanently-enchanted weapon replaces nothing — different slot"
        );
        let poisoned = ClickedItem {
            existing_enchant: [None, Some(2564)],
            ..bare
        };
        assert_eq!(
            item_bind_verdict(&temp_spell, &poisoned, plain, false),
            ItemBind::ConfirmReplace {
                existing: 2564,
                new: 1900
            },
            "but over an already-poisoned one it does"
        );
        assert_eq!(
            item_bind_verdict(&perm, &poisoned, plain, false),
            ItemBind::Bind,
            "and the mirror: a permanent enchant ignores the temp slot"
        );

        // 4. The equip gate runs first: a refusal beats both confirms.
        let bracer_only = SpellDisplay {
            effects: [ENCHANT, 0, 0],
            effect_misc_value: [1900, 0, 0],
            equipped_item_class: 4,
            equipped_item_subclass_mask: 0x1f,
            equipped_item_inventory_type_mask: 1 << 9,
            ..Default::default()
        };
        assert_eq!(
            item_bind_verdict(&bracer_only, &enchanted, binder, false),
            ItemBind::Refuse(crate::spell::cast_target::ERR_INVALID_TARGET)
        );
    }

    /// `EffectMiscValueB` names the vellum's subclass (`0x52117d`-`0x5211b2`).
    #[test]
    fn an_enchant_takes_the_vellum_its_effect_names() {
        use benilla_formats::SpellDisplay;
        // The shapes of 7418 (a bracer enchant) and a weapon enchant.
        let armor = SpellDisplay {
            effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM, 0, 0],
            effect_misc_value_b: [14, 0, 0],
            equipped_item_class: 4,
            equipped_item_subclass_mask: 0x1f,
            equipped_item_inventory_type_mask: 1 << 9,
            ..Default::default()
        };
        let weapon = SpellDisplay {
            effects: armor.effects,
            effect_misc_value_b: [15, 0, 0],
            equipped_item_class: 2,
            equipped_item_subclass_mask: 0xa5f3,
            ..Default::default()
        };
        let verdict = |def: &SpellDisplay, class, subclass| {
            let item = ClickedItem {
                class,
                subclass,
                ..Default::default()
            };
            item_bind_verdict(def, &item, None, false)
        };
        let refused = ItemBind::Refuse(crate::spell::cast_target::ERR_INVALID_TARGET);
        assert_eq!(verdict(&armor, 7, 14), ItemBind::Bind, "Armor Vellum");
        assert_eq!(verdict(&weapon, 7, 15), ItemBind::Bind, "Weapon Vellum");
        assert_eq!(verdict(&armor, 7, 15), refused, "the other kind");
        assert_eq!(verdict(&weapon, 7, 14), refused, "the other kind");
        // An unrelated trade good (cloth).
        assert_eq!(verdict(&armor, 7, 5), refused);
        assert_eq!(verdict(&weapon, 7, 5), refused);
        // The subclass alone is not a vellum: the class is tested too (`0x5211ae`).
        assert_eq!(verdict(&armor, 0, 14), refused);
    }

    #[test]
    fn the_shipped_bracer_enchant_takes_the_shipped_armor_vellum() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let spells = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
        let items = benilla_formats::load_item_dbc(&mut chain).expect("Item.dbc");
        // Enchant Bracer - Minor Health.
        let def = spells.get(7418).expect("spell 7418");
        let verdict = |entry: u32| {
            let row = &items[&entry];
            let item = ClickedItem {
                class: row.class.into(),
                subclass: row.subclass.into(),
                inventory_type: row.inventory_type.into(),
                ..Default::default()
            };
            item_bind_verdict(def, &item, None, false)
        };
        // The three Armor Vellums, then the three Weapon Vellums.
        for entry in [37602, 38682, 43145] {
            assert_eq!(verdict(entry), ItemBind::Bind, "item {entry}");
        }
        for entry in [39349, 39350, 43146] {
            assert_eq!(
                verdict(entry),
                ItemBind::Refuse(crate::spell::cast_target::ERR_INVALID_TARGET),
                "item {entry}"
            );
        }
    }
}
