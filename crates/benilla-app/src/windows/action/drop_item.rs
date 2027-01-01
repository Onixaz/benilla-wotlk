//! `DropItemOnUnit` (`0x51bdd0`) and the world left click on a unit with a held item or coins
//! (`0x5274f0`): on a player, auto-equipping on self (`0x51be9f` -> `0x6dfc40`), adding the held
//! item to an open trade with the partner (`0x586b50`), or initiating a trade with the cursor
//! latch set (`0x703cf0`); on the pet, feeding with the learned Feed Pet spell (`0x80dcf0`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_ui::script::{CursorPayload, EQUIPMENT_BAG};
use benilla_world::interact::WorldClick;

use crate::spell::{CastCommit, TargetedBind};
use crate::target::WorldDropClick;
use crate::windows::action::show_in_turn;
use benilla_ui::frames::action::errors::UiError;

/// The feed validator's three gates (`0x80dcf0`), in order: is this a pet I can feed? The food is
/// not checked here; the server judges the diet (`SPELL_FAILED_WRONG_PET_FOOD`).
fn feedable_pet(
    pet: &benilla_protocol::ObjectFields,
    self_guid: u64,
    feed_pet_known: bool,
) -> bool {
    // 1: `UNIT_FIELD_PETNUMBER` is set (`0x80dd17`), whatever made the pet.
    pet.unit_pet_number() != 0
        // 2: the Feed Pet latch (`0x80dd24`): an imp passes 1 and 3, but only hunters learn it.
        && feed_pet_known
        // 3: `UNIT_FIELD_CREATEDBY` is my guid (`0x80dd4a`, `0x80dd51`).
        && pet.unit_created_by() == Some(self_guid)
}

/// Whether `store` has the unit type mask (`0x8`, `0x51be5e`); absent `FIELD_OBJECT_TYPE` in
/// minimal fixtures defaults to true.
fn is_unit_store(store: &benilla_session::net::ObjectStore) -> bool {
    let mask = store.0.type_mask();
    mask == 0 || mask & 0x8 != 0
}

/// Whether `store` has the player type mask (`0x10`, `0x51be6a`, `0x52754e`); absent
/// `FIELD_OBJECT_TYPE` falls back to the guid's player tag.
fn is_player_store(store: &benilla_session::net::ObjectStore, guid: u64) -> bool {
    let mask = store.0.type_mask();
    if mask != 0 {
        mask & 0x10 != 0
    } else {
        benilla_protocol::guid::is_player(guid)
    }
}

/// The world's entry into unit drops (`0x5274f0`): a held item or coins left-clicked on a
/// player's or pet's model, its own press.
pub(crate) fn drop_item_on_unit(world: &mut World) {
    if let Some(target_guid) = world.run_system_cached(clicked_unit).ok().flatten() {
        crate::ui_host::script_calls::press_step(world, world_click_unit_leg, target_guid);
    }
}

/// `DropItemOnUnit(token)` inside its call (`0x51bdd0`): player auto-equip/trade and pet feed as
/// its own press, whose edges, packets and clear fire before the verb returns.
pub(crate) fn drop_on_unit(world: &mut World, token: String) {
    crate::ui_host::script_calls::press_step(world, drop_unit_leg, token);
}

/// The world entry: a click whose press-time pick names a unit.
fn clicked_unit(
    press: Res<crate::target::PressPick>,
    mut clicks: MessageReader<benilla_world::interact::WorldClick>,
) -> Option<u64> {
    (clicks.read().count() > 0)
        .then_some(press.hovered.guid)
        .flatten()
}

/// Item facts and cooperation sources shared by `DropItemOnUnit` (`0x51bdd0`) and the world click
/// (`0x5274f0`).
#[derive(SystemParam)]
struct TradeDropCtx<'w> {
    trade: Option<Res<'w, crate::windows::trade::TradeSession>>,
    factions: Option<Res<'w, crate::target::ring::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    items: Option<Res<'w, crate::items::Items>>,
    enchants: Option<Res<'w, crate::items::Enchants>>,
    spells: Option<Res<'w, super::Spells>>,
}

impl TradeDropCtx<'_> {
    fn cooperates(
        &self,
        target: &benilla_session::net::ObjectStore,
        own: &benilla_session::net::ObjectStore,
    ) -> bool {
        let (no_rep, no_group) = Default::default();
        crate::target::ring::cooperates_with_player(
            self.factions.as_deref(),
            self.reputations.as_deref().unwrap_or(&no_rep),
            self.group.as_deref().unwrap_or(&no_group),
            Some(target),
            Some(own),
            true,
        )
    }

    fn item_facts(
        &self,
        item_guid: u64,
        self_guid: u64,
        index: &benilla_session::net::GuidIndex,
        stores: &Query<&benilla_session::net::ObjectStore>,
    ) -> benilla_ui::script::TradeItemFacts {
        let fields = index
            .0
            .get(&item_guid)
            .and_then(|&e| stores.get(e).ok())
            .map(|s| &s.0);
        let held = |guid: u64| {
            index
                .0
                .get(&guid)
                .and_then(|&e| stores.get(e).ok())
                .is_some()
        };
        let template = fields
            .and_then(|f| f.object_entry())
            .zip(self.items.as_deref())
            .and_then(|(entry, items)| items.template_cached(entry));
        fields.map_or_else(Default::default, |f| {
            crate::windows::trade::item_facts(
                f,
                template,
                Some(self_guid),
                self.enchants.as_deref(),
                self.spells.as_deref(),
                &held,
            )
        })
    }
}

/// `DropItemOnUnit(token)` (`0x51bdd0`): held item on self auto-equips (`0x51be9f` -> `0x6dfc40`),
/// on a cooperating trade partner adds to the offer (`0x51beed` -> `0x586b50`), on a cooperating
/// player with no partner initiates with the cursor flag (`0x51beff` -> `0x703cf0`), and on our
/// pet runs Feed Pet (`0x51bf26` -> `0x80dcf0`).
#[allow(clippy::too_many_arguments)]
fn drop_unit_leg(
    In(token): In<String>,
    script: NonSend<benilla_ui::script::UiScript>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    self_q: Query<
        (
            &benilla_session::net::Guid,
            &benilla_session::net::ObjectStore,
        ),
        With<benilla_session::net::SelfPlayer>,
    >,
    stores: Query<&benilla_session::net::ObjectStore>,
    index: Res<benilla_session::net::GuidIndex>,
    pet_bar: Option<Res<crate::windows::pet::PetBar>>,
    learned: Res<super::LearnedAbilities>,
    tokens: crate::windows::unit::UnitTokens,
    selection: Option<Res<crate::target::Selection>>,
    ctx: TradeDropCtx,
    mut ladder: crate::spell::CastLadder,
) {
    let Some((self_guid, self_store)) = self_q.iter().next() else {
        return;
    };
    // Mode 1: the cursor must hold an item whose object exists (`0x51bdfe`-`0x51be33`).
    let Some(CursorPayload::Item(held)) = script.cursor_payload() else {
        debug!("DropItemOnUnit — the cursor holds no item");
        return;
    };
    let slot0 = u8::try_from(held.slot.saturating_sub(1)).unwrap_or(0);
    let Some(item_guid) =
        crate::windows::items::slot_guid(&self_store.0, held.bag, slot0, &ladder.objects)
    else {
        debug!(
            "DropItemOnUnit — bag {} slot {} holds no item; payload kept",
            held.bag, held.slot
        );
        return;
    };
    let none = crate::target::Selection::default();
    let Some((target_entity, target_guid)) = tokens.resolve(
        &token,
        selection.as_deref().unwrap_or(&none),
        crate::windows::unit::VmUnits::of(&script),
    ) else {
        return;
    };
    let Ok(target_store) = stores.get(target_entity) else {
        return;
    };
    // The resolved object must be a unit (`0x51be5e`, type mask `0x8`).
    if !is_unit_store(target_store) {
        return;
    }
    // Player leg (`0x51be6a`-`0x51bf07`).
    if is_player_store(target_store, target_guid) {
        if target_guid == self_guid.0 {
            ui.world(|world| {
                crate::ui_host::script::safe_world::lend(world, |s| {
                    s.auto_equip_cursor_item();
                });
            });
        } else if ctx.cooperates(target_store, self_store) {
            let partner = ctx.trade.as_deref().and_then(|t| t.partner());
            if partner == Some(target_guid) {
                let bound = ctx
                    .item_facts(item_guid, self_guid.0, &index, &stores)
                    .bound;
                ui.world(move |world| {
                    crate::ui_host::script::safe_world::lend(world, |s| {
                        s.add_cursor_item_to_trade(bound);
                    });
                });
            } else if partner.is_none() {
                ui.world(move |world| {
                    crate::windows::trade::send_initiate_trade(world, target_guid, true);
                });
            }
        }
    }
    // Pet leg (`0x51bf0f`-`0x51bf36`).
    let pet_guid = pet_bar.as_ref().map_or(0, |b| b.spells.pet_guid);
    if pet_guid != 0 && target_guid == pet_guid {
        try_feed_pet(
            target_store,
            self_guid.0,
            item_guid,
            &learned,
            &mut ladder,
            &mut ui,
        );
    }
}

/// World left click on a unit (`0x5274f0`): player trade legs (`0x527548`-`0x5276e4`) followed by
/// the pet feed leg (`0x5276e4`-`0x527749`).
#[allow(clippy::too_many_arguments)]
fn world_click_unit_leg(
    In(target_guid): In<u64>,
    script: NonSend<benilla_ui::script::UiScript>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    self_q: Query<
        (
            &benilla_session::net::Guid,
            &benilla_session::net::ObjectStore,
        ),
        With<benilla_session::net::SelfPlayer>,
    >,
    stores: Query<&benilla_session::net::ObjectStore>,
    index: Res<benilla_session::net::GuidIndex>,
    pet_bar: Option<Res<crate::windows::pet::PetBar>>,
    learned: Res<super::LearnedAbilities>,
    ctx: TradeDropCtx,
    mut ladder: crate::spell::CastLadder,
) {
    let Some((self_guid, self_store)) = self_q.iter().next() else {
        return;
    };
    let Some(target_store) = index.0.get(&target_guid).and_then(|&e| stores.get(e).ok()) else {
        return;
    };
    let held_item = match script.cursor_payload() {
        Some(CursorPayload::Item(held)) => {
            let slot0 = u8::try_from(held.slot.saturating_sub(1)).unwrap_or(0);
            crate::windows::items::slot_guid(&self_store.0, held.bag, slot0, &ladder.objects)
                .map(|guid| (held, guid))
        }
        _ => None,
    };
    let held_money = script.cursor_money();
    let targeting = ladder.ground.active();

    // Player trade leg (`0x527548`-`0x5276e4`): item or coins held, not spell-targeting.
    if is_player_store(target_store, target_guid)
        && (held_item.is_some() || held_money != 0)
        && !targeting
    {
        let mut bag_refused = false;
        let mut bound = false;
        if let Some((ref held, item_guid)) = held_item {
            let facts = ctx.item_facts(item_guid, self_guid.0, &index, &stores);
            bound = facts.bound;
            if let Some(bag_count) = facts.bag_items {
                if bag_count != 0 {
                    show_in_turn(&mut ui, "ui_trade", UiError::key("ERR_TRADE_BAG"));
                    bag_refused = true;
                } else if held.bag == EQUIPMENT_BAG && (20..=23).contains(&held.slot) {
                    show_in_turn(&mut ui, "ui_trade", UiError::key("ERR_TRADE_EQUIPPED_BAG"));
                    bag_refused = true;
                }
            }
        }
        if !bag_refused {
            if self_store.0.is_dead_or_ghost() {
                show_in_turn(&mut ui, "ui_trade", UiError::key("ERR_PLAYER_DEAD"));
            } else if !ctx.cooperates(target_store, self_store) {
                show_in_turn(
                    &mut ui,
                    "ui_trade",
                    UiError::key("ERR_PLAYER_WRONG_FACTION"),
                );
            } else {
                let partner = ctx.trade.as_deref().and_then(|t| t.partner());
                if partner == Some(target_guid) {
                    ui.world(move |world| {
                        crate::ui_host::script::safe_world::lend(world, |s| {
                            s.add_cursor_item_to_trade(bound);
                        });
                    });
                } else if partner.is_some() {
                    show_in_turn(&mut ui, "ui_trade", UiError::key("ERR_ALREADY_TRADING"));
                } else {
                    ui.world(move |world| {
                        crate::windows::trade::send_initiate_trade(world, target_guid, true);
                    });
                }
            }
        }
    }

    // Pet feed leg (`0x5276e4`-`0x527749`).
    let pet_guid = pet_bar.as_ref().map_or(0, |b| b.spells.pet_guid);
    if pet_guid != 0 && target_guid == pet_guid {
        if let Some((_, item_guid)) = held_item {
            try_feed_pet(
                target_store,
                self_guid.0,
                item_guid,
                &learned,
                &mut ladder,
                &mut ui,
            );
        }
    }
}

/// Shared Feed Pet validator and send (`0x80dcf0`).
fn try_feed_pet(
    pet_store: &benilla_session::net::ObjectStore,
    self_guid: u64,
    item_guid: u64,
    learned: &super::LearnedAbilities,
    ladder: &mut crate::spell::CastLadder,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    let Some(spell_id) = learned.feed_pet else {
        debug!("DropItemOnUnit — Feed Pet not learned (gate 2); payload kept");
        return;
    };
    if !feedable_pet(&pet_store.0, self_guid, true) {
        debug!("DropItemOnUnit(\"pet\") — not a numbered pet of mine; refused, payload kept");
        return;
    }
    debug!("DropItemOnUnit(\"pet\") — Feed Pet {spell_id} at item {item_guid:#x}");
    ladder.commit_targeted(spell_id, CastCommit::Spell, TargetedBind::Item(item_guid));
    // The send's cast-bar edges, fired at its step (`0x80b556`).
    ladder.press.defer(ui);
    // `ClearCursor(1,1)`, on success only, after the send's events.
    ui.world(|world| {
        crate::ui_host::script::safe_world::lend(world, |s| s.clear_cursor_payload());
    });
}

/// The left click's payload legs on the press pick, at the settled click (`0x4f7880`).
pub(crate) fn drop_on_world_click(world: &mut World) {
    let pick = world.run_system_cached(settled_click).ok().flatten();
    if let Some(pick) = pick {
        crate::ui_host::script::safe_world::lend(world, |s| s.world_drop_click(pick));
    }
}

/// The press pick of a settled click, unless a pending location cast takes the terrain click first (`0x52737a` -> `0x80c340`, the item's leg at `0x52738e`).
fn settled_click(
    press: Res<crate::target::PressPick>,
    ground: Option<Res<crate::spell::SpellTargeting>>,
    mut clicks: MessageReader<WorldClick>,
    mut drops: MessageReader<WorldDropClick>,
) -> Option<benilla_ui::script::WorldPick> {
    let clicked = clicks.read().count() + drops.read().count() > 0;
    let taken = ground
        .as_deref()
        .is_some_and(|g| crate::spell::targeting::location_cast_takes(g, &press.occlusion));
    (clicked && !taken).then(|| press.world_pick())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The feed validator's three gates (`0x80dd17`, `0x80dd24`, `0x80dd4a`), each failed alone;
    /// the pet's `UNIT_CREATED_BY_SPELL` is not one of them.
    #[test]
    fn the_feed_gates_are_the_pet_number_the_latch_and_ownership() {
        use benilla_protocol::messages::ObjectFields;
        const ME: u64 = 0xDEAD_BEEF;
        let pet = |pet_number: Option<u32>, created_by: Option<u64>| {
            let mut pairs: Vec<(u16, u32)> = Vec::new();
            if let Some(n) = pet_number {
                pairs.push((benilla_protocol::field::FIELD_UNIT_PETNUMBER, n));
            }
            if let Some(g) = created_by {
                pairs.push((benilla_protocol::field::FIELD_UNIT_CREATEDBY, g as u32));
                pairs.push((
                    benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1,
                    (g >> 32) as u32,
                ));
            }
            ObjectFields::from_pairs(&pairs)
        };
        let mine = pet(Some(883), Some(ME));
        assert!(
            mine.unit_created_by_spell().is_none(),
            "a pet no spell created, as one a server command made"
        );
        assert!(feedable_pet(&mine, ME, true), "my own numbered pet feeds");

        // 1: no pet number, though it names me (a guardian).
        assert!(!feedable_pet(&pet(None, Some(ME)), ME, true));
        // 2: a warlock's imp passes both field gates, but its owner never learns Feed Pet.
        assert!(!feedable_pet(&mine, ME, false));
        // 3: someone else's pet.
        assert!(!feedable_pet(&pet(Some(883), Some(1)), ME, true));
    }

    /// Minimal headless world for player drop tests: self, a cooperating ally, an enemy player,
    /// bag items (unbound, bound, non-empty bag, equipped empty bag), and a VM capturing errors.
    struct DropHarness {
        app: App,
        rx: crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    }

    const ME: u64 = 0x10;
    const ALLY: u64 = 0x20;
    const OTHER: u64 = 0x30;
    const ENEMY: u64 = 0x40;
    const UNBOUND_GUID: u64 = 0x4000_0000_0000_0101;
    const BOUND_GUID: u64 = 0x4000_0000_0000_0102;
    const FULL_BAG_GUID: u64 = 0x4000_0000_0000_0103;
    const INNER_GUID: u64 = 0x4000_0000_0000_0104;
    const WORN_BAG_GUID: u64 = 0x4000_0000_0000_0105;

    impl DropHarness {
        fn new() -> Self {
            use benilla_protocol::field::*;
            use benilla_protocol::ObjectFields;
            use benilla_ui::script::{ContainerSlot, ContainerState};
            use std::collections::HashMap;

            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let (tx, rx) = crossbeam_channel::unbounded();
            app.insert_resource(benilla_session::net::NetCommands(tx));
            let factions = benilla_formats::FactionCatalog::from_rows(
                HashMap::from([
                    (
                        1,
                        benilla_formats::FactionTemplate {
                            faction: 1,
                            group_mask: 2,
                            friend_group_mask: 2,
                            enemy_group_mask: 4,
                            enemies: [0; 4],
                            friends: [0; 4],
                        },
                    ),
                    (
                        2,
                        benilla_formats::FactionTemplate {
                            faction: 2,
                            group_mask: 4,
                            friend_group_mask: 4,
                            enemy_group_mask: 2,
                            enemies: [0; 4],
                            friends: [0; 4],
                        },
                    ),
                ]),
                HashMap::new(),
            );
            app.insert_resource(crate::target::ring::Factions::from_catalog(factions));

            let world = app.world_mut();
            let mut pairs = vec![
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_PLAYER_FIELD_COINAGE, 500),
                (FIELD_PLAYER_PACK_SLOT_1, UNBOUND_GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 1, (UNBOUND_GUID >> 32) as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 2, BOUND_GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 3, (BOUND_GUID >> 32) as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 4, FULL_BAG_GUID as u32),
                (FIELD_PLAYER_PACK_SLOT_1 + 5, (FULL_BAG_GUID >> 32) as u32),
                // Equipment bag slot 19 (1-based slot 20).
                (FIELD_PLAYER_INV_SLOT_HEAD + 19 * 2, WORN_BAG_GUID as u32),
                (
                    FIELD_PLAYER_INV_SLOT_HEAD + 19 * 2 + 1,
                    (WORN_BAG_GUID >> 32) as u32,
                ),
            ];
            let me = world
                .spawn((
                    benilla_session::net::SelfPlayer,
                    benilla_session::net::Guid(ME),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&pairs)),
                ))
                .id();
            pairs.clear();
            let ally = world
                .spawn((
                    benilla_session::net::Guid(ALLY),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_UNIT_HEALTH, 100),
                        (FIELD_UNIT_FACTIONTEMPLATE, 1),
                    ])),
                ))
                .id();
            let other = world
                .spawn((
                    benilla_session::net::Guid(OTHER),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_UNIT_HEALTH, 100),
                        (FIELD_UNIT_FACTIONTEMPLATE, 1),
                    ])),
                ))
                .id();
            let enemy = world
                .spawn((
                    benilla_session::net::Guid(ENEMY),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_UNIT_HEALTH, 100),
                        (FIELD_UNIT_FACTIONTEMPLATE, 2),
                    ])),
                ))
                .id();
            let unbound = world
                .spawn((
                    benilla_session::net::Guid(UNBOUND_GUID),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x3),
                        (FIELD_OBJECT_ENTRY, 5001),
                        (FIELD_ITEM_FLAGS, 0),
                    ])),
                ))
                .id();
            let bound = world
                .spawn((
                    benilla_session::net::Guid(BOUND_GUID),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x3),
                        (FIELD_OBJECT_ENTRY, 5002),
                        (FIELD_ITEM_FLAGS, 1),
                    ])),
                ))
                .id();
            let inner = world
                .spawn((
                    benilla_session::net::Guid(INNER_GUID),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[(
                        FIELD_OBJECT_TYPE,
                        0x3,
                    )])),
                ))
                .id();
            let full_bag = world
                .spawn((
                    benilla_session::net::Guid(FULL_BAG_GUID),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x7),
                        (FIELD_OBJECT_ENTRY, 5003),
                        (FIELD_CONTAINER_NUM_SLOTS, 4),
                        (FIELD_CONTAINER_SLOT_1, INNER_GUID as u32),
                        (FIELD_CONTAINER_SLOT_1 + 1, (INNER_GUID >> 32) as u32),
                    ])),
                ))
                .id();
            let worn_bag = world
                .spawn((
                    benilla_session::net::Guid(WORN_BAG_GUID),
                    benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x7),
                        (FIELD_OBJECT_ENTRY, 5004),
                        (FIELD_CONTAINER_NUM_SLOTS, 4),
                    ])),
                ))
                .id();

            world.resource_mut::<benilla_session::net::SelfGuid>().0 = Some(ME);
            {
                let idx = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
                idx.insert(ME, me);
                idx.insert(ALLY, ally);
                idx.insert(OTHER, other);
                idx.insert(ENEMY, enemy);
                idx.insert(UNBOUND_GUID, unbound);
                idx.insert(BOUND_GUID, bound);
                idx.insert(INNER_GUID, inner);
                idx.insert(FULL_BAG_GUID, full_bag);
                idx.insert(WORN_BAG_GUID, worn_bag);
            }
            {
                let mut items = world.resource_mut::<crate::items::Items>();
                items.insert_template(5001, Some(crate::items::test_template("Sword")));
                items.insert_template(5002, Some(crate::items::test_template("Bound Helm")));
                items.insert_template(5003, Some(crate::items::test_template("Full Bag")));
                items.insert_template(5004, Some(crate::items::test_template("Worn Bag")));
            }
            {
                let mut names = world.resource_mut::<crate::units::names::NameCache>();
                names.insert_player(ME, "Me".into(), None);
                names.insert_player(ALLY, "Ally".into(), None);
                names.insert_player(OTHER, "Other".into(), None);
                names.insert_player(ENEMY, "Enemy".into(), None);
            }
            let mut script = benilla_ui::script::UiScript::new().unwrap();
            script.set_container(
                0,
                Some(ContainerState {
                    bag_family: 0,
                    name: Some("Backpack".into()),
                    num_slots: 16,
                    slots: HashMap::from([
                        (
                            1,
                            ContainerSlot {
                                item_id: 5001,
                                count: 1,
                                ..Default::default()
                            },
                        ),
                        (
                            2,
                            ContainerSlot {
                                item_id: 5002,
                                count: 1,
                                ..Default::default()
                            },
                        ),
                        (
                            3,
                            ContainerSlot {
                                item_id: 5003,
                                count: 1,
                                ..Default::default()
                            },
                        ),
                    ]),
                }),
            );
            script.set_container(
                EQUIPMENT_BAG,
                Some(ContainerState {
                    bag_family: 0,
                    name: None,
                    num_slots: 23,
                    slots: HashMap::from([(
                        20,
                        ContainerSlot {
                            item_id: 5004,
                            count: 1,
                            ..Default::default()
                        },
                    )]),
                }),
            );
            script
                .run(
                    r#"ERRS = {}
                       EVENTS = {}
                       ERR_PLAYER_WRONG_FACTION = "WrongFaction"
                       ERR_ALREADY_TRADING = "AlreadyTrading"
                       ERR_PLAYER_DEAD = "Dead"
                       ERR_TRADE_BAG = "TradeBag"
                       ERR_TRADE_EQUIPPED_BAG = "EquippedBag"
                       ERR_INITIATE_TRADE_S = "Requested %s"
                       local f = CreateFrame("Frame")
                       for _, e in ipairs({"UI_ERROR_MESSAGE", "UI_INFO_MESSAGE", "CHAT_MSG_SYSTEM",
                           "TRADE_SHOW", "TRADE_PLAYER_ITEM_CHANGED", "TRADE_POTENTIAL_BIND_ENCHANT",
                           "PLAYER_TRADE_MONEY", "PLAYER_MONEY"}) do
                           f:RegisterEvent(e)
                       end
                       f:SetScript("OnEvent", function(_, e, a1)
                           if e == "UI_ERROR_MESSAGE" or e == "UI_INFO_MESSAGE" or e == "CHAT_MSG_SYSTEM" then
                               ERRS[#ERRS + 1] = a1
                           else
                               EVENTS[#EVENTS + 1] = e .. (a1 ~= nil and (":" .. tostring(a1)) or "")
                           end
                       end)"#,
                )
                .unwrap();
            world.insert_non_send_resource(script);
            Self { app, rx }
        }

        fn select(&mut self, guid: u64) {
            let world = self.app.world_mut();
            let entity = world.resource::<benilla_session::net::GuidIndex>().0[&guid];
            *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
                target: Some(entity),
                guid: Some(guid),
                last: None,
            };
        }

        fn lua(&mut self, code: &str) {
            crate::ui_host::script::safe_world::lend(self.app.world_mut(), |s| s.run(code))
                .unwrap()
                .unwrap();
        }

        fn errs(&mut self) -> Vec<String> {
            self.app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval("local r = ERRS ERRS = {} return r")
                .unwrap()
        }

        fn events(&mut self) -> Vec<String> {
            self.app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval("local r = EVENTS EVENTS = {} return r")
                .unwrap()
        }

        fn sent(&self) -> Vec<benilla_session::net::ClientCommand> {
            self.rx.try_iter().collect()
        }

        fn click_player(&mut self, guid: u64) {
            let world = self.app.world_mut();
            let entity = world.resource::<benilla_session::net::GuidIndex>().0[&guid];
            let mut pick = crate::target::PressPick::default();
            pick.hovered.target = Some(entity);
            pick.hovered.guid = Some(guid);
            world.insert_resource(pick);
            world
                .resource_mut::<Messages<WorldClick>>()
                .write(WorldClick);
            drop_item_on_unit(world);
        }

        fn advance_time(&mut self, ms: u64) {
            self.app
                .world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(std::time::Duration::from_millis(ms));
        }

        fn open_window(&mut self) {
            let world = self.app.world_mut();
            let use_cursor = {
                let mut trade = world.resource_mut::<crate::windows::trade::TradeSession>();
                assert!(trade.open_window(1));
                trade.opens_with_cursor()
            };
            let partner = world
                .resource::<crate::windows::trade::TradeSession>()
                .partner()
                .unwrap();
            crate::ui_host::script::safe_world::lend(world, |s| {
                s.open_trade_partner(partner, use_cursor);
            });
        }
    }

    /// `DropItemOnUnit` (`0x51bdd0`) player legs: self auto-equips, partner takes unbound into
    /// slot 1 (duplicate refused) and bound into slot 7, no partner initiates with cursor latch
    /// so `OPEN_WINDOW` offers the item automatically, and non-cooperating or another partner is
    /// a silent no-op.
    #[test]
    fn drop_item_on_unit_player_legs_equip_add_and_initiate() {
        let mut h = DropHarness::new();

        // 1. Self ("player") -> auto-equips held bag item inside the call (`0x51be9f` -> `0x6dfc40`).
        h.lua(r#"PickupContainerItem(0, 1) DropItemOnUnit("player") HELD = CursorHasItem()"#);
        assert!(
            !h.app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval::<bool>("return HELD")
                .unwrap(),
            "cursor cleared inside the call"
        );
        assert!(
            h.sent()
                .iter()
                .any(|c| matches!(c, benilla_session::net::ClientCommand::AutoEquipItem { .. })),
            "CMSG_AUTOEQUIP_ITEM sent inside the call"
        );
        // Unlock bag 0 slot 1 for subsequent legs.
        crate::windows::items::watch::unlock_item(h.app.world_mut(), UNBOUND_GUID);

        // 2. Non-cooperating player -> silent no-op, cursor kept.
        h.select(ENEMY);
        h.lua(r#"PickupContainerItem(0, 1) DropItemOnUnit("target")"#);
        assert!(h.sent().is_empty());
        assert!(h.errs().is_empty());
        assert!(h
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_item()
            .is_some());
        h.lua("ClearCursor()");

        // 3. Cooperating player with no partner -> initiates with cursor latch, and OPEN_WINDOW
        // folds the held item straight into slot 1 without a second click.
        let _ = crate::windows::action::take_lines_in_turn();
        h.select(ALLY);
        h.lua(r#"PickupContainerItem(0, 1) DropItemOnUnit("target")"#);
        assert!(h.sent().iter().any(
            |c| matches!(c, benilla_session::net::ClientCommand::InitiateTrade { target } if *target == ALLY)
        ));
        assert_eq!(
            crate::windows::action::take_lines_in_turn(),
            [UiError::s("ERR_INITIATE_TRADE_S", "Ally")]
        );
        assert!(h
            .app
            .world()
            .resource::<crate::windows::trade::TradeSession>()
            .opens_with_cursor());
        // Pending request refuses a second initiate with ERR_ALREADY_TRADING (`0x703cf3`).
        h.lua(r#"DropItemOnUnit("target")"#);
        assert_eq!(h.errs(), ["AlreadyTrading"]);
        assert!(h.sent().is_empty());

        // OPEN_WINDOW arrives -> held unbound item goes to slot 1 automatically.
        h.open_window();
        assert!(
            h.sent().iter().any(|c| matches!(
                c,
                benilla_session::net::ClientCommand::SetTradeItem { trade_slot: 0, .. }
            )),
            "item offered into slot 1 at OPEN_WINDOW"
        );
        assert!(h
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_item()
            .is_none());

        // 4. Open trade with ALLY: dropping another partner OTHER is silent in DropItemOnUnit.
        h.select(OTHER);
        h.lua(r#"PickupContainerItem(0, 2) DropItemOnUnit("target")"#);
        assert!(h.sent().is_empty());
        assert!(h.errs().is_empty());
        assert!(h
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_item()
            .is_some());

        // 5. Open trade with ALLY: dropping bound item (slot 2) on ALLY goes to slot 7 (`0x586b50`).
        h.select(ALLY);
        h.lua(r#"DropItemOnUnit("target")"#);
        assert!(h.sent().iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::SetTradeItem { trade_slot: 6, .. }
        )));
        let evs = h.events();
        assert!(evs
            .iter()
            .any(|e| e == "TRADE_POTENTIAL_BIND_ENCHANT:false"));
        assert!(evs.iter().any(|e| e == "TRADE_PLAYER_ITEM_CHANGED:7"));
        assert!(h
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_item()
            .is_none());
    }

    /// World left click on a player (`0x5274f0`): bag refusals, dead refusal, wrong faction
    /// (`0x10d`), another partner (`0xd3`), same partner add (`0x586b50`), and initiate with held
    /// coins folded into the offer at `OPEN_WINDOW`.
    #[test]
    fn world_click_on_player_runs_trade_legs_and_folds_coins() {
        let mut h = DropHarness::new();

        // 1. Non-empty bag -> ERR_TRADE_BAG (`0x2f`).
        h.lua("PickupContainerItem(0, 3)");
        h.click_player(ALLY);
        assert_eq!(h.errs(), ["TradeBag"]);
        assert!(h.sent().is_empty());
        h.lua("ClearCursor()");

        // 2. Equipped bag -> ERR_TRADE_EQUIPPED_BAG (`0x10`).
        h.lua("PickupInventoryItem(20)");
        h.click_player(ALLY);
        assert_eq!(h.errs(), ["EquippedBag"]);
        assert!(h.sent().is_empty());
        h.lua("ClearCursor()");

        // 3. Dead active player -> ERR_PLAYER_DEAD (`0x87`).
        h.lua("PickupContainerItem(0, 1)");
        {
            let world = h.app.world_mut();
            let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
            world
                .get_mut::<benilla_session::net::ObjectStore>(me)
                .unwrap()
                .0
                .merge(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_HEALTH,
                    0,
                )]));
        }
        h.click_player(ALLY);
        assert_eq!(h.errs(), ["Dead"]);
        assert!(h.sent().is_empty());
        {
            let world = h.app.world_mut();
            let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
            world
                .get_mut::<benilla_session::net::ObjectStore>(me)
                .unwrap()
                .0
                .merge(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_HEALTH,
                    100,
                )]));
        }

        // 4. Non-cooperating player -> ERR_PLAYER_WRONG_FACTION (`0x10d`).
        h.click_player(ENEMY);
        assert_eq!(h.errs(), ["WrongFaction"]);
        assert!(h.sent().is_empty());

        // 5. Cooperating player with coins held -> initiates with cursor flag, OPEN_WINDOW offers coins.
        let _ = crate::windows::action::take_lines_in_turn();
        h.lua("ClearCursor() PickupPlayerMoney(125)");
        h.click_player(ALLY);
        assert!(h.sent().iter().any(
            |c| matches!(c, benilla_session::net::ClientCommand::InitiateTrade { target } if *target == ALLY)
        ));
        assert_eq!(
            crate::windows::action::take_lines_in_turn(),
            [UiError::s("ERR_INITIATE_TRADE_S", "Ally")]
        );
        h.open_window();
        assert!(
            h.sent().iter().any(|c| matches!(
                c,
                benilla_session::net::ClientCommand::SetTradeGold { copper: 125 }
            )),
            "held coins folded into the new trade offer"
        );
        let evs = h.events();
        assert!(evs.iter().any(|e| e == "PLAYER_TRADE_MONEY"));
        assert!(evs.iter().any(|e| e == "TRADE_SHOW"));

        // 5. Open trade with ALLY: world-clicking another player shows ERR_ALREADY_TRADING (`0xd3`).
        h.lua("PickupContainerItem(0, 1)");
        h.click_player(OTHER);
        assert_eq!(h.errs(), ["AlreadyTrading"]);
        assert!(h.sent().is_empty());

        // 6. World-clicking the partner adds the unbound item to slot 1 (`0x586b50`).
        h.click_player(ALLY);
        assert!(h.sent().iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::SetTradeItem { trade_slot: 0, .. }
        )));
        assert!(h
            .app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_item()
            .is_none());

        // 7. Rate limit (`0x703d14`-`0x703d3d`): clearing session and re-initiating within 1s is
        // suppressed silently; advancing 1s lets the next initiate through.
        h.app
            .world_mut()
            .resource_mut::<crate::windows::trade::TradeSession>()
            .clear_session();
        h.lua("PickupContainerItem(0, 2)");
        h.click_player(ALLY);
        assert!(h.sent().is_empty(), "suppressed within 1 second");
        h.advance_time(1000);
        h.click_player(ALLY);
        assert!(h.sent().iter().any(
            |c| matches!(c, benilla_session::net::ClientCommand::InitiateTrade { target } if *target == ALLY)
        ));
    }
}
