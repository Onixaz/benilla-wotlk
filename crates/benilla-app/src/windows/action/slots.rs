//! The bar's slot signal, `ACTIONBAR_SLOT_CHANGED`, fired where 12340 fires it, each slot's usable
//! bytes recomputed first (`0x5aa390`): a write, which also sends the slot (`0x5aae80`,
//! `0x5aaa90`); the table's put, which signals the whole bar with 0 (`0x6d885b`, `0x6e8046`); and
//! the per-slot updates that only signal: an item's (`0x5aa5c0`), the weapon faces' (`0x5aa4e0`,
//! `0x5aa550`), an aura's (`0x5aab10`) and a companion's (`0x5aac00`). The verbs read each slot
//! at the call, its count included (`0x5a8a60`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::messages::{ACTION_KIND_ITEM, ACTION_KIND_MACRO, ACTION_KIND_SPELL};
use benilla_ui::script::ScriptValue;

use crate::items::Items;
use crate::net::Objects;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{NetCommands, ObjectStore};

use super::usable_cache::{self, Pass};
use super::{ActionSlots, PlayerActions, Spells};

/// An item action's icon when its template has not answered or its display id has no
/// `ItemDisplayInfo` row: the literal the reference's icon resolver falls back to.
pub(crate) const MISSING_ITEM_ICON: &str = "Interface\\Icons\\INV_Misc_QuestionMark";

/// `ITEM_SPELLTRIGGER_LEARN_SPELL_ID`: the block a used-up item's slot turns into (`0x5aa6f3`).
const TRIGGER_LEARN: u32 = 6;

/// `SPELL_EFFECT_SUMMON`, the companion test's effect (`0x5aac6a`).
const EFFECT_SUMMON: u32 = 28;

/// `slot`'s signal, 1-based, or 0 for the whole bar.
fn signal(world: &mut World, action: u32) {
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
        ui.fire(
            "ACTIONBAR_SLOT_CHANGED",
            vec![ScriptValue::Int(i64::from(action))],
        );
    }
}

/// One slot changed (`0x5aa390` with the event): its usable bytes, then its signal.
pub(crate) fn slot_changed(world: &mut World, slot: u8) {
    usable_cache::step(Pass::Slot(slot))(world);
    signal(world, u32::from(slot) + 1);
}

/// A table put's slot set without its signal (`0x5aae80` with its ask flag): an item asks its record,
/// a miss linking the bar's callback once (`0x5aaee6`-`0x5aaf0f`), then its usable bytes alone
/// (`0x5aa390` silent).
pub(crate) fn slot_set_silently(world: &mut World, slot: u8) {
    ask_item_record(world, slot);
    usable_cache::step(Pass::Slot(slot))(world);
}

/// The slot's item record, asked; on a miss the bar's update waits on it ([`record_landed`]).
fn ask_item_record(world: &mut World, slot: u8) {
    let item = world
        .get_resource::<ActionSlots>()
        .and_then(|a| a.buttons.get(&slot))
        .filter(|b| b.kind == ACTION_KIND_ITEM)
        .map(|b| b.action);
    let Some(item) = item else {
        return;
    };
    let missing = match (
        world.get_resource::<Items>(),
        world.get_resource::<NetCommands>(),
    ) {
        (Some(items), Some(commands)) => {
            items.template(item, 0, commands).is_none() && !items.template_answered_unknown(item)
        }
        _ => false,
    };
    if let (true, Some(mut waits)) = (
        missing,
        world.get_non_send_resource_mut::<crate::items::RecordWaits>(),
    ) {
        waits.wait(item, crate::items::RecordWait::ActionBar, true);
    }
}

/// The whole bar's signal, 0, after a table's silent put.
pub(crate) fn bar_changed(world: &mut World) {
    signal(world, 0);
}

/// [`slot_changed`] in a handler's turn.
pub(crate) fn changed_in_turn(ui: &mut UiEvents, slot: u8) {
    ui.world(move |world| slot_changed(world, slot));
}

/// A slot's spell as the resolvers read it (`0x5a8c30`): a spell word's, a macro's bound spell's,
/// and an item's or a macro's bound item's by `item_spell` (`0x5a89b0`); a pet slot has none here.
fn slot_spell(
    button: &benilla_protocol::messages::ActionButton,
    bound: Option<&crate::windows::macros::MacroBoundSpells>,
    item_spell: impl Fn(u32) -> u32,
) -> Option<u32> {
    use benilla_ui::frames::macros::run::BoundSpell;
    let spell = match button.kind {
        ACTION_KIND_SPELL => button.action,
        ACTION_KIND_ITEM => item_spell(button.action),
        ACTION_KIND_MACRO => match bound?.0.get(&button.action)? {
            BoundSpell::Spell(s) | BoundSpell::PetSpell(s) => *s,
            BoundSpell::Item(i) => item_spell(*i),
            _ => return None,
        },
        _ => return None,
    };
    (spell != 0).then_some(spell)
}

/// What an item slot's spell reads ([`crate::windows::items::item_use::EntryUse`]).
#[derive(SystemParam)]
struct ItemSpells<'w, 's> {
    me: Query<'w, 's, &'static ObjectStore, With<benilla_session::net::SelfPlayer>>,
    objects: Objects<'w, 's>,
    items: Option<Res<'w, Items>>,
    enchants: Option<Res<'w, crate::items::Enchants>>,
}

impl ItemSpells<'_, '_> {
    /// `item`'s use spell, 0 for none; its template is read with no ask (`0x706b90`).
    fn of(&self, item: u32) -> u32 {
        let Some(items) = self.items.as_deref() else {
            return 0;
        };
        crate::windows::items::item_use::EntryUse::of(
            self.me.iter().next().map(|s| &s.0),
            &self.objects,
            items,
            self.enchants.as_deref(),
            item,
            items.template_cached(item),
        )
        .spell()
    }
}

/// A slot's spell as the power cost's totem branch reads it (`0x5a8c30`): 0 for none, -1 for an unresolved macro.
pub(crate) fn cost_slot_spell(
    slot: u8,
    actions: &ActionSlots,
    bound: Option<&crate::windows::macros::MacroBoundSpells>,
    items: Option<&Items>,
    pet_bar: Option<&crate::windows::pet::PetBar>,
) -> i32 {
    use crate::windows::action::ACTION_KIND_PET;
    use benilla_ui::frames::macros::run::BoundSpell;
    let Some(button) = actions.buttons.get(&slot) else {
        return 0;
    };
    let use_spell = |item: u32| -> i32 {
        items
            .and_then(|i| i.template_cached(item))
            .and_then(|t| t.use_spell)
            .map_or(0, |u| u.spell_id as i32)
    };
    match button.kind {
        ACTION_KIND_SPELL => button.action as i32,
        ACTION_KIND_MACRO => match bound.and_then(|b| b.0.get(&button.action)) {
            Some(BoundSpell::Spell(id) | BoundSpell::PetSpell(id)) => *id as i32,
            Some(BoundSpell::Item(item)) => use_spell(*item),
            Some(BoundSpell::None) | None => 0,
            Some(BoundSpell::Unresolved) => -1,
        },
        ACTION_KIND_ITEM => use_spell(button.action),
        k if k == ACTION_KIND_PET => {
            let Some(bar) = pet_bar.filter(|b| b.spells.pet_guid != 0) else {
                return 0;
            };
            let Some(entry) = bar.spells.bar.get(button.action as usize).copied() else {
                return 0;
            };
            if entry.is_empty() || !entry.is_spell() {
                0
            } else {
                entry.action() as i32
            }
        }
        _ => 0,
    }
}

/// The bar's spell removal (`0x5aab90`, called from the unlearn routine `0x6e7367`): walks all 144
/// slots; for each slot whose resolved spell (`0x5a8c30`) is `spell_id`, re-finds a macro slot's
/// spell (`0x5650c0`, `0x5aabdc`) and clears the slot (`0x5aaa90`), sending `CMSG_SET_ACTION_BUTTON`
/// with 0 and firing `ACTIONBAR_SLOT_CHANGED`. A locked bar (`0x5aaac2`) leaves every slot alone.
pub(crate) fn remove_spell(world: &mut World, spell_id: u32) {
    // Each slot is read as the walk reaches it (`0x5aaba5`), after an earlier slot's macro moved.
    for slot in 0u8..144 {
        let item = world.get_resource::<ActionSlots>().and_then(|bar| {
            let bound = world.get_resource::<crate::windows::macros::MacroBoundSpells>();
            slot_item(bar.buttons.get(&slot)?, bound)
        });
        let item_spell = item.map_or(0, |item| {
            world
                .run_system_cached_with(|In(item): In<u32>, items: ItemSpells| items.of(item), item)
                .unwrap_or(0)
        });
        let macro_id = {
            let Some(bar) = world.get_resource::<ActionSlots>() else {
                return;
            };
            let Some(button) = bar.buttons.get(&slot) else {
                continue;
            };
            let bound = world.get_resource::<crate::windows::macros::MacroBoundSpells>();
            if slot_spell(button, bound, |_| item_spell) != Some(spell_id) {
                continue;
            }
            (button.kind == ACTION_KIND_MACRO).then_some(button.action)
        };
        if let Some(index) = macro_id {
            crate::windows::macros::find_one(world, index);
        }
        let cleared = world.resource_scope(|world, mut bar: Mut<ActionSlots>| {
            world
                .get_resource::<NetCommands>()
                .is_some_and(|net| bar.write_slot(slot, 0, net))
        });
        if cleared {
            slot_changed(world, slot);
        }
    }
}

/// A slot's item as the resolvers read it (`0x5a8070`): an item word's, or a macro's bound item.
fn slot_item(
    button: &benilla_protocol::messages::ActionButton,
    bound: Option<&crate::windows::macros::MacroBoundSpells>,
) -> Option<u32> {
    use benilla_ui::frames::macros::run::BoundSpell;
    match button.kind {
        ACTION_KIND_ITEM => Some(button.action),
        ACTION_KIND_MACRO => match bound?.0.get(&button.action)? {
            BoundSpell::Item(i) => Some(*i),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `d` takes `item` as a reagent (`0x7fd5f0`, from the item update at `0x5aa7e9` and
/// `0x5aa8af`), its count above 0 signed.
fn uses_reagent(d: &benilla_formats::SpellDisplay, item: u32) -> bool {
    use benilla_ui::frames::items::reagent_count_taken;
    d.reagents
        .iter()
        .any(|&(id, n)| id == item && reagent_count_taken(n))
}

/// Whether `d` takes any reagent (`0x5a8b61`-`0x5a8b7d`, `0x5aa7c0`-`0x5aa7da`): an entry other
/// than 0, `-2` included, with a count above 0 signed.
fn has_reagents(d: &benilla_formats::SpellDisplay) -> bool {
    use benilla_ui::frames::items::reagent_count_taken;
    d.reagents
        .iter()
        .any(|&(id, n)| id != 0 && reagent_count_taken(n))
}

/// A spell's reagent uses (`0x801770` -> `0x7ffa30`): [`benilla_ui::frames::items::reagent_casts`].
pub(crate) fn reagent_uses(d: &benilla_formats::SpellDisplay, carried: impl Fn(u32) -> u32) -> u32 {
    benilla_ui::frames::items::reagent_casts(&d.reagents, carried)
}

/// The base charges and use spell the bar reads for an unstackable item `item` (`0x5a8a60`,
/// `0x5aa73f`-`0x5aa78a`): a worn copy's ([`crate::windows::items::worn_use_copy`], `0x5a86b0`) through
/// its use enchant (`0x706f40`, `0x707c60`), else the template's first on-use block's (`0x706bf0`,
/// `0x706b90`).
fn base_charges_and_spell(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    template: &benilla_protocol::ItemInfo,
    item: u32,
) -> (i32, u32) {
    match crate::windows::items::worn_use_copy(&store.0, objects, items, enchants, item) {
        Some(f) => (
            crate::items::object_base_charges(f, Some(template), enchants),
            crate::items::object_use_spell(f, Some(template), enchants),
        ),
        None => (
            crate::items::template_use_charges(template),
            template.use_spell.map_or(0, |u| u.spell_id),
        ),
    }
}

/// What an item slot's count reads (`0x5a8a60`), the count the bar keeps per slot for
/// `IsUsableAction` and `GetActionCount` (`0x5aa686`, read at `0x5a9eb4` and `0x5a7d43`):
///
/// 1. the copies held under mask `0x80`, which becomes `0x2c7`: worn gear, bags, backpack, keyring
///    and currency tokens, broken copies too (`0x5a8a9a`); none reads 0;
/// 2. with no template cached (looked up with no callback, `0x5a8ad0`) or a stack size above 1
///    (`0x5a8add`), that count;
/// 3. the base charges: a worn copy's ([`crate::windows::items::worn_use_copy`], `0x5a86b0`) through
///    its use enchant ([`crate::items::object_base_charges`], `0x706f40`), else the template's
///    first on-use block's (`0x706bf0`); below 0, the charges left on the copies held
///    ([`crate::windows::items::charges_held`], `0x754d50`);
/// 4. else the use spell, the worn copy's ([`crate::items::object_use_spell`], `0x707c60`) or the
///    template's (`0x706b90`): a row with a reagent reads its reagent uses (`0x7ffa30`, mask 0);
///    no row, or none, the count.
pub(crate) fn item_count(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    enchants: Option<&crate::items::Enchants>,
    spells: Option<&Spells>,
    item: u32,
) -> u32 {
    use benilla_ui::frames::items::{count_of, InventoryScope};
    let count = count_of(&store.0, objects, item, InventoryScope::HELD_ANY_STATE);
    if count == 0 {
        return 0;
    }
    let Some(template) = items.template_cached(item) else {
        return count;
    };
    if template.stackable > 1 {
        return count;
    }
    let (charges, spell) = base_charges_and_spell(store, objects, items, enchants, template, item);
    if charges < 0 {
        return crate::windows::items::charges_held(&store.0, objects, items, enchants, item);
    }
    let Some(d) = spells.and_then(|s| s.catalog.get(spell)) else {
        return count;
    };
    if !has_reagents(d) {
        return count;
    }
    reagent_uses(d, |id| {
        count_of(&store.0, objects, id, InventoryScope::DEFAULT)
    })
}

/// The slots one item's update touches (`0x5aa5c0`), and the used-up slots that turn into the
/// spell the item taught, both by 0-based slot.
#[derive(Default)]
struct ItemTouch {
    signal: Vec<u8>,
    learn: Vec<(u8, u32)>,
}

fn item_touch(
    In(item): In<u32>,
    actions: Option<Res<ActionSlots>>,
    book: Option<Res<PlayerActions>>,
    bound: Option<Res<crate::windows::macros::MacroBoundSpells>>,
    spells: Option<Res<Spells>>,
    items: Option<Res<Items>>,
    commands: Option<Res<NetCommands>>,
    enchants: Option<Res<crate::items::Enchants>>,
    me: Query<&ObjectStore, With<benilla_session::net::SelfPlayer>>,
    objects: Objects,
) -> ItemTouch {
    let mut out = ItemTouch::default();
    let (Some(actions), Some(items), Some(commands)) =
        (actions.as_deref(), items.as_deref(), commands.as_deref())
    else {
        return out;
    };
    let bound = bound.as_deref();
    let spells = spells.as_deref();
    let catalog = |id: u32| spells.and_then(|s| s.catalog.get(id));
    let count = me.iter().next().map_or(0, |store| {
        item_count(store, &objects, items, enchants.as_deref(), spells, item)
    });
    let mut slots: Vec<_> = actions.buttons.values().collect();
    slots.sort_by_key(|b| b.slot);
    for button in slots {
        let Some(held) = slot_item(button, bound) else {
            // A spell slot, through its macro too, that takes the item as a reagent.
            if slot_spell(button, bound, |_| 0)
                .and_then(catalog)
                .is_some_and(|d| uses_reagent(d, item))
            {
                out.signal.push(button.slot);
            }
            continue;
        };
        let Some(template) = items.template(held, 0, commands) else {
            // Its own item signals with or without its record (`0x5aa5c0`).
            if held == item {
                out.signal.push(button.slot);
            }
            continue;
        };
        if held == item {
            // Used up: the slot turns into the spell the item taught, once known (`0x5aa6c8`).
            let learned = (count == 0)
                .then(|| {
                    template
                        .spells
                        .iter()
                        .find(|s| s.trigger == TRIGGER_LEARN)
                        .map(|s| s.spell_id)
                })
                .flatten()
                .filter(|&s| s != 0 && book.as_ref().is_some_and(|b| b.spells.contains(&s)));
            match learned {
                Some(spell) => out.learn.push((button.slot, spell)),
                None => out.signal.push(button.slot),
            }
            continue;
        }
        // Another unstackable item whose use spell takes this item as a reagent (`0x5aa73f`-
        // `0x5aa7f3`): its base charges and use spell as its count reads them, a worn copy's use
        // enchant's first.
        if template.stackable > 1 {
            continue;
        }
        let Some(store) = me.iter().next() else {
            continue;
        };
        let (charges, spell) =
            base_charges_and_spell(store, &objects, items, enchants.as_deref(), template, held);
        if charges >= 0 && catalog(spell).is_some_and(|d| has_reagents(d) && uses_reagent(d, item))
        {
            out.signal.push(button.slot);
        }
    }
    out
}

/// One item's update (`0x5aa5c0`), its entry `item`: each slot it touches signals in slot order;
/// a used-up item's slot that taught a known spell becomes that spell, sent (`0x5aa6c8`).
pub(crate) fn update_item(world: &mut World, item: u32) {
    if item == 0 {
        return;
    }
    crate::windows::macros::find_unresolved_on_bar(world);
    let touch = world
        .run_system_cached_with(item_touch, item)
        .unwrap_or_default();
    // In slot order, as the walk goes: a learned spell's write or a signal.
    let mut steps: Vec<(u8, Option<u32>)> = touch
        .learn
        .into_iter()
        .map(|(slot, spell)| (slot, Some(spell)))
        .chain(touch.signal.into_iter().map(|slot| (slot, None)))
        .collect();
    steps.sort_by_key(|&(slot, _)| slot);
    for (slot, learned) in steps {
        match learned {
            Some(spell) => write(world, slot, u32::from(ACTION_KIND_SPELL) << 24 | spell),
            None => slot_changed(world, slot),
        }
    }
}

/// The bar's record callback (`0x5aadb0`), which a table put's slot set links on its item's record
/// (`0x5aaf0f`): a landed record of an item the bar holds runs that item's update.
pub(crate) fn record_landed(world: &mut World, item: u32) {
    let bound = world.get_resource::<crate::windows::macros::MacroBoundSpells>();
    let on_bar = world.get_resource::<ActionSlots>().is_some_and(|a| {
        a.buttons
            .values()
            .any(|b| slot_item(b, bound) == Some(item))
    });
    if on_bar {
        update_item(world, item);
    }
}

/// The slot write in a handler's turn (`0x5aae80` with the send and the signal): stored, sent, then
/// [`slot_changed`]; a locked bar refuses it whole.
pub(crate) fn write(world: &mut World, slot: u8, packed: u32) {
    let written = world
        .run_system_cached_with(
            |In((slot, packed)): In<(u8, u32)>,
             mut actions: ResMut<ActionSlots>,
             net: Res<NetCommands>| actions.write_slot(slot, packed, &net),
            (slot, packed),
        )
        .unwrap_or(false);
    if written {
        slot_changed(world, slot);
    }
}

/// The slots whose spell is the melee auto-attack (`0x5aa4e0`) or, with `ranged`, the ranged one
/// (`0x5aa550`): their faces follow the weapon, so each signals.
fn weapon_slots(
    In(ranged): In<bool>,
    actions: Option<Res<ActionSlots>>,
    bound: Option<Res<crate::windows::macros::MacroBoundSpells>>,
    spells: Option<Res<Spells>>,
    items: ItemSpells,
) -> Vec<u8> {
    let (Some(actions), Some(spells)) = (actions.as_deref(), spells.as_deref()) else {
        return Vec::new();
    };
    let bound = bound.as_deref();
    let mut out: Vec<u8> = actions
        .buttons
        .values()
        .filter(|b| {
            slot_spell(b, bound, |i| items.of(i))
                .and_then(|s| spells.catalog.get(s))
                .is_some_and(|d| {
                    if ranged {
                        // `Attributes & 0x2` and `AttributesExB & 0x20` (`0x5a9760`).
                        d.ranged_icon_substitution()
                    } else {
                        // `Effect[0]` the auto-attack (`0x5a96d0`).
                        d.is_melee_auto_attack()
                    }
                })
        })
        .map(|b| b.slot)
        .collect();
    out.sort_unstable();
    out
}

/// The melee faces' update (`0x5aa4e0`), or with `ranged` the ranged one's (`0x5aa550`).
pub(crate) fn update_weapon_faces(world: &mut World, ranged: bool) {
    let slots = world
        .run_system_cached_with(weapon_slots, ranged)
        .unwrap_or_default();
    for slot in slots {
        slot_changed(world, slot);
    }
}

/// An aura of ours came or went (`0x5aab10`): each slot whose spell, an item's or a macro's too,
/// is the aura's signals, its `ActiveIconID` face following the aura.
pub(crate) fn aura_changed(world: &mut World, spell: u32) {
    if spell == 0 {
        return;
    }
    let slots = world
        .run_system_cached_with(
            |In(spell): In<u32>,
             actions: Option<Res<ActionSlots>>,
             bound: Option<Res<crate::windows::macros::MacroBoundSpells>>,
             items: ItemSpells| {
                let Some(actions) = actions.as_deref() else {
                    return Vec::new();
                };
                let bound = bound.as_deref();
                let mut out: Vec<u8> = actions
                    .buttons
                    .values()
                    .filter(|b| slot_spell(b, bound, |i| items.of(i)) == Some(spell))
                    .map(|b| b.slot)
                    .collect();
                out.sort_unstable();
                out
            },
            spell,
        )
        .unwrap_or_default();
    for slot in slots {
        slot_changed(world, slot);
    }
}

/// Our companion came or went (`0x5aac00`), its creature entry `critter`: each slot whose spell
/// summons that creature, its first effect's second misc value a `SummonProperties.dbc` row,
/// signals once.
pub(crate) fn critter_changed(world: &mut World, critter: u32) {
    if critter == 0 {
        return;
    }
    let slots = world
        .run_system_cached_with(
            |In(critter): In<u32>,
             actions: Option<Res<ActionSlots>>,
             bound: Option<Res<crate::windows::macros::MacroBoundSpells>>,
             spells: Option<Res<Spells>>,
             summons: Option<Res<crate::spell::SummonSlots>>,
             items: ItemSpells| {
                let (Some(actions), Some(spells), Some(summons)) =
                    (actions.as_deref(), spells.as_deref(), summons.as_deref())
                else {
                    return Vec::new();
                };
                let bound = bound.as_deref();
                let mut out: Vec<u8> = actions
                    .buttons
                    .values()
                    .filter(|b| {
                        slot_spell(b, bound, |i| items.of(i))
                            .and_then(|s| spells.catalog.get(s))
                            .is_some_and(|d| {
                                let row = u32::try_from(d.effect_misc_value_b[0]).ok();
                                row.and_then(|r| summons.0.slot(r)).is_some()
                                    && (0..3).any(|i| {
                                        d.effects[i] == EFFECT_SUMMON
                                            && d.effect_misc_value[i] == critter as i32
                                    })
                            })
                    })
                    .map(|b| b.slot)
                    .collect();
                out.sort_unstable();
                out
            },
            critter,
        )
        .unwrap_or_default();
    for slot in slots {
        slot_changed(world, slot);
    }
}

/// A spell slot's icon, by the reference's resolver in order (`0x5a97f0`): the auto-attack faces
/// ([`super::weapon_icon::auto_attack_icon`]), then `ActiveIconID` while `active`, the active test
/// on the player (`0x5a995c`, [`super::toggle::is_active_spell`]), and that id is nonzero
/// (`0x5a9968`), else the spell's icon. The spellbook's `GetSpellTexture` never serves `ActiveIconID`.
#[allow(clippy::too_many_arguments)] // the resolver's reads, each at the call
pub(crate) fn spell_icon(
    d: &benilla_formats::SpellDisplay,
    active: bool,
    spells: &Spells,
    store: Option<&ObjectStore>,
    objects: &Objects,
    items: &Items,
    icons: Option<&crate::units::entities::ItemDisplays>,
    commands: &NetCommands,
) -> Option<String> {
    super::weapon_icon::auto_attack_icon(d, store, &spells.forms, objects, items, icons, commands)
        .or_else(|| super::toggle::shown_icon(d, active))
}

#[cfg(test)]
mod remove_spell_tests {
    use super::*;
    use benilla_protocol::messages::ActionButton;

    /// `0x5aab90`: removing a spell clears every spell slot and macro slot bound to it, sends
    /// `CMSG_SET_ACTION_BUTTON` with 0 for each, and fires `ACTIONBAR_SLOT_CHANGED` for each; a
    /// locked bar (`0x5aaac2`) leaves every slot alone.
    #[test]
    fn remove_spell_clears_spell_and_macro_slots_and_respects_lock() {
        const MORTAL_STRIKE: u32 = 12294;
        const HEROIC_STRIKE: u32 = 78;
        let setup = |locked: bool| {
            let mut world = World::new();
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            world.insert_resource(UiEvents::default());
            let mut bar = ActionSlots {
                locked,
                ..Default::default()
            };
            bar.buttons.insert(
                0,
                ActionButton {
                    slot: 0,
                    action: MORTAL_STRIKE,
                    kind: ACTION_KIND_SPELL,
                },
            );
            bar.buttons.insert(
                4,
                ActionButton {
                    slot: 4,
                    action: MORTAL_STRIKE,
                    kind: ACTION_KIND_SPELL,
                },
            );
            bar.buttons.insert(
                7,
                ActionButton {
                    slot: 7,
                    action: 1,
                    kind: ACTION_KIND_MACRO,
                },
            );
            bar.buttons.insert(
                9,
                ActionButton {
                    slot: 9,
                    action: HEROIC_STRIKE,
                    kind: ACTION_KIND_SPELL,
                },
            );
            world.insert_resource(bar);
            let mut bound = crate::windows::macros::MacroBoundSpells::default();
            bound.0.insert(
                1,
                benilla_ui::frames::macros::run::BoundSpell::Spell(MORTAL_STRIKE),
            );
            world.insert_resource(bound);
            (world, rx)
        };

        // Unlocked: all three matching slots clear, send 0, and signal; unrelated slot stays.
        let (mut world, rx) = setup(false);
        remove_spell(&mut world, MORTAL_STRIKE);
        let bar = world.resource::<ActionSlots>();
        assert!(!bar.buttons.contains_key(&0));
        assert!(!bar.buttons.contains_key(&4));
        assert!(!bar.buttons.contains_key(&7));
        assert_eq!(bar.buttons.get(&9).map(|b| b.action), Some(HEROIC_STRIKE));
        let sent: Vec<(u8, u32)> = rx
            .try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::SetActionButton { button, packed } => {
                    Some((button, packed))
                }
                _ => None,
            })
            .collect();
        assert_eq!(sent, vec![(0, 0), (4, 0), (7, 0)]);

        // Locked: nothing clears and nothing is sent.
        let (mut world, rx) = setup(true);
        remove_spell(&mut world, MORTAL_STRIKE);
        let bar = world.resource::<ActionSlots>();
        assert_eq!(bar.buttons.len(), 4);
        assert!(rx.try_iter().next().is_none());
    }
}
