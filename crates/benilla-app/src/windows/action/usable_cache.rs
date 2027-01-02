//! The usable caches `IsUsableAction` and `GetShapeshiftFormInfo` read (`0x5a7e60`, `0x53de90`):
//! the bar's usable and no-power bytes per slot, the reactive spells' and the stance bar's, each
//! refreshed only where the reference refreshes it. The full update (`0x53cf10`) walks the bar
//! (`0x5aa470`, `ACTIONBAR_UPDATE_USABLE` on a change), the reactive spells (`SPELL_ACTIVE` combat
//! text on a turn to castable) and the stance bar (`UPDATE_SHAPESHIFT_USABLE` on a change), then
//! signals `SPELL_UPDATE_USABLE`; the power update (`0x53d1b0`), run when the player's or the
//! pet's predicted power moves, re-tests the no-power byte of each usable entry alone.
//!
//! The bar's walk alone runs after every item lock and unlock (`0x51376b`, `0x51379b`), the cursor
//! delete (`0x52244f`) and the equipment manager's sites (`0x5ad8b9`, `0x5ada8a`, `0x5addf7`,
//! `0x5af7be`): a set slot reads the locks of its items and of the slots it fills.

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::messages::{
    ACTION_KIND_EQUIPMENT_SET, ACTION_KIND_ITEM, ACTION_KIND_MACRO, ACTION_KIND_SPELL,
};
use benilla_ui::script::ScriptValue;

use crate::items::Items;
use crate::net::Objects;
use crate::spell::aura_waiver::{
    SPELL_AURA_ABILITY_IGNORE_AURASTATE, SPELL_AURA_MOD_IGNORE_SHAPESHIFT,
};
use crate::spell::{usable, Cooldowns};
use crate::windows::battlefield::INSTANCE_TYPE_ARENA;
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

use super::{PlayerActions, Spells};

/// `UNIT_FLAG_TAXI_FLIGHT`, which passes a set slot past the control test (`0x5aa03d`).
const UNIT_FLAG_TAXI_FLIGHT: u32 = 0x10_0000;

/// The bar's slots, the length of its usable cache.
pub(crate) const BAR_SLOTS: usize = 144;

/// One cache entry's two bytes: usable by the walk but for power, and short of power.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usable {
    pub(crate) usable: bool,
    pub(crate) no_power: bool,
}

impl Usable {
    /// The walk's `(usable, not_enough_mana)` pair: a power refusal is a usable entry short of
    /// power.
    fn of_walk((usable, oom): (bool, bool)) -> Self {
        Usable {
            usable: usable || oom,
            no_power: oom,
        }
    }

    /// Castable now: usable with the power.
    pub(crate) fn ready(self) -> bool {
        self.usable && !self.no_power
    }

    /// `IsUsableAction`'s pair: `(1, nil)`, `(nil, 1)` or `(nil, nil)`.
    pub(crate) fn pair(self) -> (bool, bool) {
        (self.ready(), self.usable && self.no_power)
    }
}

/// One spell list entry, `{spell, usable, noPower}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpellUsable {
    pub(crate) spell: u32,
    pub(crate) usable: Usable,
}

/// The caches, which only the update sites write.
#[derive(Resource, Clone, Debug, PartialEq)]
pub(crate) struct UsableCaches {
    /// Per bar slot, 0-based: the bar's usable and no-power bytes.
    pub(crate) slots: [Usable; BAR_SLOTS],
    /// The book's reactive spells (`0x54228c`), one per name.
    pub(crate) reactive: Vec<SpellUsable>,
    /// The stance bar (`[0xbe8e2c]`), in bar order.
    pub(crate) stances: Vec<SpellUsable>,
    /// Whether equipment sets can be used (`0x5ad6b0`: no swap out and `equipmentManager` on), as the site running a walk last read it.
    pub(crate) sets_usable: bool,
}

impl UsableCaches {
    /// Whether the stance bar lists a form (`[0xbe8e28]` nonzero).
    pub(crate) fn lists_forms(&self) -> bool {
        !self.stances.is_empty()
    }
}

impl Default for UsableCaches {
    fn default() -> Self {
        UsableCaches {
            slots: [Usable::default(); BAR_SLOTS],
            reactive: Vec::new(),
            stances: Vec::new(),
            sets_usable: false,
        }
    }
}

/// What an update signals, in its order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UsableEvent {
    BarUsable,
    ReactiveActive(String),
    ShapeshiftUsable,
    SpellUsable,
}

impl UsableEvent {
    /// The event and its arguments.
    pub(crate) fn event(&self) -> (&'static str, Vec<ScriptValue>) {
        match self {
            UsableEvent::BarUsable => ("ACTIONBAR_UPDATE_USABLE", vec![]),
            UsableEvent::ReactiveActive(name) => (
                "COMBAT_TEXT_UPDATE",
                vec![
                    ScriptValue::Str("SPELL_ACTIVE".into()),
                    ScriptValue::Str(name.clone()),
                ],
            ),
            UsableEvent::ShapeshiftUsable => ("UPDATE_SHAPESHIFT_USABLE", vec![]),
            UsableEvent::SpellUsable => ("SPELL_UPDATE_USABLE", vec![]),
        }
    }
}

/// `AttributesExB & 0x2`: never on the stance bar; Ghost Wolf carries it.
const ATTR_EX2_STANCE_BAR_EXCLUDE: u32 = 0x2;
/// `AttributesExB & 0x10`: on the stance bar with no `MOD_SHAPESHIFT` effect (the paladin auras).
const ATTR_EX2_STANCE_BAR_FORCE: u32 = 0x10;
/// `AttributesExD & 0x200`: a reactive spell, whose turn to castable floats its name.
const ATTR_EX4_REACTIVE: u32 = 0x200;

/// The registrar's stance admission (`0x542030`): not excluded, and a `MOD_SHAPESHIFT` effect or
/// the force bit.
pub(crate) fn on_stance_bar(d: &benilla_formats::SpellDisplay) -> bool {
    d.attributes_ex2 & ATTR_EX2_STANCE_BAR_EXCLUDE == 0
        && (d.shapeshift_form.is_some() || d.attributes_ex2 & ATTR_EX2_STANCE_BAR_FORCE != 0)
}

/// The stance bar's order: `StanceBarOrder`, a negative one last, then the spell id.
fn stance_order(d: &benilla_formats::SpellDisplay) -> (i64, u32) {
    let order = if d.stance_bar_order < 0 {
        i64::MAX
    } else {
        i64::from(d.stance_bar_order)
    };
    (order, d.id)
}

/// The book's reactive spells (`0x54228c`), one per name, the highest `spellLevel` kept, in
/// learn order.
pub(crate) fn reactive_spells(
    known: &std::collections::BTreeSet<u32>,
    catalog: &benilla_formats::SpellCatalog,
) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for &id in known {
        let Some(d) = catalog
            .get(id)
            .filter(|d| d.attributes_ex4 & ATTR_EX4_REACTIVE != 0)
        else {
            continue;
        };
        match out
            .iter_mut()
            .find(|o| catalog.get(**o).is_some_and(|e| e.name == d.name))
        {
            Some(o) => {
                if catalog
                    .get(*o)
                    .is_some_and(|e| d.spell_level > e.spell_level)
                {
                    *o = id;
                }
            }
            None => out.push(id),
        }
    }
    out
}

/// The world the walks read, as the update sites see it.
#[derive(SystemParam)]
pub(crate) struct UsableInputs<'w, 's> {
    spells: Option<Res<'w, Spells>>,
    actions: Option<Res<'w, PlayerActions>>,
    slots: Option<Res<'w, crate::windows::action::ActionSlots>>,
    bound: Option<Res<'w, crate::windows::macros::MacroBoundSpells>>,
    pet_bar: Option<Res<'w, crate::windows::pet::PetBar>>,
    cooldowns: Option<Res<'w, Cooldowns>>,
    selection: Option<Res<'w, crate::target::Selection>>,
    me: Query<'w, 's, (Entity, &'static ObjectStore), With<SelfPlayer>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    objects: Objects<'w, 's>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    place: Option<Res<'w, crate::game_world::area::PlayerPlace>>,
    /// The item locks a set slot reads (`0x5ad940`, `0x5ae040`).
    pending: Option<Res<'w, crate::items::pending_item_ops::PendingItemOps>>,
    world: UsableWorld<'w>,
    tables: UsableTables<'w>,
}

/// What the walks read beside the player's own state, one parameter: the live view takes it too.
#[derive(SystemParam)]
pub(crate) struct UsableWorld<'w> {
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    /// `Map.dbc`, whose instance type the walk's map legs (`0x80b699`) and `IsUsableItem`'s arena
    /// leg (`0x51c538`) read.
    maps: Option<Res<'w, benilla_assets::MapCatalogRes>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    combo: Option<Res<'w, crate::spell::ComboPoints>>,
    auto: crate::spell::AutoChecks<'w>,
    /// The client-control flag a slot with no spell (`0x5aa063`) and the walk (`0x80b6d6`) read.
    control: Option<Res<'w, benilla_session::net::ControlFlag>>,
    /// The creature cache the target leg's assist check and party test read.
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// `Item.dbc` rows, the ammo search's class and subclass read (`0x707220`, `0x707250`).
    displays: Option<Res<'w, crate::units::entities::ItemDisplays>>,
    /// Our own body's swim status ([`crate::player::Player::swim_status`]), the water legs' read.
    player: Option<Res<'w, crate::player::Player>>,
    /// `SpellItemEnchantment.dbc`, whose use enchants stand in for an item's missing use spell
    /// (`0x707c60`) and its arena reads (`0x706f40`, `0x707e90`).
    enchants: Option<Res<'w, crate::items::Enchants>>,
}

/// The tables beside them, one parameter.
#[derive(SystemParam)]
pub(crate) struct UsableTables<'w> {
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    cvars: Option<Res<'w, crate::host::cvars::Cvars>>,
    runes: Option<Res<'w, crate::windows::rune::Runes>>,
    rune_costs: Option<Res<'w, crate::windows::rune::RuneCosts>>,
    items: Option<Res<'w, Items>>,
    commands: Option<Res<'w, NetCommands>>,
    /// `TotemCategory.dbc`, for the token check's tool leg (`0x80923a`).
    totem_categories: Option<Res<'w, crate::windows::totem::TotemCategories>>,
    /// `ItemSubClass.dbc`, for the ammo leg's subclass flags (`0x809540`).
    sub_classes: Option<Res<'w, crate::windows::items::ItemSubClasses>>,
    /// `SkillLine.dbc` × `SkillLineAbility.dbc`, the power cost's spell-rank hop (`0x6dc330`).
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
}

/// Where a walk's reads come from: the update sites' parameters ([`UsableInputs`]) or the view lent
/// to a verb at its call.
pub(crate) struct Sources<'a, 'w, 's> {
    pub(crate) spells: Option<&'a Spells>,
    pub(crate) actions: Option<&'a PlayerActions>,
    pub(crate) slots: Option<&'a crate::windows::action::ActionSlots>,
    pub(crate) bound: Option<&'a crate::windows::macros::MacroBoundSpells>,
    pub(crate) pet_bar: Option<&'a crate::windows::pet::PetBar>,
    pub(crate) cooldowns: Option<&'a Cooldowns>,
    pub(crate) me: Option<(Entity, &'a ObjectStore)>,
    /// The locked target's guid, 0 for none.
    pub(crate) target_guid: u64,
    pub(crate) stores: &'a Query<'w, 's, &'static ObjectStore>,
    pub(crate) objects: &'a Objects<'w, 's>,
    pub(crate) auras: &'a Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    pub(crate) place: Option<&'a crate::game_world::area::PlayerPlace>,
    pub(crate) pending: Option<&'a crate::items::pending_item_ops::PendingItemOps>,
    pub(crate) world: &'a UsableWorld<'w>,
    pub(crate) factions: Option<&'a crate::target::Factions>,
    pub(crate) reputations: Option<&'a benilla_session::net::Reputations>,
    pub(crate) mods: Option<&'a crate::spell::SpellModifiers>,
    pub(crate) cvars: Option<&'a crate::host::cvars::Cvars>,
    pub(crate) runes: Option<&'a crate::windows::rune::Runes>,
    pub(crate) rune_costs: Option<&'a crate::windows::rune::RuneCosts>,
    pub(crate) items: Option<&'a Items>,
    pub(crate) commands: Option<&'a NetCommands>,
    /// `SkillLine.dbc` × `SkillLineAbility.dbc`, the power cost's spell-rank hop (`0x6dc330`).
    pub(crate) skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
    /// `TotemCategory.dbc`, for the token check's tool leg (`0x80923a`).
    pub(crate) tool_categories: Option<&'a benilla_formats::TotemCategoryCatalog>,
    /// `ItemSubClass.dbc`, for the ammo leg's subclass flags (`0x809540`).
    pub(crate) sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
}

/// One walk's reads, borrowed for its length.
pub(crate) struct Reads<'a, 'w, 's> {
    spells: &'a Spells,
    actions: &'a PlayerActions,
    slots: &'a crate::windows::action::ActionSlots,
    bound: Option<&'a crate::windows::macros::MacroBoundSpells>,
    pet_bar: Option<&'a crate::windows::pet::PetBar>,
    cooldowns: &'a Cooldowns,
    me: Option<(Entity, &'a ObjectStore)>,
    /// The locked target's guid, 0 for none, and its store (`0x80b5d0`).
    target_guid: u64,
    target: Option<(Entity, &'a ObjectStore)>,
    stores: &'a Query<'w, 's, &'static ObjectStore>,
    objects: &'a Objects<'w, 's>,
    auras: &'a Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    factions: Option<&'a crate::target::Factions>,
    reputations: &'a benilla_session::net::Reputations,
    group: Option<&'a crate::windows::party::GroupState>,
    mods: &'a crate::spell::SpellModifiers,
    predicted: usable::Predicted,
    items: &'a Items,
    commands: &'a NetCommands,
    carried: HashMap<u32, u32>,
    tool_categories: Option<&'a benilla_formats::TotemCategoryCatalog>,
    sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
    item_dbc: Option<&'a std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
    carried_tools: Vec<u32>,
    rune_check: Option<usable::RuneCheck<'a>>,
    auto_unshift: bool,
    /// Where the player and the pet stand, as their walks' place legs read it.
    place: (usable::UsablePlace, usable::UsablePlace),
    /// Our own body's swim status, which the player's walk's water legs read (`0x80bbc6`).
    swim_status: bool,
    /// The player's and the pet's combo banks, read for each walk's target (`0x513920`).
    combo: Option<&'a crate::spell::ComboPoints>,
    pending: Option<&'a crate::items::pending_item_ops::PendingItemOps>,
    /// Whether we hold the client's control (`0xbcfb8c`).
    control: bool,
    /// The current map's `Map.dbc` instance type, for the map legs and the item slots' arena leg
    /// (`0x5a9f03`).
    instance_type: Option<u32>,
    /// The current map's difficulty, for the aura-spell legs (`0x802850`).
    difficulty: Option<u32>,
    /// `autoSelfCast`, for the target leg's fallback to the player.
    auto_self_cast: bool,
    names: Option<&'a crate::units::names::NameCache>,
    /// `SkillLine.dbc` × `SkillLineAbility.dbc`, the power cost's spell-rank hop (`0x6dc330`).
    skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
    /// The power cost's live inputs, borrowed once for the walk.
    cost: usable::PowerCostCtx<'a>,
    /// `SpellItemEnchantment.dbc`, for the item slots' use enchants.
    enchants: Option<&'a crate::items::Enchants>,
}

impl UsableWorld<'_> {
    /// Whether the player stands in an arena, `Map.dbc` instance type 4.
    pub(crate) fn in_arena(&self) -> bool {
        self.instance_type() == Some(INSTANCE_TYPE_ARENA)
    }

    /// The current map's `Map.dbc` instance type, `None` without a row.
    fn instance_type(&self) -> Option<u32> {
        let (Some(map), Some(maps)) = (self.map.as_deref(), self.maps.as_deref()) else {
            return None;
        };
        maps.0.instance_type(map.0)
    }
}

impl<'a, 'w, 's> Sources<'a, 'w, 's> {
    /// The reads, `None` without the tables a walk needs.
    pub(crate) fn reads(self) -> Option<Reads<'a, 'w, 's>> {
        let spells = self.spells?;
        let actions = self.actions?;
        let slots = self.slots?;
        let cooldowns = self.cooldowns?;
        let (Some(reputations), Some(mods), Some(items), Some(commands)) =
            (self.reputations, self.mods, self.items, self.commands)
        else {
            return None;
        };
        let me = self.me;
        let target = self
            .objects
            .entity(self.target_guid)
            .and_then(|e| Some((e, self.stores.get(e).ok()?)));
        let carried = me
            .map(|(_, s)| crate::windows::items::carried_counts(&s.0, self.objects))
            .unwrap_or_default();
        let carried_tools = me
            .map(|(_, s)| {
                crate::windows::items::tool_categories(
                    &s.0,
                    self.objects,
                    items,
                    commands,
                    benilla_ui::frames::items::InventoryScope::CARRIED,
                )
            })
            .unwrap_or_default();
        let rune_check =
            self.runes
                .zip(self.rune_costs)
                .zip(me)
                .map(|((runes, costs), (_, store))| usable::RuneCheck {
                    state: &runes.state,
                    costs: &costs.0,
                    player: &store.0,
                });
        let auto_unshift = me.is_some_and(|(_, store)| {
            let form = u32::from(store.0.unit_shapeshift_form());
            let row = spells.forms.get(&form);
            self.world.auto.unshift(store, row.map_or(0, |f| f.flags))
        });
        let map = self.world.map.as_deref().map(|m| m.0);
        let knows_cold_weather_flying = actions.spells.contains(&usable::COLD_WEATHER_FLYING);
        let place = (
            usable::UsablePlace::of(self.place, map, Some(knows_cold_weather_flying)),
            usable::UsablePlace::of(self.place, map, None),
        );
        Some(Reads {
            spells,
            actions,
            slots,
            bound: self.bound,
            pet_bar: self.pet_bar,
            cooldowns,
            me,
            target_guid: self.target_guid,
            target,
            stores: self.stores,
            objects: self.objects,
            auras: self.auras,
            factions: self.factions,
            reputations,
            group: self.world.group.as_deref(),
            mods,
            predicted: usable::Predicted::read(self.cvars),
            items,
            commands,
            carried,
            tool_categories: self.tool_categories,
            sub_classes: self.sub_classes,
            item_dbc: self.world.displays.as_deref().map(|d| &d.item_dbc),
            carried_tools,
            rune_check,
            auto_unshift,
            place,
            swim_status: self.world.player.as_deref().is_some_and(|p| p.swim_status),
            combo: self.world.combo.as_deref(),
            pending: self.pending,
            control: self.world.control.as_deref().is_none_or(|c| c.0),
            instance_type: self.world.instance_type(),
            difficulty: crate::windows::party::spell_difficulty(
                self.world.group.as_deref(),
                self.world.maps.as_deref(),
                self.world.map.as_deref(),
            ),
            auto_self_cast: self.world.auto.self_cast(),
            names: self.world.names.as_deref(),
            skill_lines: self.skill_lines,
            cost: usable::PowerCostCtx {
                player: me.map(|(_, s)| s),
                slots: Some(slots),
                bound: self.bound,
                pet_bar: self.pet_bar,
                catalog: Some(&spells.catalog),
                skill_lines: self.skill_lines,
                items: Some(items),
            },
            enchants: self.world.enchants.as_deref(),
        })
    }
}

impl UsableInputs<'_, '_> {
    /// `f` over the reads, `None` without the tables a walk needs.
    fn with_reads<R>(&self, f: impl FnOnce(&Reads<'_, '_, '_>) -> R) -> Option<R> {
        let actions = self.actions.as_deref()?;
        let slots = self.slots.as_deref()?;
        let cooldowns = self.cooldowns.as_deref()?;
        let pet_bar = self.pet_bar.as_deref();
        let bound = self.bound.as_deref();
        let place = self.place.as_deref();
        let pending = self.pending.as_deref();
        let t = &self.tables;
        let reads = Sources {
            spells: self.spells.as_deref(),
            actions: Some(actions),
            slots: Some(slots),
            bound,
            pet_bar,
            cooldowns: Some(cooldowns),
            me: self.me.iter().next(),
            target_guid: self.selection.as_deref().and_then(|s| s.guid).unwrap_or(0),
            stores: &self.stores,
            objects: &self.objects,
            auras: &self.auras,
            place,
            pending,
            world: &self.world,
            factions: t.factions.as_deref(),
            reputations: t.reputations.as_deref(),
            mods: t.mods.as_deref(),
            cvars: t.cvars.as_deref(),
            runes: t.runes.as_deref(),
            rune_costs: t.rune_costs.as_deref(),
            items: t.items.as_deref(),
            commands: t.commands.as_deref(),
            tool_categories: t.totem_categories.as_deref().map(|c| &c.0),
            sub_classes: t.sub_classes.as_deref().map(|s| &s.0),
            skill_lines: t.skill_lines.as_deref().map(|s| &*s.catalog),
        }
        .reads()?;
        Some(f(&reads))
    }
}

impl usable::UnitStoreLookup for Reads<'_, '_, '_> {
    fn store(&self, guid: u64) -> Option<&ObjectStore> {
        self.objects
            .entity(guid)
            .and_then(|e| self.stores.get(e).ok())
    }

    fn auras(&self, guid: u64) -> Option<&crate::units::unit_auras::UnitAuras> {
        self.objects
            .entity(guid)
            .and_then(|e| self.auras.get(e).ok())
    }
}

impl<'a, 'w, 's> Reads<'a, 'w, 's> {
    /// The active player and its auras, the target leg's `autoSelfCast` unit.
    fn active_player(&self) -> usable::ActivePlayer<'_> {
        usable::ActivePlayer {
            store: self.me.map(|(_, s)| s),
            auras: self.me.and_then(|(e, _)| self.auras.get(e).ok()),
        }
    }

    /// The walk's unit: `guid` when not 0 (`0x5aa1b4`-`0x5aa1c3`), else the locked target (`0x80b9b0`); no streamed object, no store.
    fn walk_target(&self, guid: u64) -> Option<(Entity, &'a ObjectStore)> {
        if guid == 0 {
            return self.target;
        }
        let e = self.objects.entity(guid)?;
        let stores: &'a Query<'w, 's, &'static ObjectStore> = self.stores;
        Some((e, stores.get(e).ok()?))
    }

    /// The combo points on `target` (`0x513920`, the pet's `0x5d3520`): 0 reads the locked target.
    fn combo_points(&self, pet: bool, target: u64) -> u8 {
        self.combo.map_or(0, |c| {
            let bank = if pet { c.pet } else { c.player };
            bank.on(target, self.target_guid)
        })
    }

    /// The player's walk context against the macro's guid when not 0, else the locked target (`0x80b5d0`).
    fn ctx<'b>(&'b self, store: &'b ObjectStore, target_guid: u64) -> usable::UsableCtx<'b> {
        let target = self.walk_target(target_guid);
        usable::UsableCtx {
            self_auras: self.me.and_then(|(e, _)| self.auras.get(e).ok()),
            target_auras: target.and_then(|(e, _)| self.auras.get(e).ok()),
            store,
            target_store: target.map(|(_, s)| s),
            auto_self_cast: self.auto_self_cast,
            active_player: self.active_player(),
            names: self.names,
            unit_store: Some(self),
            factions: self.factions,
            reputations: self.reputations,
            party: crate::target::party_of(self.group),
            cooldowns: self.cooldowns,
            carried: &self.carried,
            tool_categories: self.tool_categories,
            sub_classes: self.sub_classes,
            item_dbc: self.item_dbc,
            carried_tools: &self.carried_tools,
            spell_mods: self.mods,
            cost: self.cost,
            predicted: self.predicted,
            runes: self.rune_check,
            combo_points: self.combo_points(false, target_guid),
            auto_unshift: self.auto_unshift,
            place: self.place.0,
            swim_status: Some(self.swim_status),
            instance_type: self.instance_type,
            difficulty: self.difficulty,
            has_control: self.control,
            ignore_control: false,
        }
    }

    /// `IsUsableSpell`'s walk (`0x541680`): the player's or, with `pet`, the pet's, with target 0.
    pub(crate) fn spell_usable(&self, spell: u32, pet: bool) -> Usable {
        if !pet {
            return self.spell(spell);
        }
        match self.spells.catalog.get(spell) {
            Some(d) => self.pet_spell(spell, d, 0),
            None => Usable::default(),
        }
    }

    /// A player spell's walk (`0x80b5d0`) with target 0, as the book's lists test it.
    fn spell(&self, spell: u32) -> Usable {
        let (Some((_, store)), Some(d)) = (self.me, self.spells.catalog.get(spell)) else {
            return Usable::default();
        };
        let ctx = self.ctx(store, 0);
        Usable::of_walk(usable::spell_usable(
            spell,
            d,
            self.spells,
            &ctx,
            self.objects,
            self.items,
            self.commands,
            0,
        ))
    }

    /// The power cost's live inputs, borrowed for one call.
    fn cost(&self) -> usable::PowerCostCtx<'a> {
        usable::PowerCostCtx {
            player: self.me.map(|(_, s)| s),
            slots: Some(self.slots),
            bound: self.bound,
            pet_bar: self.pet_bar,
            catalog: Some(&self.spells.catalog),
            skill_lines: self.skill_lines,
            items: Some(self.items),
        }
    }

    /// The power check alone (`0x8017e0`) for the player's spell.
    fn has_power(&self, store: &ObjectStore, d: &benilla_formats::SpellDisplay) -> bool {
        if d.power_type == usable::POWER_RUNE {
            self.rune_check.is_some_and(|r| r.has_runes(d, self.mods))
        } else {
            usable::can_afford(d, store, self.mods, self.predicted, &self.cost())
        }
    }

    /// Whether an item of `set` is locked and not a buyback row (`0x5ad940`), or a slot the set fills holds a locked item (`0x5ae040`).
    fn set_locked(
        &self,
        store: &ObjectStore,
        set: &benilla_protocol::messages::EquipmentSet,
    ) -> bool {
        let locked = |guid: u64| self.pending.is_some_and(|p| p.is_locked(guid));
        let buyback = |guid: u64| (0..12).any(|i| store.0.player_buyback_slot(i) == Some(guid));
        let item = set.items.iter().any(|&guid| {
            guid > 1 && self.objects.object(guid).is_some() && locked(guid) && !buyback(guid)
        });
        let slot = set.items.iter().enumerate().any(|(i, &guid)| {
            guid != 1
                && store
                    .0
                    .player_inv_slot(i as u8)
                    .is_some_and(|worn| worn != 0 && locked(worn))
        });
        item || slot
    }

    /// One bar slot's bytes (`0x5aa3b6`'s compute): through its macro or the pet bar, then the walk; a set's slot with `sets_usable` (`0x5a9fe3`).
    pub(crate) fn slot(&self, slot: u8, sets_usable: bool) -> Usable {
        use benilla_ui::frames::macros::run::BoundSpell;
        let Some(button) = self.slots.buttons.get(&slot) else {
            return Usable::default();
        };
        if button.kind == ACTION_KIND_EQUIPMENT_SET {
            // A usable, saved, unlocked set passes on a taxi flight, else needs our control (`0x5ae5c0`-`0x5aa01e`, `0x5aa03d`, `0x5aa063`).
            let usable = sets_usable
                && self.me.is_some_and(|(_, store)| {
                    self.actions
                        .equipment_sets
                        .iter()
                        .find(|s| s.id == button.action)
                        .is_some_and(|set| !self.set_locked(store, set))
                        && (store.0.unit_flags() & UNIT_FLAG_TAXI_FLIGHT != 0 || self.control)
                });
            return Usable {
                usable,
                no_power: false,
            };
        }
        // A macro slot's stored target (`0x5a9e20`, `[rec+0x578]`): 0 reads the locked target.
        let macro_target = if button.kind == ACTION_KIND_MACRO {
            self.bound.map_or(0, |b| b.target(button.action))
        } else {
            0
        };
        let (kind, id) = match button.kind {
            ACTION_KIND_MACRO => match self.bound.and_then(|b| b.0.get(&button.action)) {
                Some(BoundSpell::Spell(s)) => (ACTION_KIND_SPELL, *s),
                // A pet-book spell's macro is the pet's to cast, whatever its record says: the
                // macro's own pet flag (`0x5a8a3d`), with no record test.
                Some(BoundSpell::PetSpell(s)) => {
                    return match self.spells.catalog.get(*s) {
                        Some(d) => self.pet_spell(*s, d, macro_target),
                        None => Usable::default(),
                    };
                }
                Some(BoundSpell::Item(i)) => (ACTION_KIND_ITEM, *i),
                // A macro that casts nothing needs our control (`0x5aa063`, `0x5aa0c5`).
                Some(BoundSpell::None) => {
                    return Usable {
                        usable: self.control,
                        no_power: false,
                    }
                }
                Some(BoundSpell::Unresolved) | None => return Usable::default(),
            },
            other => (other, button.action),
        };
        let (kind, id) = if kind == super::ACTION_KIND_PET {
            let Some(entry) = self
                .pet_bar
                .and_then(|b| b.spells.bar.get(id as usize).copied())
                .filter(|e| !e.is_empty())
            else {
                return Usable::default();
            };
            if !entry.is_spell() {
                // A mode or an order has no spell: it needs our control (`0x5aa063`, `0x5aa0d6`).
                return Usable {
                    usable: self.control,
                    no_power: false,
                };
            }
            // The player casts a pet-bar spell whose record says so (`0x5a8cf5`).
            match self.spells.catalog.get(entry.action()) {
                Some(d) if crate::spell::owner_casts(Some(d)) => {
                    (ACTION_KIND_SPELL, entry.action())
                }
                Some(d) => return self.pet_spell(entry.action(), d, 0),
                None => return Usable::default(),
            }
        } else {
            (kind, id)
        };
        let Some((_, store)) = self.me else {
            return Usable::default();
        };
        match kind {
            ACTION_KIND_SPELL => {
                let Some(d) = self.spells.catalog.get(id) else {
                    return Usable::default();
                };
                let ctx = self.ctx(store, macro_target);
                Usable::of_walk(usable::spell_usable(
                    id,
                    d,
                    self.spells,
                    &ctx,
                    self.objects,
                    self.items,
                    self.commands,
                    0,
                ))
            }
            ACTION_KIND_ITEM => {
                let template = self.items.template(id, 0, self.commands);
                let use_spell = template.and_then(|t| t.use_spell);
                // A template with no on-use spell reads through a worn copy (`0x5a86b0`), its use
                // enchant's spell standing in (`0x5a89b0`, `0x707c60`).
                let read = crate::windows::items::item_use::EntryUse::of(
                    Some(&store.0),
                    self.objects,
                    self.items,
                    self.enchants,
                    id,
                    template,
                );
                let worn_spell = read.worn_spell();
                // An item with no use spell is a slot with no spell: it needs our control (`0x5aa063`, `0x5aa0a7`).
                if use_spell.is_none() && worn_spell == 0 && !self.control {
                    return Usable::default();
                }
                // The slot's count (`0x5a8a60`), which must not be 0 (`0x5a9eb4`).
                let count = super::slots::item_count(
                    store,
                    self.objects,
                    self.items,
                    self.enchants,
                    Some(self.spells),
                    id,
                );
                // The arena leg (`0x5a9f03`-`0x5a9f8d`), as `IsUsableItem`'s. It runs after the
                // held count and the on-hold test in the reference; each refusal reads the same.
                if self.instance_type == Some(INSTANCE_TYPE_ARENA)
                    && template.is_some_and(|t| {
                        usable::arena_refuses(
                            t,
                            read.worn,
                            self.enchants,
                            Some(&self.spells.catalog),
                        )
                    })
                {
                    return Usable::default();
                }
                let ctx = self.ctx(store, macro_target);
                Usable::of_walk(usable::item_usable(
                    id,
                    use_spell.as_ref(),
                    worn_spell,
                    count > 0,
                    &ctx,
                    Some(self.spells),
                    self.objects,
                    self.items,
                    self.commands,
                ))
            }
            _ => Usable::default(),
        }
    }

    /// The pet as caster, its own cooldowns (`0x5a8e40`), against `target_guid` (0 the locked target, `0x513920`); no pet, unusable.
    fn pet_spell(&self, spell: u32, d: &benilla_formats::SpellDisplay, target_guid: u64) -> Usable {
        let Some(bar) = self.pet_bar else {
            return Usable::default();
        };
        let Some((pet_entity, pet)) = self
            .objects
            .entity(bar.spells.pet_guid)
            .and_then(|e| Some((e, self.stores.get(e).ok()?)))
        else {
            return Usable::default();
        };
        let target = self.walk_target(target_guid);
        let ctx = usable::UsableCtx {
            auto_self_cast: self.auto_self_cast,
            active_player: self.active_player(),
            names: self.names,
            unit_store: Some(self),
            self_auras: self.auras.get(pet_entity).ok(),
            target_auras: target.and_then(|(e, _)| self.auras.get(e).ok()),
            store: pet,
            target_store: target.map(|(_, s)| s),
            factions: self.factions,
            reputations: self.reputations,
            party: crate::target::party_of(self.group),
            cooldowns: &bar.cooldowns,
            carried: &HashMap::new(),
            tool_categories: None,
            sub_classes: None,
            item_dbc: None,
            carried_tools: &[],
            spell_mods: self.mods,
            cost: self.cost(),
            predicted: self.predicted,
            runes: None,
            place: self.place.1,
            instance_type: self.instance_type,
            difficulty: self.difficulty,
            has_control: self.control,
            ignore_control: false,
            // The pet's bit is not kept: its walk passes the water legs.
            swim_status: None,
            combo_points: self.combo_points(true, target_guid),
            auto_unshift: false,
        };
        Usable::of_walk(usable::spell_usable(
            spell,
            d,
            self.spells,
            &ctx,
            self.objects,
            self.items,
            self.commands,
            0,
        ))
    }

    /// A slot's spell and caster for the power pass (`0x5a8d30`): the spell, through an item, a
    /// macro or the pet bar, and the pet's store for a pet spell.
    fn slot_power(&self, slot: u8) -> Option<bool> {
        use benilla_ui::frames::macros::run::BoundSpell;
        let button = self.slots.buttons.get(&slot)?;
        let item_spell = |entry| {
            crate::windows::items::item_use::EntryUse::of(
                self.me.map(|(_, s)| &s.0),
                self.objects,
                self.items,
                self.enchants,
                entry,
                self.items.template_cached(entry),
            )
            .spell()
        };
        let spell = match button.kind {
            ACTION_KIND_SPELL => button.action,
            ACTION_KIND_ITEM => item_spell(button.action),
            ACTION_KIND_MACRO => match self.bound?.0.get(&button.action)? {
                BoundSpell::Spell(s) => *s,
                BoundSpell::Item(i) => item_spell(*i),
                BoundSpell::PetSpell(s) => {
                    let d = self.spells.catalog.get(*s)?;
                    let bar = self.pet_bar?;
                    let pet = self
                        .objects
                        .entity(bar.spells.pet_guid)
                        .and_then(|e| self.stores.get(e).ok())?;
                    return Some(usable::can_afford(
                        d,
                        pet,
                        self.mods,
                        self.predicted,
                        &self.cost(),
                    ));
                }
                _ => return None,
            },
            k if k == super::ACTION_KIND_PET => {
                let bar = self.pet_bar?;
                let entry = bar.spells.bar.get(button.action as usize).copied()?;
                if entry.is_empty() || !entry.is_spell() {
                    return None;
                }
                let d = self.spells.catalog.get(entry.action())?;
                if !crate::spell::owner_casts(Some(d)) {
                    let pet = self
                        .objects
                        .entity(bar.spells.pet_guid)
                        .and_then(|e| self.stores.get(e).ok())?;
                    return Some(usable::can_afford(
                        d,
                        pet,
                        self.mods,
                        self.predicted,
                        &self.cost(),
                    ));
                }
                entry.action()
            }
            _ => return None,
        };
        let d = self.spells.catalog.get(spell)?;
        let (_, store) = self.me?;
        Some(self.has_power(store, d))
    }
}

/// The bar's walk (`0x5aa470`): every slot recomputed, `ACTIONBAR_UPDATE_USABLE` on any change.
pub(crate) fn bar_pass(
    r: &Reads<'_, '_, '_>,
    caches: &mut UsableCaches,
    out: &mut Vec<UsableEvent>,
) {
    let mut changed = false;
    let sets_usable = caches.sets_usable;
    for (i, cell) in caches.slots.iter_mut().enumerate() {
        let fresh = r.slot(i as u8, sets_usable);
        changed |= *cell != fresh;
        *cell = fresh;
    }
    if changed {
        out.push(UsableEvent::BarUsable);
    }
}

/// The full update (`0x53cf10`).
fn full_pass(r: &Reads<'_, '_, '_>, caches: &mut UsableCaches) -> Vec<UsableEvent> {
    let mut out = Vec::new();
    bar_pass(r, caches, &mut out);
    if r.me.is_some() {
        for entry in &mut caches.reactive {
            let fresh = r.spell(entry.spell);
            if fresh.ready() && !entry.usable.ready() {
                if let Some(d) = r.spells.catalog.get(entry.spell) {
                    out.push(UsableEvent::ReactiveActive(d.name.clone()));
                }
            }
            entry.usable = fresh;
        }
        let mut changed = false;
        for entry in &mut caches.stances {
            let fresh = r.spell(entry.spell);
            changed |= fresh.ready() != entry.usable.ready();
            entry.usable = fresh;
        }
        if changed {
            out.push(UsableEvent::ShapeshiftUsable);
        }
    }
    out.push(UsableEvent::SpellUsable);
    out
}

/// The power update (`0x53d1b0`): the no-power byte of each usable entry alone.
fn power_pass(r: &Reads<'_, '_, '_>, caches: &mut UsableCaches) -> Vec<UsableEvent> {
    let mut out = Vec::new();
    let mut changed = false;
    for (i, cell) in caches.slots.iter_mut().enumerate() {
        if !cell.usable {
            continue;
        }
        let no_power = r.slot_power(i as u8).is_some_and(|ok| !ok);
        changed |= cell.no_power != no_power;
        cell.no_power = no_power;
    }
    if changed {
        out.push(UsableEvent::BarUsable);
    }
    let Some((_, store)) = r.me else {
        return out;
    };
    for entry in caches.reactive.iter_mut().filter(|e| e.usable.usable) {
        let Some(d) = r.spells.catalog.get(entry.spell) else {
            continue;
        };
        let no_power = !r.has_power(store, d);
        if no_power != entry.usable.no_power && !no_power {
            out.push(UsableEvent::ReactiveActive(d.name.clone()));
        }
        entry.usable.no_power = no_power;
    }
    let mut changed = false;
    for entry in caches.stances.iter_mut().filter(|e| e.usable.usable) {
        let Some(d) = r.spells.catalog.get(entry.spell) else {
            continue;
        };
        let no_power = !r.has_power(store, d);
        changed |= no_power != entry.usable.no_power;
        entry.usable.no_power = no_power;
    }
    if !caches.stances.is_empty() && changed {
        out.push(UsableEvent::ShapeshiftUsable);
    }
    out
}

/// Which update a site runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    /// `0x53cf10`.
    Full,
    /// `0x53d1b0`.
    Power,
    /// The bar alone, `0x5aa470`.
    Bar,
    /// One slot recomputed with no event, as a slot change does (`0x5aa390`).
    Slot(u8),
}

/// `pass` over a copy of `caches`, computed under the reads: the caches it leaves and the events
/// it signals, in order. The copy is written back once the reads end, as an owner's write may not
/// overlap them.
pub(crate) fn run(
    inputs: &UsableInputs,
    caches: &UsableCaches,
    pass: Pass,
) -> Option<(UsableCaches, Vec<UsableEvent>)> {
    let mut caches = caches.clone();
    let events = inputs.with_reads(|r| {
        let caches = &mut caches;
        match pass {
            Pass::Full => full_pass(r, caches),
            Pass::Power => power_pass(r, caches),
            Pass::Bar => {
                let mut out = Vec::new();
                bar_pass(r, caches, &mut out);
                out
            }
            Pass::Slot(slot) => {
                let sets_usable = caches.sets_usable;
                if let Some(cell) = caches.slots.get_mut(usize::from(slot)) {
                    *cell = r.slot(slot, sets_usable);
                }
                Vec::new()
            }
        }
    })?;
    Some((caches, events))
}

/// Run `pass` and write what it leaves; the events it signals, in order.
pub(crate) fn run_into(
    inputs: &UsableInputs,
    caches: &mut ResMut<UsableCaches>,
    pass: Pass,
) -> Vec<UsableEvent> {
    let result = run(inputs, caches.as_ref(), pass);
    let Some((fresh, events)) = result else {
        return Vec::new();
    };
    *caches.as_mut() = fresh;
    events
}

/// A site that runs the update in place, in a system that holds the VM.
#[derive(SystemParam)]
pub(crate) struct UsableRun<'w, 's> {
    inputs: UsableInputs<'w, 's>,
    caches: ResMut<'w, UsableCaches>,
}

impl UsableRun<'_, '_> {
    /// Run `pass` and fire what it signals into `script`, in order.
    #[cfg(test)]
    pub(crate) fn fire(&mut self, script: &mut benilla_ui::script::UiScript, pass: Pass) {
        let events = self.run(script.can_use_equipment_sets(), pass);
        fire_into(script, events);
    }

    /// Run `pass` reading whether sets can be used as it runs (`0x5a9fe3`): what it signals, in
    /// order, for a caller that fires with no borrow held.
    pub(crate) fn run(&mut self, sets_usable: bool, pass: Pass) -> Vec<UsableEvent> {
        if self.caches.sets_usable != sets_usable {
            self.caches.sets_usable = sets_usable;
        }
        run_into(&self.inputs, &mut self.caches, pass)
    }
}

/// Fire `events` into a VM a feed holds, in order.
pub(crate) fn fire_into(script: &mut benilla_ui::script::UiScript, events: Vec<UsableEvent>) {
    for e in events {
        let (event, args) = e.event();
        script.fire_event(event, args);
    }
}

/// A handler's site: `pass` runs in turn with the handler's other events, and what it signals
/// fires next.
pub(crate) fn step(pass: Pass) -> impl FnOnce(&mut World) + Send + Sync + 'static {
    move |world: &mut World| {
        // The walk reads whether sets can be used as it runs (`0x5a9fe3`).
        let sets_usable = world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .map(|s| s.can_use_equipment_sets());
        if let Err(e) = world.run_system_cached_with(run_step, (pass, sets_usable)) {
            warn!("usable update {pass:?}: {e}");
        }
    }
}

fn run_step(
    In((pass, sets_usable)): In<(Pass, Option<bool>)>,
    inputs: UsableInputs,
    mut caches: ResMut<UsableCaches>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let Some(sets_usable) = sets_usable {
        if caches.sets_usable != sets_usable {
            caches.sets_usable = sets_usable;
        }
    }
    let events = run_into(&inputs, &mut caches, pass);
    for e in events {
        let (event, args) = e.event();
        ui.fire(event, args);
    }
}

/// `SPELL_AURA_ABILITY_IGNORE_AURASTATE` and `SPELL_AURA_MOD_IGNORE_SHAPESHIFT`, whose effects'
/// coming and going run the usable update (`0x724a20`, `0x71ea1e`).
pub(crate) fn moves_usability(d: &benilla_formats::SpellDisplay) -> bool {
    d.effect_apply_aura
        .iter()
        .any(|&a| a == SPELL_AURA_ABILITY_IGNORE_AURASTATE || a == SPELL_AURA_MOD_IGNORE_SHAPESHIFT)
}

/// The aura reader's site (`0x72fbfb`): a table that changed on us, a unit we charm, our charm or
/// creation, the target or the focus, or any read of an arena opponent's, runs the usable update.
pub(crate) fn aura_read(world: &mut World, guid: u64, changed: bool) {
    let me = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0);
    let focus = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .map(benilla_ui::script::UiScript::focus_guid)
        .filter(|&g| g != 0);
    let target = world
        .get_resource::<crate::target::Selection>()
        .and_then(|s| s.guid);
    let arena = world
        .get_resource::<crate::windows::arena::ArenaOpponents>()
        .is_some_and(|a| a.opponents().contains(&guid));
    let unit = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
        .and_then(|e| world.get::<ObjectStore>(e));
    let ours = |g: Option<u64>| me.is_some() && g.filter(|&g| g != 0) == me;
    let tied = unit.is_some_and(|u| {
        let charmed_by = u.0.unit_charmed_by().filter(|&g| g != 0);
        ours(charmed_by) || ours(charmed_by.or_else(|| u.0.unit_created_by()))
    });
    let watched = Some(guid) == me || tied || Some(guid) == target || Some(guid) == focus;
    if (changed && watched) || arena {
        step(Pass::Full)(world);
    }
}

/// The stance and reactive lists' edits at the registrar, the removal and the clear (`0x542030`,
/// `0x53fad0`, `0x53ebc0`); each list edit signals `UPDATE_SHAPESHIFT_FORMS` once per frame
/// (`0x54252d`, `0x542647`, `0x53fe44`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListEdit {
    /// A learn: a new entry tested at once, or with `replaces` the old rank's entry in place.
    Learn { spell: u32, replaces: Option<u32> },
    /// A removal with notify clear (`0x6e7361`), the plain unlearn; a supersede keeps its entry for
    /// the learn to replace (`0x542eb7`).
    Remove(u32),
    /// The player's init (`0x6e7f50`): the clear (`0x53ebc0`), then each known spell's learn.
    Rebuild,
}

/// The edit's step, in turn with the handler's events.
pub(crate) fn edit_step(edit: ListEdit) -> impl FnOnce(&mut World) + Send + Sync + 'static {
    move |world: &mut World| {
        if let Err(e) = world.run_system_cached_with(run_edit, edit) {
            warn!("usable list edit {edit:?}: {e}");
        }
    }
}

fn run_edit(
    In(edit): In<ListEdit>,
    inputs: UsableInputs,
    mut caches: ResMut<UsableCaches>,
    mut signals: NonSendMut<crate::ui_host::script::live::UniqueSignals>,
) {
    let mut fresh = caches.clone();
    let signal = inputs
        .with_reads(|r| apply_edit(r, &mut fresh, edit))
        .unwrap_or_else(|| {
            // No tables: the init's clear still clears.
            if edit == ListEdit::Rebuild {
                fresh.stances.clear();
                fresh.reactive.clear();
            }
            false
        });
    *caches.as_mut() = fresh;
    if signal {
        signals.unique_signal("UPDATE_SHAPESHIFT_FORMS");
    }
}

/// Apply `edit`; whether the stance list moved.
fn apply_edit(r: &Reads<'_, '_, '_>, caches: &mut UsableCaches, edit: ListEdit) -> bool {
    // The reactive list follows the book: kept entries keep their bytes, a new one is tested.
    let reactive = reactive_spells(&r.actions.spells, &r.spells.catalog);
    caches.reactive = reactive
        .into_iter()
        .map(|spell| {
            caches
                .reactive
                .iter()
                .find(|e| e.spell == spell)
                .copied()
                .unwrap_or_else(|| SpellUsable {
                    spell,
                    usable: r.spell(spell),
                })
        })
        .collect();
    let stance = |spell: u32| SpellUsable {
        spell,
        usable: r.spell(spell),
    };
    let catalog = &r.spells.catalog;
    let order = |e: &SpellUsable| {
        catalog
            .get(e.spell)
            .map_or((i64::MAX, e.spell), stance_order)
    };
    match edit {
        ListEdit::Rebuild => {
            caches.stances = r
                .actions
                .spells
                .iter()
                .filter(|&&id| catalog.get(id).is_some_and(on_stance_bar))
                .map(|&id| stance(id))
                .collect();
            caches.stances.sort_by_key(order);
            !caches.stances.is_empty()
        }
        ListEdit::Remove(spell) => {
            let before = caches.stances.len();
            caches.stances.retain(|e| e.spell != spell);
            caches.stances.len() != before
        }
        ListEdit::Learn { spell, replaces } => {
            if !catalog.get(spell).is_some_and(on_stance_bar) {
                return false;
            }
            if let Some(old) = replaces {
                return match caches.stances.iter_mut().find(|e| e.spell == old) {
                    Some(entry) => {
                        *entry = stance(spell);
                        true
                    }
                    None => false,
                };
            }
            if caches.stances.iter().any(|e| e.spell == spell) {
                return false;
            }
            caches.stances.push(stance(spell));
            caches.stances.sort_by_key(order);
            true
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use benilla_formats::SpellDisplay;
    use benilla_protocol::field::{FIELD_UNIT_AURASTATE, FIELD_UNIT_HEALTH, FIELD_UNIT_POWER1};

    const ME: u64 = 0x10;

    /// A world with our player of `fields`, `known` in the book and `rows` in the catalog.
    pub(crate) fn world(
        rows: Vec<(u32, SpellDisplay)>,
        known: &[u32],
        fields: &[(u16, u32)],
    ) -> World {
        let mut world = World::new();
        populate(&mut world, rows, known, fields);
        world
    }

    /// Install the walk's resources and our player of `fields` into `world`.
    fn populate(
        world: &mut World,
        rows: Vec<(u32, SpellDisplay)>,
        known: &[u32],
        fields: &[(u16, u32)],
    ) {
        let (tx, rx) = crossbeam_channel::unbounded();
        std::mem::forget(rx);
        let mut actions = PlayerActions::default();
        actions.spells.extend(known.iter().copied());
        world.insert_resource(Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(rows.into_iter().collect()),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            power_displays: Default::default(),
            difficulties: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        });
        world.insert_resource(actions);
        world.init_resource::<crate::windows::action::ActionSlots>();
        world.init_resource::<Cooldowns>();
        world.init_resource::<crate::target::Selection>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<benilla_session::net::Reputations>();
        world.init_resource::<Items>();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<UsableCaches>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_non_send_resource::<crate::ui_host::script::live::UniqueSignals>();
        let me = world
            .spawn((
                SelfPlayer,
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(fields)),
            ))
            .id();
        let mut index = benilla_session::net::GuidIndex::default();
        index.0.insert(ME, me);
        world.insert_resource(index);
    }

    /// The events the queue holds, emptied.
    fn fired(world: &mut World) -> Vec<&'static str> {
        let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
        let names = ui.names();
        *ui = Default::default();
        names
    }

    /// The full update (`0x53cf10`): a reactive spell turning castable, here its caster aura state
    /// lighting, sends `SPELL_ACTIVE` once; `SPELL_UPDATE_USABLE` closes every update.
    #[test]
    fn a_reactive_spell_turning_castable_sends_spell_active_once() {
        const REVENGE: u32 = 6572;
        let revenge = SpellDisplay {
            name: "Revenge".into(),
            attributes_ex4: ATTR_EX4_REACTIVE,
            caster_aura_state: 1,
            ..Default::default()
        };
        let fields = |lit: u32| [(FIELD_UNIT_HEALTH, 100), (FIELD_UNIT_AURASTATE, lit)];
        let mut world = world(vec![(REVENGE, revenge)], &[REVENGE], &fields(0));
        edit_step(ListEdit::Rebuild)(&mut world);
        let update =
            |world: &mut World, lit| {
                let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
                world.entity_mut(me).insert(ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&fields(lit)),
                ));
                step(Pass::Full)(world);
                fired(world)
            };
        assert_eq!(update(&mut world, 0), ["SPELL_UPDATE_USABLE"]);
        assert_eq!(
            update(&mut world, 1),
            ["COMBAT_TEXT_UPDATE", "SPELL_UPDATE_USABLE"]
        );
        assert_eq!(update(&mut world, 1), ["SPELL_UPDATE_USABLE"], "still lit");
        assert_eq!(update(&mut world, 0), ["SPELL_UPDATE_USABLE"]);
        assert_eq!(
            update(&mut world, 1),
            ["COMBAT_TEXT_UPDATE", "SPELL_UPDATE_USABLE"],
            "lit again"
        );
    }

    /// The player's walks read our body's swim status bit for the water legs (`0x80bbc6`,
    /// `0x80bbe4`), not the movement word: Aquatic Form lights and Travel Form greys while it is
    /// set, and the other way round once it clears.
    #[test]
    fn the_bar_s_water_legs_read_our_swim_status() {
        const AQUATIC: u32 = 1066;
        const TRAVEL: u32 = 783;
        let form = |flags| SpellDisplay {
            aura_interrupt_flags: flags,
            ..Default::default()
        };
        let mut world = world(
            vec![(AQUATIC, form(0x100)), (TRAVEL, form(0x80))],
            &[AQUATIC, TRAVEL],
            &[(FIELD_UNIT_HEALTH, 100)],
        );
        {
            let mut slots = world.resource_mut::<crate::windows::action::ActionSlots>();
            for (slot, action) in [(0, AQUATIC), (1, TRAVEL)] {
                slots.buttons.insert(
                    slot,
                    benilla_protocol::messages::ActionButton {
                        slot,
                        action,
                        kind: ACTION_KIND_SPELL,
                    },
                );
            }
        }
        let ready = |world: &mut World, status: bool, word| {
            let mut player = crate::player::Player::with_move_flags(word);
            player.swim_status = status;
            world.insert_resource(player);
            step(Pass::Full)(world);
            let slots = &world.resource::<UsableCaches>().slots;
            (slots[0].ready(), slots[1].ready())
        };
        let swimming = crate::units::creature_anim::move_flags::SWIMMING;
        let none = crate::units::creature_anim::move_flags::MoveFlags::empty();
        assert_eq!(
            ready(&mut world, true, none),
            (true, false),
            "the bit without the word"
        );
        assert_eq!(
            ready(&mut world, false, swimming),
            (false, true),
            "the word without the bit"
        );
        assert_eq!(ready(&mut world, true, swimming), (true, false));
    }

    /// The stance bar's walk (`0x53d10c`) passes the player as caster and no target, so the
    /// locked one: the required and excluded aura spells read each one's own auras.
    #[test]
    fn a_stance_reads_the_aura_spells_of_the_player_and_the_target() {
        const MARK: u32 = 6788;
        const FOE: u64 = 0x77;
        // In bar order: the player needs it, the player bars it, the target needs it, the target
        // bars it.
        let asks: [fn(&mut SpellDisplay); 4] = [
            |d| d.caster_aura_spell = MARK,
            |d| d.exclude_caster_aura_spell = MARK,
            |d| d.target_aura_spell = MARK,
            |d| d.exclude_target_aura_spell = MARK,
        ];
        let rows = (1u32..)
            .zip(asks)
            .map(|(id, set)| {
                let mut d = SpellDisplay {
                    shapeshift_form: Some(id),
                    stance_bar_order: id as i32,
                    ..Default::default()
                };
                set(&mut d);
                (id, d)
            })
            .collect();
        let mut world = world(rows, &[1, 2, 3, 4], &[(FIELD_UNIT_HEALTH, 100)]);
        let foe = world
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_UNIT_HEALTH, 100),
            ])))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(FOE, foe);
        world.resource_mut::<crate::target::Selection>().guid = Some(FOE);
        edit_step(ListEdit::Rebuild)(&mut world);
        let mut usable = |holder: Option<u64>| -> Vec<bool> {
            for guid in [ME, FOE] {
                let unit = world.resource::<benilla_session::net::GuidIndex>().0[&guid];
                let held: &[u32] = if holder == Some(guid) { &[MARK] } else { &[] };
                crate::units::unit_auras::set_auras_for_test(&mut world, unit, held);
            }
            step(Pass::Full)(&mut world);
            let caches = world.resource::<UsableCaches>();
            caches.stances.iter().map(|e| e.usable.usable).collect()
        };
        assert_eq!(usable(None), [false, true, false, true], "nobody holds it");
        assert_eq!(usable(Some(ME)), [true, false, false, true], "the player");
        assert_eq!(usable(Some(FOE)), [false, true, true, false], "the target");
    }

    /// The registrar's stance list (`0x542030`): admitted by a form or the force bit, never the
    /// exclude bit, ordered by `StanceBarOrder` then id; a supersede replaces in place, a plain
    /// unlearn drops, each edit signalling `UPDATE_SHAPESHIFT_FORMS`.
    #[test]
    fn the_stance_list_follows_the_registrar_and_the_removal() {
        let form = |order: i32, form: u32| SpellDisplay {
            shapeshift_form: Some(form),
            stance_bar_order: order,
            ..Default::default()
        };
        let rows = vec![
            (71, form(1, 18)),
            (2457, form(0, 17)),
            (2458, form(2, 19)),
            (
                465,
                SpellDisplay {
                    attributes_ex2: ATTR_EX2_STANCE_BAR_FORCE,
                    stance_bar_order: -1,
                    ..Default::default()
                },
            ),
            (
                2645,
                SpellDisplay {
                    attributes_ex2: ATTR_EX2_STANCE_BAR_EXCLUDE,
                    shapeshift_form: Some(16),
                    ..Default::default()
                },
            ),
            (133, SpellDisplay::default()),
            (7294, form(1, 18)),
        ];
        let mut world = world(rows, &[133, 465, 2458, 71, 2457, 2645], &[]);
        let list = |world: &World| -> Vec<u32> {
            world
                .resource::<UsableCaches>()
                .stances
                .iter()
                .map(|e| e.spell)
                .collect()
        };
        let signalled = |world: &mut World| {
            let mut signals =
                world.non_send_resource_mut::<crate::ui_host::script::live::UniqueSignals>();
            let names = signals.names();
            signals.clear();
            names
        };
        edit_step(ListEdit::Rebuild)(&mut world);
        assert_eq!(list(&world), [2457, 71, 2458, 465], "a negative order last");
        assert_eq!(signalled(&mut world), ["UPDATE_SHAPESHIFT_FORMS"]);
        edit_step(ListEdit::Learn {
            spell: 7294,
            replaces: Some(71),
        })(&mut world);
        assert_eq!(list(&world), [2457, 7294, 2458, 465], "replaced in place");
        assert_eq!(signalled(&mut world), ["UPDATE_SHAPESHIFT_FORMS"]);
        edit_step(ListEdit::Remove(2458))(&mut world);
        assert_eq!(list(&world), [2457, 7294, 465]);
        assert_eq!(signalled(&mut world), ["UPDATE_SHAPESHIFT_FORMS"]);
        edit_step(ListEdit::Remove(133))(&mut world);
        assert!(signalled(&mut world).is_empty(), "no entry, no signal");
    }

    /// The power update (`0x53d1b0`): a usable slot's no-power byte follows the pool, signalling
    /// `ACTIONBAR_UPDATE_USABLE` only on a change and never `SPELL_UPDATE_USABLE`.
    #[test]
    fn the_power_update_moves_only_the_no_power_byte() {
        const FIREBALL: u32 = 133;
        let fireball = SpellDisplay {
            mana_cost: 30,
            ..Default::default()
        };
        let fields = |mana: u32| {
            [
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_POWER1, mana),
                (benilla_protocol::field::FIELD_UNIT_MAXPOWER1, 100),
            ]
        };
        let mut world = world(vec![(FIREBALL, fireball)], &[FIREBALL], &fields(100));
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                benilla_protocol::messages::ActionButton {
                    slot: 0,
                    action: FIREBALL,
                    kind: ACTION_KIND_SPELL,
                },
            );
        step(Pass::Full)(&mut world);
        assert_eq!(
            fired(&mut world),
            ["ACTIONBAR_UPDATE_USABLE", "SPELL_UPDATE_USABLE"]
        );
        let pair = |world: &World| world.resource::<UsableCaches>().slots[0].pair();
        assert_eq!(pair(&world), (true, false));
        let power =
            |world: &mut World, mana| {
                let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
                world.entity_mut(me).insert(ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&fields(mana)),
                ));
                step(Pass::Power)(world);
                fired(world)
            };
        assert_eq!(power(&mut world, 10), ["ACTIONBAR_UPDATE_USABLE"]);
        assert_eq!(pair(&world), (false, true), "usable, short of mana");
        assert!(power(&mut world, 20).is_empty(), "still short");
        assert_eq!(power(&mut world, 50), ["ACTIONBAR_UPDATE_USABLE"]);
        assert_eq!(pair(&world), (true, false));
    }

    /// A spell-less slot needs our control (`0x5aa063`): a set (taxi passes it, `0x5aa03d`), a macro, an item (`0x5aa0a7`).
    #[test]
    fn the_spell_less_slots_read_our_control() {
        const CLOTH: u32 = 2589;
        const CLOTH_GUID: u64 = 0x4000_0000_0000_0042;
        let mut world = world(Vec::new(), &[], &[(FIELD_UNIT_HEALTH, 100)]);
        world.resource_mut::<PlayerActions>().equipment_sets.push(
            benilla_protocol::messages::EquipmentSet {
                guid: 1,
                id: 3,
                name: "Tank".into(),
                icon: "INV_Shield_06".into(),
                items: [1; benilla_protocol::messages::EQUIPMENT_SET_SLOTS],
            },
        );
        let mut bound = crate::windows::macros::MacroBoundSpells::default();
        bound
            .0
            .insert(5, benilla_ui::frames::macros::run::BoundSpell::None);
        world.insert_resource(bound);
        {
            let mut bar = world.resource_mut::<crate::windows::action::ActionSlots>();
            for (slot, action, kind) in [
                (0, 3, ACTION_KIND_EQUIPMENT_SET),
                (1, 5, ACTION_KIND_MACRO),
                (2, CLOTH, ACTION_KIND_ITEM),
            ] {
                bar.buttons.insert(
                    slot,
                    benilla_protocol::messages::ActionButton { slot, action, kind },
                );
            }
        }
        world.resource_mut::<UsableCaches>().sets_usable = true;
        world
            .resource_mut::<Items>()
            .insert_template(CLOTH, Some(crate::items::test_template("Linen Cloth")));
        crate::items::test_spawn_item(
            &mut world,
            CLOTH_GUID,
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_ENTRY,
                CLOTH,
            )]),
            false,
        );
        let usable = |world: &mut World, control: bool, flags: u32| {
            world.insert_resource(benilla_session::net::ControlFlag(control));
            let me = world.resource::<benilla_session::net::GuidIndex>().0[&ME];
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
                    (
                        benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD,
                        CLOTH_GUID as u32,
                    ),
                    (
                        benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 1,
                        (CLOTH_GUID >> 32) as u32,
                    ),
                ])));
            step(Pass::Full)(world);
            fired(world);
            let slots = &world.resource::<UsableCaches>().slots;
            (slots[0].usable, slots[1].usable, slots[2].usable)
        };
        assert_eq!(usable(&mut world, true, 0), (true, true, true));
        assert_eq!(
            usable(&mut world, false, 0),
            (false, false, false),
            "no control"
        );
        assert_eq!(
            usable(&mut world, false, UNIT_FLAG_TAXI_FLIGHT),
            (true, false, false),
            "a taxi flight passes the set alone"
        );
    }

    /// `IsUsableAction`'s pair off the two bytes (`0x5a7e60`).
    #[test]
    fn the_pair_reads_usable_then_no_power() {
        let pair = |usable, no_power| Usable { usable, no_power }.pair();
        assert_eq!(pair(true, false), (true, false));
        assert_eq!(pair(true, true), (false, true));
        assert_eq!(pair(false, false), (false, false));
        assert_eq!(
            pair(false, true),
            (false, false),
            "an unusable slot is nil, nil"
        );
        assert_eq!(
            Usable::of_walk((false, true)),
            Usable {
                usable: true,
                no_power: true
            },
            "the walk's power refusal is a usable entry short of power"
        );
    }

    /// The reactive list off the real `Spell.dbc` (`0x54228c`): Overpower and Revenge carry
    /// `AttributesExD & 0x200`, Fireball does not, and two Revenge ranks keep the higher one.
    #[test]
    fn the_reactive_list_keeps_one_flagged_spell_per_name() {
        let Some(spells) = crate::windows::action::real_spells() else {
            return;
        };
        const OVERPOWER: u32 = 7384;
        const REVENGE_1: u32 = 6572;
        const REVENGE_9: u32 = 57823;
        const FIREBALL: u32 = 133;
        let known = [FIREBALL, REVENGE_1, OVERPOWER, REVENGE_9]
            .into_iter()
            .collect();
        let list = reactive_spells(&known, &spells.catalog);
        assert_eq!(list.len(), 2, "{list:?}");
        assert!(list.contains(&OVERPOWER));
        assert!(list.contains(&REVENGE_9), "the higher rank: {list:?}");
    }

    /// The aura handler repaints the bar for the two waiving aura types, 262 and 275, on any
    /// effect slot (`0x724a20`, `0x71ea1e`).
    #[test]
    fn the_waiving_auras_move_usability() {
        let with = |aura| SpellDisplay {
            effect_apply_aura: [0, aura, 0],
            ..Default::default()
        };
        assert!(moves_usability(&with(275)));
        assert!(moves_usability(&with(262)));
        assert!(!moves_usability(&with(36)));
    }

    /// A type-275 aura arriving or leaving through its packet runs its own full update
    /// (`0x724a20`) ahead of the aura reader's (`0x72fbfb`): the slot's byte flips and both full
    /// updates fire their events.
    #[test]
    fn a_275_aura_moves_the_bar_usable_byte() {
        const ASKED: u32 = 100;
        const AURA: u32 = 57499;
        let asked = SpellDisplay {
            stances: 1 << 16,
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let aura = SpellDisplay {
            spell_family: 7,
            effect_apply_aura: [275, 0, 0],
            effect_spell_class_mask: [[1 << 5, 0, 0], [0; 3], [0; 3]],
            ..Default::default()
        };
        let mut app = App::new();
        populate(
            app.world_mut(),
            vec![(ASKED, asked), (AURA, aura)],
            &[ASKED],
            &[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_HEALTH, 100),
            ],
        );
        app.world_mut().init_resource::<Time<Real>>();
        app.world_mut()
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app.world_mut()
            .insert_resource(crate::windows::cast::UnitCasts::default());
        app.add_plugins(crate::units::unit_auras::UnitAurasPlugin);
        {
            let world = app.world_mut();
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    benilla_protocol::messages::ActionButton {
                        slot: 0,
                        action: ASKED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
            let script = benilla_ui::script::UiScript::new().expect("VM");
            script
                .run(
                    "seen = '' \
                     local f = CreateFrame('Frame') \
                     f:RegisterEvent('ACTIONBAR_UPDATE_USABLE') \
                     f:RegisterEvent('SPELL_UPDATE_USABLE') \
                     f:SetScript('OnEvent', function(self, event) \
                         seen = seen .. event .. ' ' \
                     end)",
                )
                .expect("the listener");
            world.insert_non_send_resource(script);
            // No aura: the form requirement refuses, so the slot is unusable.
            assert!(!world.resource::<UsableCaches>().slots[0].ready());
        }
        let seen = |app: &mut App| -> String {
            let script = app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>();
            let seen: String = script.eval("return seen").expect("the record");
            script.run("seen = ''").expect("the reset");
            seen
        };
        let update = |slot: u8, aura: Option<(u32, u8)>| {
            benilla_protocol::SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
                unit: ME,
                all: false,
                slots: vec![(
                    slot,
                    aura.map(|(spell_id, flags)| benilla_protocol::messages::AuraRecord {
                        spell_id,
                        flags,
                        level: 80,
                        stacks: 1,
                        caster: Some(ME),
                        duration_ms: None,
                    }),
                )],
            })
        };
        // The aura arrives: its own update runs, then the reader's, and the slot turns ready.
        crate::net::handlers::dispatch(app.world_mut(), vec![update(5, Some((AURA, 1)))]);
        assert!(app.world().resource::<UsableCaches>().slots[0].ready());
        assert_eq!(
            seen(&mut app),
            "ACTIONBAR_UPDATE_USABLE SPELL_UPDATE_USABLE SPELL_UPDATE_USABLE "
        );
        // It leaves: the owner's update and the reader's run again, and the refusal returns.
        crate::net::handlers::dispatch(app.world_mut(), vec![update(5, None)]);
        assert!(!app.world().resource::<UsableCaches>().slots[0].ready());
        assert_eq!(
            seen(&mut app),
            "ACTIONBAR_UPDATE_USABLE SPELL_UPDATE_USABLE SPELL_UPDATE_USABLE "
        );
    }

    /// An `ALL` packet's removal does not count for the reader's `changed` (`0x72fb6e`), so an aura
    /// with no effect on usability leaves by one with no update; a single update's removal runs one.
    #[test]
    fn an_all_packets_removal_runs_no_reader_update() {
        const AURA: u32 = 6673;
        for all in [false, true] {
            let mut app = App::new();
            populate(
                app.world_mut(),
                vec![(AURA, SpellDisplay::default())],
                &[],
                &[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (FIELD_UNIT_HEALTH, 100),
                ],
            );
            app.world_mut().init_resource::<Time<Real>>();
            app.world_mut()
                .insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            app.world_mut()
                .insert_resource(crate::windows::cast::UnitCasts::default());
            app.add_plugins(crate::units::unit_auras::UnitAurasPlugin);
            let script = benilla_ui::script::UiScript::new().expect("VM");
            script
                .run(
                    "seen = '' \
                     local f = CreateFrame('Frame') \
                     f:RegisterEvent('SPELL_UPDATE_USABLE') \
                     f:SetScript('OnEvent', function(self, event) \
                         seen = seen .. event .. ' ' \
                     end)",
                )
                .expect("the listener");
            app.world_mut().insert_non_send_resource(script);
            let packet = |all, aura: Option<u32>| {
                benilla_protocol::SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
                    unit: ME,
                    all,
                    slots: vec![(
                        5,
                        aura.map(|spell_id| benilla_protocol::messages::AuraRecord {
                            spell_id,
                            flags: 1,
                            level: 80,
                            stacks: 1,
                            caster: Some(ME),
                            duration_ms: None,
                        }),
                    )],
                })
            };
            let seen = |app: &mut App| -> String {
                let script = app
                    .world()
                    .non_send_resource::<benilla_ui::script::UiScript>();
                let seen: String = script.eval("return seen").expect("the record");
                script.run("seen = ''").expect("the reset");
                seen
            };
            crate::net::handlers::dispatch(app.world_mut(), vec![packet(false, Some(AURA))]);
            assert_eq!(seen(&mut app), "SPELL_UPDATE_USABLE ");
            crate::net::handlers::dispatch(app.world_mut(), vec![packet(all, None)]);
            let want = if all { "" } else { "SPELL_UPDATE_USABLE " };
            assert_eq!(seen(&mut app), want, "ALL: {all}");
        }
    }

    /// A type-262 aura's packet runs its full update (`0x724a20`) ahead of the reader's (`0x72fbfb`), flipping the slot's byte.
    #[test]
    fn a_262_aura_moves_the_bar_usable_byte() {
        const ASKED: u32 = 100;
        const AURA: u32 = 26200;
        let asked = SpellDisplay {
            caster_aura_state: 1,
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let aura = SpellDisplay {
            spell_family: 7,
            effect_apply_aura: [262, 0, 0],
            effect_spell_class_mask: [[1 << 5, 0, 0], [0; 3], [0; 3]],
            ..Default::default()
        };
        let mut app = App::new();
        populate(
            app.world_mut(),
            vec![(ASKED, asked), (AURA, aura)],
            &[ASKED],
            &[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_HEALTH, 100),
            ],
        );
        app.world_mut().init_resource::<Time<Real>>();
        app.world_mut()
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        app.world_mut()
            .insert_resource(crate::windows::cast::UnitCasts::default());
        app.add_plugins(crate::units::unit_auras::UnitAurasPlugin);
        {
            let world = app.world_mut();
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    benilla_protocol::messages::ActionButton {
                        slot: 0,
                        action: ASKED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
            let script = benilla_ui::script::UiScript::new().expect("VM");
            script
                .run(
                    "seen = '' \
                     local f = CreateFrame('Frame') \
                     f:RegisterEvent('ACTIONBAR_UPDATE_USABLE') \
                     f:RegisterEvent('SPELL_UPDATE_USABLE') \
                     f:SetScript('OnEvent', function(self, event) \
                         seen = seen .. event .. ' ' \
                     end)",
                )
                .expect("the listener");
            world.insert_non_send_resource(script);
            // No aura: the caster aura state is missing, so the slot is unusable.
            assert!(!world.resource::<UsableCaches>().slots[0].ready());
        }
        let seen = |app: &mut App| -> String {
            let script = app
                .world()
                .non_send_resource::<benilla_ui::script::UiScript>();
            let seen: String = script.eval("return seen").expect("the record");
            script.run("seen = ''").expect("the reset");
            seen
        };
        let update = |slot: u8, aura: Option<(u32, u8)>| {
            benilla_protocol::SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
                unit: ME,
                all: false,
                slots: vec![(
                    slot,
                    aura.map(|(spell_id, flags)| benilla_protocol::messages::AuraRecord {
                        spell_id,
                        flags,
                        level: 80,
                        stacks: 1,
                        caster: Some(ME),
                        duration_ms: None,
                    }),
                )],
            })
        };
        // The aura arrives: its own update runs, the waiver lifts the state leg, slot turns ready.
        crate::net::handlers::dispatch(app.world_mut(), vec![update(5, Some((AURA, 1)))]);
        assert!(app.world().resource::<UsableCaches>().slots[0].ready());
        assert_eq!(
            seen(&mut app),
            "ACTIONBAR_UPDATE_USABLE SPELL_UPDATE_USABLE SPELL_UPDATE_USABLE "
        );
        // It leaves: the owner's update and the reader's run again, and the refusal returns.
        crate::net::handlers::dispatch(app.world_mut(), vec![update(5, None)]);
        assert!(!app.world().resource::<UsableCaches>().slots[0].ready());
        assert_eq!(
            seen(&mut app),
            "ACTIONBAR_UPDATE_USABLE SPELL_UPDATE_USABLE SPELL_UPDATE_USABLE "
        );
    }

    /// A thrown or wand subclass (`ItemSubClass` flags `0x10`) needs no ammo on the button
    /// (`0x809540`): the bow lights it with the catalog resource and greys it without.
    #[test]
    fn the_thrown_or_wand_button_needs_no_ammo() {
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE,
            FIELD_PLAYER_INV_SLOT_HEAD,
        };
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let sub_classes = benilla_formats::load_item_sub_classes(&mut chain).expect("subclasses");
        let subclass = (0..32)
            .find(|&s| sub_classes.flags(2, s) & 0x10 != 0)
            .expect("a weapon subclass flagged 0x10");
        const SPELL: u32 = 5002;
        const BOW: u32 = 3002;
        const BOW_GUID: u64 = 0x4000_0000_0000_00c0;
        let rows = vec![(
            SPELL,
            SpellDisplay {
                attributes: 0x2,
                equipped_item_class: 2,
                equipped_item_subclass_mask: 1 << subclass,
                ..Default::default()
            },
        )];
        let ranged_slot = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        let fields = [
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_POWER1, 500),
            (ranged_slot, BOW_GUID as u32),
            (ranged_slot + 1, (BOW_GUID >> 32) as u32),
        ];
        let mut world = world(rows, &[SPELL], &fields);
        world.insert_resource(crate::windows::items::ItemSubClasses(sub_classes));
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                benilla_protocol::messages::ActionButton {
                    slot: 0,
                    action: SPELL,
                    kind: ACTION_KIND_SPELL,
                },
            );
        crate::items::test_spawn_item(
            &mut world,
            BOW_GUID,
            benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x2),
                (FIELD_OBJECT_ENTRY, BOW),
                (FIELD_ITEM_DURABILITY, 45),
                (FIELD_ITEM_MAXDURABILITY, 45),
            ]),
            false,
        );
        {
            let mut items = world.resource_mut::<Items>();
            let mut bow = crate::items::test_template("Wand");
            bow.class = 2;
            bow.subclass = subclass;
            bow.ammo_type = 2;
            items.insert_template(BOW, Some(bow));
        }
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        displays.item_dbc.insert(
            BOW,
            benilla_formats::ItemDbcRow {
                class: 2,
                subclass: subclass as u8,
                ..Default::default()
            },
        );
        world.insert_resource(displays);
        let usable = |world: &mut World| {
            step(Pass::Bar)(world);
            let fired = fired(world);
            (
                world.resource::<UsableCaches>().slots[0].usable,
                fired.contains(&"ACTIONBAR_UPDATE_USABLE"),
            )
        };
        let (up, fired) = usable(&mut world);
        assert!(up && fired, "a flagged subclass needs no ammo");
        world.remove_resource::<crate::windows::items::ItemSubClasses>();
        let (up, fired) = usable(&mut world);
        assert!(!up && fired, "without the catalog the ammo leg greys it");
    }

    /// The ammo search reads class and subclass from `Item.dbc` (`0x707220`, `0x707250`): a carried
    /// selected arrow with its row and no template lights the button; without the row it greys.
    #[test]
    fn the_ammo_button_reads_the_arrow_dbc_row_not_its_template() {
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE,
            FIELD_PLAYER_AMMO_ID, FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
        };
        const SPELL: u32 = 5003;
        const BOW: u32 = 3003;
        const AMMO: u32 = 2512;
        const BOW_GUID: u64 = 0x4000_0000_0000_00c1;
        const ARROW_GUID: u64 = 0x4000_0000_0000_00a2;
        let rows = vec![(
            SPELL,
            SpellDisplay {
                attributes: 0x2,
                equipped_item_class: 2,
                equipped_item_subclass_mask: 1 << 2,
                ..Default::default()
            },
        )];
        let ranged_slot = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        let fields = [
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_POWER1, 500),
            (ranged_slot, BOW_GUID as u32),
            (ranged_slot + 1, (BOW_GUID >> 32) as u32),
            (FIELD_PLAYER_PACK_SLOT_1, ARROW_GUID as u32),
            (FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROW_GUID >> 32) as u32),
            (FIELD_PLAYER_AMMO_ID, AMMO),
        ];
        let mut world = world(rows, &[SPELL], &fields);
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                benilla_protocol::messages::ActionButton {
                    slot: 0,
                    action: SPELL,
                    kind: ACTION_KIND_SPELL,
                },
            );
        crate::items::test_spawn_item(
            &mut world,
            BOW_GUID,
            benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x2),
                (FIELD_OBJECT_ENTRY, BOW),
                (FIELD_ITEM_DURABILITY, 45),
                (FIELD_ITEM_MAXDURABILITY, 45),
            ]),
            false,
        );
        crate::items::test_spawn_item(
            &mut world,
            ARROW_GUID,
            benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x2),
                (FIELD_OBJECT_ENTRY, AMMO),
            ]),
            false,
        );
        {
            let mut items = world.resource_mut::<Items>();
            let mut bow = crate::items::test_template("Bow");
            bow.class = 2;
            bow.subclass = 2;
            bow.ammo_type = 2;
            items.insert_template(BOW, Some(bow));
        }
        let displays = |row: bool| {
            let mut d = crate::units::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
            );
            d.item_dbc.insert(
                BOW,
                benilla_formats::ItemDbcRow {
                    class: 2,
                    subclass: 2,
                    ..Default::default()
                },
            );
            if row {
                d.item_dbc.insert(
                    AMMO,
                    benilla_formats::ItemDbcRow {
                        class: 6,
                        subclass: 2,
                        ..Default::default()
                    },
                );
            }
            d
        };
        world.insert_resource(displays(true));
        step(Pass::Bar)(&mut world);
        assert!(
            world.resource::<UsableCaches>().slots[0].usable,
            "the carried arrow's Item.dbc row passes without its template"
        );
        world.insert_resource(displays(false));
        step(Pass::Bar)(&mut world);
        assert!(
            !world.resource::<UsableCaches>().slots[0].usable,
            "without the Item.dbc row the ammo search fails"
        );
    }
}
