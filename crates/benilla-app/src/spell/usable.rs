//! The usable walk, the reference's usability check: the ordered gates behind `IsUsableAction`'s
//! grey tint. Any tripped gate answers `(usable, oom) = (false, false)`; only the power leg, the
//! last, sets `notEnoughMana`.
//!
//! Built: legs 1-12 of `0x80b5d0` through power (`0x5a8e40`), including ExcludeCasterAuraState and the aura-262 waiver (`0x72aaf0`) every aura leg asks.
//!
//! Built too: the player-flag gates ahead of the dead leg (`0x80b5fa`), and between it and the
//! token check the map legs (`0x80b668`) and the no-control leg (`0x80b6d6`).
//!
//! Built too: the water legs before the place legs (`0x80bba1`-`0x80bbea`), on the caster's swim
//! status bit, for our own body; a pet's bit is not kept, so its walk passes them.
//!
//! Not built, each answering usable: leg 2's caster aura-immunity helpers, leg 4's `AttributesEx3`
//! sub-conditions, the pet-actions check between the cooldown fold and the water legs
//! (`0x80bb71`), and the legs after the place legs (the battleground-only `AttributesExC & 0x800`
//! and not-in-raid `AttributesExF & 0x800` map tests).

use benilla_protocol::messages::{ItemInfo, ItemUseSpell};

use benilla_formats::{
    SpellDisplay, ATTR_CASTABLE_WHILE_DEAD, ATTR_NOT_IN_COMBAT, ATTR_ONLY_STEALTHED,
    SPELL_EFFECT_TRADE_SKILL,
};

use crate::items::Items;
use crate::net::Objects;
use crate::spell::Cooldowns;
use crate::spell::{SpellModifiers, OP_COST};
use crate::target::{can_assist, can_attack, Factions};
use crate::windows::battlefield::INSTANCE_TYPE_ARENA;
use benilla_session::net::{NetCommands, ObjectStore, Reputations};

use crate::windows::action::{Spells, SpellsAt};

/// Leg 8's caster unit flag.
use crate::player::UNIT_FLAG_IN_COMBAT;
/// The no-control leg's taxi pass (`0x80b792`).
use crate::player::UNIT_FLAG_TAXI_FLIGHT;

/// `PLAYER_FLAGS & 0x1000000` refuses attacks and restricted abilities (`0x80b628`).
use crate::spell::auto_combat::PLAYER_FLAGS_LOCKED_OUT;
/// `PLAYER_FLAGS & 0x800000` refuses all but attacks (`0x80b648`).
const PLAYER_FLAGS_ATTACKS_ONLY: u32 = 0x0080_0000;
/// `Attributes` bit 1, which makes a spell an attack beside effect 78 (`0x80b60e`).
const ATTR_ATTACK: u32 = 0x2;

/// `AttributesEx4` bit 16: refused in an arena (`0x80b6bb`).
const ATTR_EX4_NOT_IN_ARENA: u32 = 0x0001_0000;
/// `AttributesEx4` bit 17: passes the whole arena leg, cooldowns included (`0x80b6a4`).
const ATTR_EX4_ARENA_EXEMPT: u32 = 0x0002_0000;
/// `AttributesEx6` bit 1: refused on any map but an arena (`0x80b6cc`).
const ATTR_EX6_ONLY_IN_ARENA: u32 = 0x2;
/// The longest cooldown usable in an arena, spell or item (`0x80b6ac`, `0x5a9f03`), signed, strict.
const ARENA_COOLDOWN_CAP_MS: i32 = 900_000;

/// `UNIT_FIELD_FLAGS` bits 23 and 22 (`0x80b6fa`, `0x80b737`).
pub(crate) const UNIT_FLAG_FLEEING: u32 = 0x0080_0000;
pub(crate) const UNIT_FLAG_CONFUSED: u32 = 0x0040_0000;
/// `AttributesEx5`: usable while feared, confused (`0x80b708`, `0x80b73f`).
pub(crate) const ATTR_EX5_USABLE_WHILE_FEARED: u32 = 0x0002_0000;
pub(crate) const ATTR_EX5_USABLE_WHILE_CONFUSED: u32 = 0x0004_0000;
/// `Attributes` bit 24: castable mounted, and so on a taxi without control (`0x80b79a`).
const ATTR_CASTABLE_WHILE_MOUNTED: u32 = 0x0100_0000;
/// The aura types the no-control leg asks the spell to cancel (`0x80b713`, `0x80b74a`), and the
/// charm's three (`0x8046c0`).
const SPELL_AURA_MOD_CONFUSE: u32 = 5;
const SPELL_AURA_MOD_FEAR: u32 = 7;
const CHARM_AURAS: [u32; 3] = [6, 177, 2];

/// `UNIT_FIELD_FLAGS` bit 5: the player is in preparation (`0x800d73`).
const UNIT_FLAG_PREPARATION: u32 = 0x20;
/// `AttributesEx5` bit 1: the spell waives its reagents during preparation (`0x800d7e`).
const ATTR_EX5_PREPARATION_REAGENTS: u32 = 0x2;

/// `0x800d60`: whether `player` casts `d` without its reagents. Preparation holds when the
/// player's `UNIT_FIELD_FLAGS` bit `0x20` (`0x800d73`) meets the spell's `AttributesEx5` bit
/// `0x2` (`0x800d7e`); else the class mask holds when the spell's nonzero `SpellFamilyName` is the
/// player's class family (`0x800d89`-`0x800d99`) and any of its three `SpellFamilyFlags` words
/// shares a bit with the matching `PLAYER_NO_REAGENT_COST` word (`0x800d9b`-`0x800dc2`).
pub(crate) fn has_no_reagent_cost(
    d: &SpellDisplay,
    player: &ObjectStore,
    spell_mods: &SpellModifiers,
) -> bool {
    if player.0.unit_flags() & UNIT_FLAG_PREPARATION != 0
        && d.attributes_ex5 & ATTR_EX5_PREPARATION_REAGENTS != 0
    {
        return true;
    }
    if d.spell_family == 0 || d.spell_family != spell_mods.class_family() {
        return false;
    }
    let words = player.0.player_no_reagent_cost();
    (0..3).any(|i| ((d.spell_family_flags >> (32 * i)) as u32) & words[i] != 0)
}

/// `Attributes` bit 19: the cost of a non-player caster scales by level (`0x8014da`).
const ATTR_LEVEL_SCALED_COST: u32 = 0x0008_0000;
/// `AttributesEx4` bit 10: the cost adds the weapon term (`0x801371`).
const ATTR_EX4_WEAPON_SPEED_COST: u32 = 0x0000_0400;
/// The weapon term's speed with no usable weapon on an armed hand (`0x801445`).
const UNARMED_COST_SPEED: u32 = 2000;
/// `ITEM_FIELD_FLAGS` bit `0x8`: a broken item carrying it still passes the held-item test (`0x6d71ab`).
const ITEM_FLAG_BREAK_IGNORED: u32 = 0x0000_0008;

/// `Attributes` bits 14 and 15, the place legs' first pair: indoors only and outdoors only, tested
/// against the caster's outdoors test (`0x71b7f0`).
pub(crate) const ATTR_INDOORS_ONLY: u32 = 0x0000_4000;
pub(crate) const ATTR_OUTDOORS_ONLY: u32 = 0x0000_8000;
/// `AttributesExD` bit 26: only in a flyable zone (the flying mounts and flight forms), tested
/// against the flyable-zone test, continent leg on (`0x7261b0`).
pub(crate) const ATTR_EX4_ONLY_FLYABLE_ZONE: u32 = 0x0400_0000;
/// Cold Weather Flying, which the flyable-zone test's continent leg (`0x7261b0`) asks a player to
/// know on map 571.
pub(crate) const COLD_WEATHER_FLYING: u32 = 54197;
/// Northrend, the one map the continent leg names.
const NORTHREND: u32 = 571;

/// Where the caster stands, for the walk's place legs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UsablePlace {
    /// The outdoors test (`0x71b7f0`).
    pub(crate) outdoors: bool,
    /// The flyable-zone test, continent leg on (`0x7261b0`).
    pub(crate) flyable_zone: bool,
}

/// What the place legs read: the player's place ([`crate::game_world::area::PlayerPlace`]) and the
/// map.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UsablePlaceFeed<'w> {
    place: Option<bevy::prelude::Res<'w, crate::game_world::area::PlayerPlace>>,
    map: Option<bevy::prelude::Res<'w, benilla_world::world_map::CurrentMap>>,
}

impl UsablePlace {
    /// The place of a caster standing at `place` on `map`. `cold_weather_flying` is whether a
    /// player's book holds it, `None` for a caster that is not a player.
    ///
    /// Flyable is the area test (`0x51a1d0`: the area's flag `0x400` without `0x20000000`, and no
    /// area row is not flyable), then for a player on map 571 Cold Weather Flying. The outdoors
    /// test (`0x71b7f0`) reads the caster's own world object; for a pet ours stands in the
    /// player's verdict, the one place the client classifies.
    pub(crate) fn of(
        place: Option<&crate::game_world::area::PlayerPlace>,
        map: Option<u32>,
        cold_weather_flying: Option<bool>,
    ) -> UsablePlace {
        let flyable_area = place.is_some_and(|p| p.flyable_area);
        let continent = map != Some(NORTHREND) || cold_weather_flying.unwrap_or(true);
        UsablePlace {
            outdoors: !place.is_some_and(|p| p.indoors),
            flyable_zone: flyable_area && continent,
        }
    }
}

impl UsablePlaceFeed<'_> {
    /// The active player's place, `knows_cold_weather_flying` from its book.
    pub(crate) fn player(&self, knows_cold_weather_flying: bool) -> UsablePlace {
        UsablePlace::of(
            self.place.as_deref(),
            self.map.as_deref().map(|m| m.0),
            Some(knows_cold_weather_flying),
        )
    }
}

/// The implicit targets (`EffectImplicitTargetA[0]`) leg 10's relation checks read (`0x80b5d0`):
/// 6 asks the attack check; 21 the assist check; 35, 57 and 61 the assist check and a party test.
/// The four friendly ones also send an unassistable target to the active player under
/// `autoSelfCast`.
const IMPLICIT_TARGET_ENEMY: u32 = 6;
const IMPLICIT_TARGET_FRIEND: u32 = 21;
const IMPLICIT_TARGET_PARTY_ONLY: u32 = 35;
const IMPLICIT_TARGET_PARTY: u32 = 57;
const IMPLICIT_TARGET_PARTY_CLASS: u32 = 61;

/// `UNIT_FLAG` bit 3, which both sides of the party tests need (`0x718ca0`, `0x718d70`).
const UNIT_FLAG_PVP_ATTACKABLE: u32 = 0x8;
/// The creature type flag the party-or-raid test passes outright (`0x718d70`).
const CREATURE_TYPE_FLAG_PARTY_UNIT: u32 = 0x0400_0000;

/// Resolves a unit's descriptor store and aura table by guid for the controller (`0x718b70`) and creator (`0x72aaf0`) walks.
pub(crate) trait UnitStoreLookup {
    fn store(&self, guid: u64) -> Option<&ObjectStore>;
    /// The unit's live aura table by guid, `None` when it holds none.
    fn auras(&self, _guid: u64) -> Option<&crate::units::unit_auras::UnitAuras> {
        None
    }
}

/// The active player as leg 10 reads it: `autoSelfCast`'s fallback unit, whoever casts.
#[derive(Clone, Copy, Default)]
pub(crate) struct ActivePlayer<'a> {
    pub(crate) store: Option<&'a ObjectStore>,
    pub(crate) auras: Option<&'a crate::units::unit_auras::UnitAuras>,
}

/// Everything the walk reads besides the spell. `target_store` is the current target's (not an
/// explicit cast target).
pub(crate) struct UsableCtx<'a> {
    pub(crate) store: &'a ObjectStore,
    pub(crate) target_store: Option<&'a ObjectStore>,
    pub(crate) factions: Option<&'a Factions>,
    pub(crate) reputations: &'a Reputations,
    /// The group, for the reaction's party rung.
    pub(crate) party: &'a dyn crate::target::GroupMembers,
    pub(crate) cooldowns: &'a Cooldowns,
    /// The talent spell-modifier tables leg 12's cost goes through.
    pub(crate) spell_mods: &'a SpellModifiers,
    /// The power cost's live inputs (the totem branch's bar and catalog), borrowed once per walk.
    pub(crate) cost: PowerCostCtx<'a>,
    pub(crate) predicted: Predicted,
    /// Every carried entry's count for the frame ([`crate::windows::items::carried_counts`]).
    pub(crate) carried: &'a std::collections::HashMap<u32, u32>,
    /// `TotemCategory.dbc`, for leg 3's tool categories (`0x80923a`); absent without the table.
    pub(crate) tool_categories: Option<&'a benilla_formats::TotemCategoryCatalog>,
    /// `ItemSubClass.dbc`, the equipped-item ammo leg's subclass flags (`0x809540`).
    pub(crate) sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
    /// `Item.dbc` rows by entry, the ammo search's class and subclass (`0x707220`, `0x707250`).
    pub(crate) item_dbc: Option<&'a std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
    /// The carried items' `TotemCategory` ids (`0x80923a`), for leg 3's tool leg.
    pub(crate) carried_tools: &'a [u32],
    /// The rune table and costs leg 12 reads for a rune spell; `None` when the caster is not the
    /// active player, which the power check refuses (`0x80182d`).
    pub(crate) runes: Option<RuneCheck<'a>>,
    /// The caster's combo points on the current target: [`super::ComboPoints`]' player bank, or
    /// the pet's for the pet (`GetComboPoints(target)` with the target 0, `0x513920`, `0x5d3520`).
    pub(crate) combo_points: u8,
    /// The auto-unshift check (`0x71b130`): a spell its form refuses stays usable when it passes.
    pub(crate) auto_unshift: bool,
    /// The caster's and the current target's aura tables, for the aura-spell legs (`0x80b5d0`);
    /// a unit with no table passes them.
    pub(crate) self_auras: Option<&'a crate::units::unit_auras::UnitAuras>,
    pub(crate) target_auras: Option<&'a crate::units::unit_auras::UnitAuras>,
    /// Where the caster stands, for the place legs.
    pub(crate) place: UsablePlace,
    /// The current map's `Map.dbc` `InstanceType`; `None` without a row, which passes the map legs.
    pub(crate) instance_type: Option<u32>,
    /// The current map's difficulty, at which the aura-spell legs read their spells (`0x802850`).
    pub(crate) difficulty: Option<u32>,
    /// The client-control flag (`0xbcfb8c`, [`crate::net::ControlFlag`]).
    pub(crate) has_control: bool,
    /// The walk's ignore-control argument, which the pet bar's slot alone passes (`0x5d4122`).
    pub(crate) ignore_control: bool,
    /// The caster's swim status, bit `0x200000` of `[unit+0xa30]`, which the water legs read
    /// (`0x80bbc6`, `0x80bbe4`): ours [`crate::player::Player::swim_status`]. `None` for a caster
    /// whose bit we do not keep (a pet): the legs pass.
    pub(crate) swim_status: Option<bool>,
    /// `autoSelfCast`, which sends leg 10 to [`Self::active_player`].
    pub(crate) auto_self_cast: bool,
    /// The active player, the caster too unless the pet casts.
    pub(crate) active_player: ActivePlayer<'a>,
    /// The creature cache, for the template flags the assist check and the party test read.
    pub(crate) names: Option<&'a crate::units::names::NameCache>,
    /// Unit store lookup by guid, for the controller walk (`0x718b70`).
    pub(crate) unit_store: Option<&'a dyn UnitStoreLookup>,
}

/// Leg 10 of `0x80b5d0`, entered when the spell names any of `TargetAuraState`,
/// `ExcludeTargetAuraState`, `TargetAuraSpell` or `ExcludeTargetAuraSpell`: the unit is the
/// current target; under `autoSelfCast` it becomes the active player when there is none, or when a
/// friendly implicit target (21, 35, 57, 61) cannot be assisted. On a unit, the four aura tests,
/// then the relation checks; with none, only a required state or aura fails.
fn target_legs_met(d: &SpellDisplay, spells: SpellsAt, ctx: &UsableCtx) -> bool {
    let wants_aura = spells.for_difficulty(d.target_aura_spell);
    let bars_aura = spells.for_difficulty(d.exclude_target_aura_spell);
    if d.target_aura_state == 0
        && d.exclude_target_aura_state == 0
        && wants_aura == 0
        && bars_aura == 0
    {
        return true;
    }
    let assists = |unit: &ObjectStore| {
        can_assist(
            Some(unit),
            ctx.factions,
            ctx.reputations,
            ctx.party,
            Some(ctx.store),
            ctx.names,
        )
    };
    let friendly_implicit = matches!(
        d.implicit_target_a1,
        IMPLICIT_TARGET_FRIEND
            | IMPLICIT_TARGET_PARTY_ONLY
            | IMPLICIT_TARGET_PARTY
            | IMPLICIT_TARGET_PARTY_CLASS
    );
    let mut unit = ctx.target_store.map(|s| (s, ctx.target_auras));
    if ctx.auto_self_cast && unit.is_none_or(|(t, _)| friendly_implicit && !assists(t)) {
        unit = ctx
            .active_player
            .store
            .map(|s| (s, ctx.active_player.auras));
    }
    let Some((unit, auras)) = unit else {
        return d.target_aura_state == 0 && wants_aura == 0;
    };
    let state = unit.0.unit_aura_state();
    if d.target_aura_state != 0
        && !holds_aura_state(state, d.target_aura_state)
        && !aura_262_waived(ctx, &spells, d)
    {
        return false;
    }
    if d.exclude_target_aura_state != 0
        && holds_aura_state(state, d.exclude_target_aura_state)
        && !aura_262_waived(ctx, &spells, d)
    {
        return false;
    }
    if !target_aura_spells_met(d, spells, auras, || aura_262_waived(ctx, &spells, d)) {
        return false;
    }
    match d.implicit_target_a1 {
        IMPLICIT_TARGET_ENEMY => can_attack(
            Some(unit),
            ctx.factions,
            ctx.reputations,
            ctx.party,
            Some(ctx.store),
        ),
        IMPLICIT_TARGET_FRIEND => assists(unit),
        IMPLICIT_TARGET_PARTY_ONLY => in_group(ctx, unit, false) && assists(unit),
        IMPLICIT_TARGET_PARTY | IMPLICIT_TARGET_PARTY_CLASS => {
            in_group(ctx, unit, true) && assists(unit)
        }
        _ => true,
    }
}

/// [`group_test`] from the walk's caster toward `unit`.
fn in_group(ctx: &UsableCtx, unit: &ObjectStore, raid: bool) -> bool {
    let active = ctx.active_player.store.and_then(|p| p.0.object_guid());
    group_test(
        ctx.store,
        unit,
        raid,
        ctx.names,
        ctx.party,
        ctx.unit_store,
        active,
    )
}

/// The party-only test (`0x718ca0`, `raid == false`) and party-or-raid test (`0x718d70`,
/// `raid == true`) from `caster` toward `unit`: the same unit, or (for `0x718d70`) a creature
/// with the party-unit type flag, else both carry `UNIT_FLAG` `0x8` and one side's controlling
/// player (`0x718b70`) is the active player with the other's in the party (`0x5129f0`) or group
/// (`0x512a00`).
pub(crate) fn group_test(
    caster: &ObjectStore,
    unit: &ObjectStore,
    raid: bool,
    names: Option<&crate::units::names::NameCache>,
    party: &dyn crate::target::GroupMembers,
    lookup: Option<&dyn UnitStoreLookup>,
    active: Option<u64>,
) -> bool {
    let (me, them) = (caster.0.object_guid(), unit.0.object_guid());
    if me.is_some() && me == them {
        return true;
    }
    if raid {
        let type_flags = unit
            .0
            .object_entry()
            .filter(|_| {
                unit.0.object_type() != Some(benilla_protocol::messages::ObjectType::Player)
            })
            .and_then(|e| names?.creature_record(e))
            .map_or(0, |r| r.type_flags);
        if type_flags & CREATURE_TYPE_FLAG_PARTY_UNIT != 0 {
            return true;
        }
    }
    if caster.0.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE == 0
        || unit.0.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE == 0
    {
        return false;
    }
    let (Some(mine), Some(theirs)) = (controller(caster, lookup), controller(unit, lookup)) else {
        return false;
    };
    // `0x52c680` counts the active player as a member, so our own pet passes even outside a group.
    let member = |guid: u64| {
        Some(guid) == active
            || if raid {
                party.is_member(guid)
            } else {
                party.is_party_slot(guid)
            }
    };
    (Some(mine) == active && member(theirs)) || (Some(theirs) == active && member(mine))
}

/// The controlling player's guid (`0x718b70`): resolves charmer or creator up to two hops and
/// requires a player (`ObjectType::Player`).
fn controller(unit: &ObjectStore, lookup: Option<&dyn UnitStoreLookup>) -> Option<u64> {
    let owner = |s: &ObjectStore| {
        s.0.unit_charmed_by()
            .filter(|&g| g != 0)
            .or_else(|| s.0.unit_created_by().filter(|&g| g != 0))
    };
    let is_player =
        |s: &ObjectStore| s.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player);
    let mut cur = match owner(unit) {
        Some(g) => lookup?.store(g)?,
        None => unit,
    };
    if !is_player(cur) {
        cur = lookup?.store(owner(cur)?)?;
        if !is_player(cur) {
            return None;
        }
    }
    cur.0.object_guid().filter(|&g| g != 0)
}

/// Whether an aura table holds `id` (`0x7282a0`'s walk).
pub(crate) fn has_aura(table: &crate::units::unit_auras::UnitAuras, id: u32) -> bool {
    table.iter().any(|a| a.spell_id == id)
}

/// `0x716160`: bit `state - 1` of `UNIT_FIELD_AURASTATE`.
pub(crate) fn holds_aura_state(aura_state: u32, state: u32) -> bool {
    state != 0 && aura_state & 1u32.wrapping_shl(state.wrapping_sub(1)) != 0
}

/// `0x72aaf0`: the caster's aura-262 waiver for `d` on the last unit of its `UNIT_FIELD_CREATEDBY` chain.
fn aura_262_waived(ctx: &UsableCtx, spells: &Spells, d: &SpellDisplay) -> bool {
    let unit = |guid: u64| -> Option<(&ObjectStore, Option<&crate::units::unit_auras::UnitAuras>)> {
        let lookup = ctx.unit_store?;
        let store = lookup.store(guid)?;
        store.0.is_unit().then(|| (store, lookup.auras(guid)))
    };
    super::aura_waiver::waives_aura_state((ctx.store, ctx.self_auras), unit, &spells.catalog, d)
}

/// The caster's aura-spell legs (`0x80b934`, `0x80b960`; `0x73a233`, `0x73a27b`), lifted by the aura-262 waiver.
pub(crate) fn caster_aura_spells_met(
    d: &SpellDisplay,
    spells: SpellsAt,
    auras: Option<&crate::units::unit_auras::UnitAuras>,
    mut waived: impl FnMut() -> bool,
) -> bool {
    let need = spells.for_difficulty(d.caster_aura_spell);
    if need != 0 && !auras.is_some_and(|t| has_aura(t, need)) && !waived() {
        return false;
    }
    let bar = spells.for_difficulty(d.exclude_caster_aura_spell);
    if bar != 0 && auras.is_some_and(|t| has_aura(t, bar)) && !waived() {
        return false;
    }
    true
}

/// The target's aura-spell legs, the same two tests with the caller's waiver.
pub(crate) fn target_aura_spells_met(
    d: &SpellDisplay,
    spells: SpellsAt,
    auras: Option<&crate::units::unit_auras::UnitAuras>,
    mut waived: impl FnMut() -> bool,
) -> bool {
    let need = spells.for_difficulty(d.target_aura_spell);
    if need != 0 && !auras.is_some_and(|t| has_aura(t, need)) && !waived() {
        return false;
    }
    let bar = spells.for_difficulty(d.exclude_target_aura_spell);
    if bar != 0 && auras.is_some_and(|t| has_aura(t, bar)) && !waived() {
        return false;
    }
    true
}

/// The player's runes and `SpellRuneCost.dbc`, for [`RuneCheck::has_runes`].
#[derive(Clone, Copy)]
pub(crate) struct RuneCheck<'a> {
    pub(crate) state: &'a benilla_ui::script::RuneState,
    pub(crate) costs: &'a benilla_formats::SpellRuneCostCatalog,
    /// The active player, whose school step the cost percentage takes.
    pub(crate) player: &'a benilla_protocol::ObjectFields,
}

/// `POWER_RUNE`, the power type the power check sends to the rune check (`0x8017fe`).
pub(crate) const POWER_RUNE: u32 = 5;
/// `POWER_HEALTH`, the power type the power check compares against health (`0x8017f9`).
const POWER_HEALTH: i32 = -2;

/// The rune kinds `SpellRuneCost.dbc` charges, then death, which stands in for any (`0x5ee786`).
const RUNE_BLOOD: u8 = 0;
const RUNE_UNHOLY: u8 = 1;
const RUNE_FROST: u8 = 2;
const RUNE_DEATH: u8 = 3;

impl RuneCheck<'_> {
    /// The rune check (`0x5ee5b0`): the school step and spell mod take 100, then each kind's runes.
    pub(crate) fn has_runes(&self, d: &SpellDisplay, mods: &SpellModifiers) -> bool {
        self.shortfall(d, mods).0
    }

    /// [`Self::has_runes`] with its out-parameter: each kind's shortfall (blood, unholy, frost),
    /// then the death runes still missing once ready death runes are counted.
    fn shortfall(&self, d: &SpellDisplay, mods: &SpellModifiers) -> (bool, [i64; 4]) {
        let mut needed = [0i64; 4];
        let pct = mods.apply(d, OP_COST, school_cost(self.player, d, 100));
        if pct == 0 || d.power_type != POWER_RUNE {
            return (true, needed);
        }
        let Some(cost) = self.costs.get(d.rune_cost_id) else {
            return (true, needed);
        };
        let mut missing = 0i64;
        for (kind, need) in [
            (RUNE_BLOOD, cost.blood),
            (RUNE_UNHOLY, cost.unholy),
            (RUNE_FROST, cost.frost),
        ] {
            if need == 0 {
                continue;
            }
            let need = if pct > 100 {
                i64::from(pct) * i64::from(need) / 100
            } else {
                i64::from(need)
            };
            let have = i64::from(self.state.ready_of_kind(kind));
            if have < need {
                missing += need - have;
                needed[usize::from(kind)] = need - have;
            }
        }
        let death = i64::from(self.state.ready_of_kind(RUNE_DEATH));
        if missing == 0 || death >= missing {
            return (true, needed);
        }
        needed[usize::from(RUNE_DEATH)] = missing - death;
        (false, needed)
    }

    /// The rune cooldown (`0x5ee7e0`): when a rune spell lacks runes, the ready time on the
    /// `GetTime` millisecond clock of the last kind it waits for. Each short kind waits for its
    /// first rune back, or its last when two are short; a recharging death rune that comes back
    /// sooner stands in for the latest rune (`0x5ee8c0`-`0x5ee958`).
    pub(crate) fn rune_ready_ms(&self, d: &SpellDisplay, mods: &SpellModifiers) -> Option<u32> {
        self.costs.get(d.rune_cost_id)?;
        let (has, needed) = self.shortfall(d, mods);
        if has {
            return None;
        }
        let st = self.state;
        let not_ready = |i: usize| st.ready & (1 << i) == 0;
        // The rune's recharge time (`0x5ee1f0`): 0 for a ready rune.
        let recharge = |i: usize| if not_ready(i) { st.recharge_ms[i] } else { 0 };
        let later = |t: u32, than: u32| than == 0 || t.wrapping_sub(than) as i32 >= 0;
        let mut times = [0u32; benilla_ui::script::MAX_RUNES];
        let (mut latest, mut latest_at) = (0u32, 0usize);
        for (i, time) in times.iter_mut().enumerate() {
            let kind = usize::from(st.kinds[i]);
            if kind != usize::from(RUNE_DEATH) && needed.get(kind).is_some_and(|&n| n != 0) {
                *time = recharge(i);
                if later(*time, latest) {
                    (latest, latest_at) = (*time, i);
                }
            }
        }
        for i in 0..times.len() {
            if st.kinds[i] != RUNE_DEATH || !not_ready(i) || st.recharge_ms[i] == 0 {
                continue;
            }
            let t = recharge(i);
            if latest == 0 {
                (latest, latest_at) = (t, i);
                times[i] = t;
            } else if t < latest {
                times[latest_at] = t;
                (latest, latest_at) = (0, 0);
                for (j, &time) in times.iter().enumerate() {
                    if st.kinds[j] != RUNE_DEATH && later(time, latest) {
                        (latest, latest_at) = (time, j);
                    }
                }
            }
        }
        // One short: the pair's sooner nonzero time; two short: the later (`0x5ee966`-`0x5ee9ff`).
        let pair = |a: u32, b: u32, need: i64| match need {
            1 if a == 0 => b,
            1 if b == 0 || a < b => a,
            1 => b,
            2 => a.max(b),
            _ => 0,
        };
        let blood = pair(times[0], times[1], needed[0]);
        let unholy = pair(times[2], times[3], needed[1]);
        let frost = pair(times[4], times[5], needed[2]);
        Some(blood.max(unholy).max(frost))
    }
}

/// The search covers equipment indices `0..=22` (the reference's `cmp ebx,0x17; jl`): the 19 worn
/// slots and the four equipped bags.
pub(crate) const EQUIPMENT_SLOTS: u8 = 23;

/// `AttributesEx3`'s hand restrictions, the source of the search's slot mask: `0x400` main hand
/// only (mask `0x8000`), `0x1000000` off hand only (mask `0x10000`).
const ATTR_EX3_MAIN_HAND_ONLY: u32 = 0x0000_0400;
const ATTR_EX3_OFF_HAND_ONLY: u32 = 0x0100_0000;

/// `ITEM_FIELD_FLAGS` bit `0x10`: a worn item carrying it never satisfies the search (`0x6de2db`).
const ITEM_FLAG_DEPRECATED: u32 = 0x0000_0010;

/// `TARGET_FLAG_ITEM` (`Targets`, column 13): the `EquippedItem*` columns describe the clicked
/// item, not the caster's gear, so the search passes.
const TARGET_FLAG_ITEM: u32 = 0x0000_0010;

/// The slot mask from `AttributesEx3` and `Attributes` (`0x809415`-`0x809445`): main-hand-only,
/// else off-hand-only, else the ranged slot for `Attributes & 0x2` when `ranged_rule`, else every
/// slot.
fn hand_mask(d: &SpellDisplay, ranged_rule: bool) -> u32 {
    if d.attributes_ex3 & ATTR_EX3_MAIN_HAND_ONLY != 0 {
        1 << crate::items::EQUIPMENT_SLOT_MAINHAND
    } else if d.attributes_ex3 & ATTR_EX3_OFF_HAND_ONLY != 0 {
        1 << crate::items::EQUIPMENT_SLOT_OFFHAND
    } else if ranged_rule && d.attributes & 0x2 != 0 {
        1 << crate::items::EQUIPMENT_SLOT_RANGED
    } else {
        u32::MAX
    }
}

/// Whether the equipped-item search runs at all for `d`: the reference's short-circuits to "fits"
/// are `EquippedItemClass < 0`, a zero subclass mask (no item required, not a wildcard), and an
/// item-targeting spell.
fn needs_equipped_item(d: &SpellDisplay) -> bool {
    d.equipped_item_class >= 0
        && d.equipped_item_subclass_mask != 0
        && d.targets & TARGET_FLAG_ITEM == 0
}

/// A worn item's fit for the requirement: the reference's two rejects before the class match,
/// deprecated and broken, then class and subclass bit.
fn worn_fits(w: &WornItem, class: u32, subclass_mask: u32) -> bool {
    let broken = w.max_durability.is_some_and(|m| m > 0) && w.durability == Some(0);
    w.flags & ITEM_FLAG_DEPRECATED == 0
        && (w.flags & ITEM_FLAG_BREAK_IGNORED != 0 || !broken)
        && w.class == class
        && w.subclass < 32
        && subclass_mask & (1 << w.subclass) != 0
}

/// The search body over a caller-supplied resolver: the first matching slot in ascending order (`0x6de230`); a slot with no item object is skipped (`0x6de2b4`), `None` no match.
fn equipped_slots_match(
    store: &ObjectStore,
    mask: u32,
    class: u32,
    subclass_mask: u32,
    mut worn: impl FnMut(u64) -> Option<WornItem>,
) -> Option<WornItem> {
    (0..EQUIPMENT_SLOTS)
        .filter(|slot| mask & (1u32 << slot) != 0)
        .find_map(|slot| {
            let guid = store.0.player_inv_slot(slot).unwrap_or(0);
            if guid == 0 {
                return None;
            }
            let w = worn(guid)?;
            worn_fits(&w, class, subclass_mask).then_some(w)
        })
}

/// `0x8093d0` checks the caster's worn items: the matched item, or the shared refusal reason
/// (`0x19`-`0x1b`), including the off-hand half of a main-hand-and-off-hand requirement
/// (`0x8094a3`). `Ok(None)` when the requirement does not apply.
fn equipped_check(
    d: &SpellDisplay,
    store: &ObjectStore,
    mut worn: impl FnMut(u64) -> Option<WornItem>,
    disarmed: u32,
    ranged_rule: bool,
) -> Result<Option<WornItem>, u8> {
    if !needs_equipped_item(d) {
        return Ok(None);
    }
    let class = d.equipped_item_class as u32;
    // The disarm strips each hidden hand from the mask (`0x6de230`).
    let mask = hand_mask(d, ranged_rule) & !disarmed;
    let Some(found) =
        equipped_slots_match(store, mask, class, d.equipped_item_subclass_mask, &mut worn)
    else {
        return Err(equipped_item_reason(d));
    };
    if d.attributes_ex3 & 0x0100_0400 == 0x0100_0400 {
        let off = (1u32 << crate::items::EQUIPMENT_SLOT_OFFHAND) & !disarmed;
        if equipped_slots_match(store, off, class, d.equipped_item_subclass_mask, &mut worn)
            .is_none()
        {
            return Err(0x1b);
        }
    }
    Ok(Some(found))
}

/// [`equipped_check`] for the cast ladder's rung: worn class and subclass from `Item.dbc` (`0x707220`, `0x707250`), never a template; a slot with no item object is skipped (`0x6de2b4`).
pub(crate) fn equipped_check_cached(
    d: &SpellDisplay,
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
    ranged_rule: bool,
) -> Result<Option<WornItem>, u8> {
    let disarmed = crate::items::disarmed_equipment_slots_cached(store, objects, items);
    equipped_check(
        d,
        store,
        |guid| worn_item(guid, objects, item_dbc),
        disarmed,
        ranged_rule,
    )
}

/// [`equipped_check`] for the usable walk and the tooltip's requirement line.
fn equipped_check_full(
    d: &SpellDisplay,
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
    ranged_rule: bool,
) -> Result<Option<WornItem>, u8> {
    let disarmed = crate::items::disarmed_equipment_slots(store, objects, items, commands);
    equipped_check(
        d,
        store,
        |guid| worn_item(guid, objects, item_dbc),
        disarmed,
        ranged_rule,
    )
}

/// The worn item `guid` names: `None` while its object has not streamed (`0x6de2b4`); class and subclass come from its `Item.dbc` row (`0x707220`, `0x707250`), the instance fields from it.
fn worn_item(
    guid: u64,
    objects: &Objects,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
) -> Option<WornItem> {
    let obj = objects.object(guid)?;
    let entry = obj.object_entry().unwrap_or(0);
    let row = item_dbc.and_then(|rows| rows.get(&entry));
    Some(WornItem {
        class: row.map_or(0, |r| u32::from(r.class)),
        subclass: row.map_or(0, |r| u32::from(r.subclass)),
        flags: obj.item_flags().unwrap_or(0),
        durability: obj.item_durability(),
        max_durability: obj.item_max_durability(),
        entry,
    })
}

/// The equipped-item refusal reason, keyed on `AttributesEx3` alone: main-hand-only `0x1a`,
/// off-hand-only `0x1b`, else `0x19`. All three render "Must have a %s equipped" with the item
/// subclass name.
pub(crate) fn equipped_item_reason(d: &SpellDisplay) -> u8 {
    if d.attributes_ex3 & ATTR_EX3_MAIN_HAND_ONLY != 0 {
        0x1a
    } else if d.attributes_ex3 & ATTR_EX3_OFF_HAND_ONLY != 0 {
        0x1b
    } else {
        0x19
    }
}

/// Leg 4, shared with the tooltip's requirement line: does a worn item match `EquippedItemClass` and `EquippedItemSubClassMask`, its class and subclass from `Item.dbc` alone.
pub(crate) fn equipped_item_fits(
    d: &SpellDisplay,
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
) -> bool {
    equipped_check_full(d, store, objects, items, commands, item_dbc, false).is_ok()
}

/// The ammo leg of the equipped-item check (`0x8094f5`-`0x8095ee`): a matched weapon whose
/// `ItemSubClass` flags carry `0x10` (`0x809540`), a template with no ammo type, and an unknown
/// row pass; otherwise the selected ammo id must be carried as a class 6 item of that subclass,
/// else `SPELL_FAILED_NEED_AMMO` (shared `0x2f`).
pub(crate) fn ammo_refusal(
    matched: Option<&WornItem>,
    store: &ObjectStore,
    items: &Items,
    carried: impl Fn(u32) -> bool,
    sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
) -> Option<u8> {
    let w = matched?;
    if sub_classes.is_some_and(|c| c.flags(w.class, w.subclass) & 0x10 != 0) {
        return None;
    }
    let ammo_type = items.template_cached(w.entry)?.ammo_type;
    if ammo_type == 0 {
        return None;
    }
    const ITEM_CLASS_PROJECTILE: u32 = 6;
    let need_ammo = || benilla_protocol::messages::wotlk_cast_fail_shared(0x34);
    let ammo_id = store.0.player_ammo_id().unwrap_or(0);
    if ammo_id == 0 {
        return Some(need_ammo());
    }
    // The search callback (`0x7ffd60`) reads class and subclass through `0x707220`/`0x707250`, `Item.dbc` rows by entry.
    let row = item_dbc.and_then(|rows| rows.get(&ammo_id));
    let matches = row.is_some_and(|r| {
        u32::from(r.class) == ITEM_CLASS_PROJECTILE && u32::from(r.subclass) == ammo_type
    });
    (!matches || !carried(ammo_id)).then(need_ammo)
}

/// One worn item, as the equipped-item search reads it.
pub(crate) struct WornItem {
    pub(crate) class: u32,
    pub(crate) subclass: u32,
    /// The instance's `ITEM_FIELD_FLAGS` word (`[item+0xd4]+0x3c`, `0x6de2bc`).
    pub(crate) flags: u32,
    /// The instance durability pair (`[item+0x114]+0xa0`/`+0xa4`), not the template's.
    pub(crate) durability: Option<u32>,
    pub(crate) max_durability: Option<u32>,
    /// The item's entry, whose template carries the ammo type (`0x809578` reads the record's `+0xf8` word).
    pub(crate) entry: u32,
}

/// The arena leg both item usable tests run, `IsUsableItem`'s (`0x51c51f`-`0x51c5b1`) and the
/// bar's (`0x5a9f03`-`0x5a9f8d`), once the caller knows it stands in an arena (`Map.dbc` instance
/// type 4) and holds the item's cached template: unless the template's flags carry `0x200000`, an
/// item whose charges are negative, or whose cooldown or category cooldown is past 15 minutes
/// (signed, `> 0xdbba0` ms), is refused. `worn` is the worn copy a template with no on-use spell is
/// read through ([`crate::windows::items::worn_use_copy`], `0x5a86b0`): its base charges and
/// cooldowns are the instance's, a use enchant's first (`0x706f40`, `0x707e90`). Without one they
/// are the template's first on-use block's (a spell, trigger 0: `0x706bf0`, `0x706c50`), 0 with
/// none.
pub(crate) fn arena_refuses(
    template: &ItemInfo,
    worn: Option<&benilla_protocol::ObjectFields>,
    enchants: Option<&crate::items::Enchants>,
    spells: Option<&benilla_formats::SpellCatalog>,
) -> bool {
    const ARENA_USABLE: u32 = 0x0020_0000;
    if template.flags & ARENA_USABLE != 0 {
        return false;
    }
    let (charges, cooldown, category_cooldown) = match worn {
        Some(f) => {
            let (cd, cat_cd) =
                crate::items::object_use_cooldowns(f, Some(template), enchants, spells);
            (
                crate::items::object_base_charges(f, Some(template), enchants),
                cd,
                cat_cd,
            )
        }
        // `spells` holds the blocks with a spell, in block order: the first with trigger 0 is the
        // reference's pick, and a block 0 without a spell, or an equip block before the use block,
        // is never read.
        None => template
            .spells
            .iter()
            .find(|s| s.trigger == 0)
            .map_or((0, 0, 0), |s| {
                (s.charges, s.cooldown_ms, s.category_cooldown_ms)
            }),
    };
    charges < 0 || cooldown > ARENA_COOLDOWN_CAP_MS || category_cooldown > ARENA_COOLDOWN_CAP_MS
}

/// The item cooldown test both item usable tests run (`0x80ac10`), `IsUsableItem`'s and the
/// bar's: an on-hold record of the template's first on-use spell keyed with the item `entry` as
/// the reference's `itemId`, or of the item's own category where it has one (the
/// `spellcategory[5]` override), else the spell's. A running cooldown or the GCD never refuses.
pub(crate) fn item_on_hold(
    cooldowns: &crate::spell::Cooldowns,
    catalog: Option<&benilla_formats::SpellCatalog>,
    entry: u32,
    use_spell: &ItemUseSpell,
) -> bool {
    let category = match use_spell.category {
        0 => catalog
            .and_then(|c| c.get(use_spell.spell_id))
            .map_or(0, |d| d.category),
        c => c,
    };
    cooldowns.has_on_hold_record(use_spell.spell_id, entry, category)
}

/// The item arm of the usable compute, gate by gate:
///
/// 1. a held count of 0 answers `(false, false)` (`0x5a9eb4`). The bar passes its slot's count
///    ([`crate::windows::action::slots::item_count`], `0x5a8a60`): a spent charged copy or a use
///    spell short of reagents reads 0 and greys.
/// 2. The item cooldown test answers `(false, false)`. It asks with the item's first on-use spell
///    and the item entry as the key: an on-hold-record test, so a running cooldown or the GCD never
///    greys an item.
/// 3. the item's first on-use spell runs the whole plain-spell walk, [`spell_usable`]. This is
///    where food greys in combat: its rows carry [`ATTR_NOT_IN_COMBAT`], leg 8. With none,
///    `worn_spell`, the use spell of the worn copy's use enchant (`0x5a89b0`, `0x707c60`), runs
///    it; the item cooldown test reads the template only (`0x80ac10`), so it is skipped.
/// 4. an item with neither, or no template yet, is usable.
///
/// A use spell with no catalog row reads grey with `notEnoughMana = 0`. The bar runs
/// [`arena_refuses`] before it.
pub(crate) fn item_usable(
    entry: u32,
    use_spell: Option<&ItemUseSpell>,
    worn_spell: u32,
    held: bool,
    ctx: &UsableCtx,
    spells: Option<&Spells>,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
) -> (bool, bool) {
    if !held {
        return (false, false);
    }
    let spell_id = match use_spell {
        Some(use_spell) => {
            if item_on_hold(ctx.cooldowns, spells.map(|s| &s.catalog), entry, use_spell) {
                return (false, false);
            }
            use_spell.spell_id
        }
        // Gate 4: no use spell, or no template yet.
        None if worn_spell == 0 => return (true, false),
        None => worn_spell,
    };
    let d = spells.and_then(|s| s.catalog.get(spell_id));
    let (Some(d), Some(spells)) = (d, spells) else {
        return (false, false);
    };
    let item_flags = items.template_cached(entry).map_or(0, |t| t.flags);
    spell_usable(
        spell_id, d, spells, ctx, objects, items, commands, item_flags,
    )
}

/// The count a reagent slot needs (`0x80928f`, `0x8092b4`-`0x80931a`): its own count plus one for each reagent-item spell block naming `spell_id` with charges.
pub(crate) fn reagent_required(spell_id: u32, required: u32, entry: u32, items: &Items) -> u32 {
    let extra = items.template_cached(entry).map_or(0, |template| {
        template
            .spells
            .iter()
            .filter(|s| s.spell_id == spell_id && s.charges != 0)
            .count() as u32
    });
    required + extra
}

/// `0x7fcc70`: the abilities `PLAYER_FLAGS & 0x1000000` refuses beside attacks.
fn restricted_ability(d: &SpellDisplay) -> bool {
    d.attributes & 0x404 != 0 || d.attributes_ex & 0x200 != 0 || d.attributes_ex2 & 0x10_0000 != 0
}

/// The map legs (`0x80b668`-`0x80b6d0`): in an arena a cooldown past 15 minutes or
/// [`ATTR_EX4_NOT_IN_ARENA`] refuses, unless exempt; on any other map an arena-only spell does.
fn map_refuses(d: &SpellDisplay, instance_type: u32) -> bool {
    if instance_type != INSTANCE_TYPE_ARENA {
        return d.attributes_ex6 & ATTR_EX6_ONLY_IN_ARENA != 0;
    }
    d.attributes_ex4 & ATTR_EX4_ARENA_EXEMPT == 0
        && (d.recovery_ms as i32 > ARENA_COOLDOWN_CAP_MS
            || d.category_recovery_ms as i32 > ARENA_COOLDOWN_CAP_MS
            || d.attributes_ex4 & ATTR_EX4_NOT_IN_ARENA != 0)
}

/// What the no-control leg (`0x80b6ee`-`0x80b7a7`) passes: a spell that works through, or breaks,
/// the caster's fear, confusion or charm, or one castable on a taxi. A stun has no pass.
fn usable_without_control(d: &SpellDisplay, spells: &Spells, ctx: &UsableCtx) -> bool {
    // `0x804430`: the caster holds an aura of the type and the spell cancels each such effect.
    let cancels = |aura_type: u32| {
        let held = ctx.self_auras.into_iter().flat_map(|t| t.iter());
        benilla_formats::cc_exemption(d, held.map(|a| a.spell_id), aura_type, |id| {
            spells.catalog.get(id)
        })
        .exempt
    };
    let flags = ctx.store.0.unit_flags();
    (flags & UNIT_FLAG_FLEEING != 0
        && (d.attributes_ex5 & ATTR_EX5_USABLE_WHILE_FEARED != 0 || cancels(SPELL_AURA_MOD_FEAR)))
        || (flags & UNIT_FLAG_CONFUSED != 0
            && (d.attributes_ex5 & ATTR_EX5_USABLE_WHILE_CONFUSED != 0
                || cancels(SPELL_AURA_MOD_CONFUSE)))
        || (ctx.store.0.unit_charmed_by().is_some() && CHARM_AURAS.into_iter().any(cancels))
        || (flags & UNIT_FLAG_TAXI_FLIGHT != 0 && d.attributes & ATTR_CASTABLE_WHILE_MOUNTED != 0)
}

/// The walk; returns the `IsUsableAction` pair `(usable, not_enough_mana)`.
pub(crate) fn spell_usable(
    spell_id: u32,
    d: &SpellDisplay,
    spells: &Spells,
    ctx: &UsableCtx,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    // The cast item's template flags, read by the token check's own waiver (`0x80b7b4`); 0 for a plain spell.
    item_flags: u32,
) -> (bool, bool) {
    // Early-out: a tradeskill "spell" is always usable.
    if d.effects[0] == SPELL_EFFECT_TRADE_SKILL {
        return (true, false);
    }
    let active_player = ctx
        .active_player
        .store
        .is_some_and(|p| std::ptr::eq(p, ctx.store));
    // The player-flag gates (`0x80b5fa`-`0x80b64d`), the active player alone.
    if active_player {
        let flags = ctx.store.0.player_flags();
        let attack = d.is_melee_auto_attack() || d.attributes & ATTR_ATTACK != 0;
        let refused = if flags & PLAYER_FLAGS_LOCKED_OUT != 0 {
            attack || restricted_ability(d)
        } else {
            flags & PLAYER_FLAGS_ATTACKS_ONLY != 0 && !attack
        };
        if refused {
            return (false, false);
        }
    }
    // Leg 1: a dead or ghost caster needs the castable-while-dead attribute.
    if ctx.store.0.is_dead_or_ghost() && d.attributes & ATTR_CASTABLE_WHILE_DEAD == 0 {
        return (false, false);
    }
    // The map legs (`0x80b668`-`0x80b6d0`).
    if ctx.instance_type.is_some_and(|t| map_refuses(d, t)) {
        return (false, false);
    }
    // The no-control leg (`0x80b6d6`-`0x80b7a7`).
    if !ctx.has_control && !ctx.ignore_control && !usable_without_control(d, spells, ctx) {
        return (false, false);
    }
    // Leg 3 (`0x80b7c3` -> the token check `0x8091d0`): only the active player needs tokens, and an
    // item whose template flags hold `0x10000000` skips the check whole (`0x80b7b4`); its totems and
    // tool categories stay required, then the reagents are waived when `0x800d60` holds.
    if item_flags & 0x1000_0000 == 0 && active_player {
        let carried = |entry: u32| ctx.carried.get(&entry).copied().unwrap_or(0);
        for &totem in &d.totems {
            if totem != 0 && carried(totem) == 0 {
                return (false, false);
            }
        }
        // `0x809220`-`0x809250`: each required tool category must be covered by a carried tool.
        if let Some(categories) = ctx.tool_categories {
            for &category in &d.totem_categories {
                if category != 0
                    && !categories.covered_by(category, ctx.carried_tools.iter().copied())
                {
                    return (false, false);
                }
            }
        }
        if !has_no_reagent_cost(d, ctx.store, ctx.spell_mods) {
            for &(entry, count) in &d.reagents {
                if entry != 0 && carried(entry) < reagent_required(spell_id, count, entry, items) {
                    return (false, false);
                }
            }
        }
    }
    // Leg 4, the active player alone (`0x80b7db` -> `0x8093d0`): the equipped-item search
    // (`0x809415`-`0x809445`), the off-hand half (`0x8094a3`-`0x8094c3`), then its ammo leg
    // (`0x8094f5`-`0x8095ee`).
    if active_player {
        let Ok(matched) =
            equipped_check_full(d, ctx.store, objects, items, commands, ctx.item_dbc, true)
        else {
            return (false, false);
        };
        if ammo_refusal(
            matched.as_ref(),
            ctx.store,
            items,
            |id| ctx.carried.get(&id).copied().unwrap_or(0) > 0,
            ctx.sub_classes,
            ctx.item_dbc,
        )
        .is_some()
        {
            return (false, false);
        }
    }
    // Leg 5 (`0x80b7eb`-`0x80b857`): a finishing move with no combo points fails, waived for the active player on aura 262 (`0x80b818`), not the pet (`0x80b857`).
    if d.needs_combo_points()
        && ctx.combo_points == 0
        && (!active_player || !aura_262_waived(ctx, spells, d))
    {
        return (false, false);
    }
    // Leg 6, the form check (`0x72bac0`): the form's `SpellShapeshiftForm.dbc` flags decide whether
    // it counts as shapeshifted and whether it refuses every unnamed spell; each of its four
    // refusals passes on an aura of type 275 naming the spell (`0x7283a0`).
    let form = ctx.store.0.unit_shapeshift_form();
    let form_flags = spells.forms.get(&u32::from(form)).map_or(0, |f| f.flags);
    if let Some(refusal) = d.form_refusal(form, form_flags) {
        let waived = super::aura_waiver::ignores_shapeshift(ctx.self_auras, &spells.catalog, d);
        if !waived
            && (matches!(refusal, benilla_formats::FormRefusal::OnlyShapeshift)
                || !ctx.auto_unshift)
        {
            return (false, false);
        }
    }
    // Leg 7 (`0x72bc20`): only-stealthed spells need the CREEP vis flag or an aura of type 275
    // naming the spell (`0x72bc44`).
    if d.attributes & ATTR_ONLY_STEALTHED != 0
        && !ctx.store.0.unit_is_stealthed()
        && !super::aura_waiver::ignores_shapeshift(ctx.self_auras, &spells.catalog, d)
    {
        return (false, false);
    }
    // Leg 8: not-in-combat spells grey under `UNIT_FLAG_IN_COMBAT`, waived by aura 262 (`0x80b8ba`).
    if d.attributes & ATTR_NOT_IN_COMBAT != 0
        && ctx.store.0.unit_flags() & UNIT_FLAG_IN_COMBAT != 0
        && !aura_262_waived(ctx, spells, d)
    {
        return (false, false);
    }
    // Leg 9: the caster's required and excluded aura states (`0x80b8c7`, `0x80b8ee`), waived by aura 262 (`0x80b8e1`, `0x80b908`).
    let caster_state = ctx.store.0.unit_aura_state();
    if d.caster_aura_state != 0
        && !holds_aura_state(caster_state, d.caster_aura_state)
        && !aura_262_waived(ctx, spells, d)
    {
        return (false, false);
    }
    if d.exclude_caster_aura_state != 0
        && holds_aura_state(caster_state, d.exclude_caster_aura_state)
        && !aura_262_waived(ctx, spells, d)
    {
        return (false, false);
    }
    // The caster's aura-spell legs, each through the difficulty's variant.
    let here = spells.at(ctx.difficulty);
    if !caster_aura_spells_met(d, here, ctx.self_auras, || aura_262_waived(ctx, spells, d)) {
        return (false, false);
    }
    if !target_legs_met(d, here, ctx) {
        return (false, false);
    }
    // Leg 11: only a cooldown-on-event spell greys, while its record is on hold; a running cooldown
    // never greys here.
    if d.cooldown_on_event() && ctx.cooldowns.has_on_hold_record(spell_id, 0, d.category) {
        return (false, false);
    }
    // The water legs (`0x80bba1`-`0x80bbea`), the cast's water refusal's two tests on the same
    // spell columns and the same bit (`0x739f7d`): a spell whose `AuraInterruptFlags`, or a
    // channeled one's `ChannelInterruptFlags`, hold `0x100` greys while the caster's swim status is
    // clear (Aquatic Form on land), and one that holds `0x80` while it is set (Travel Form, every
    // mount, food in the water).
    if ctx
        .swim_status
        .is_some_and(|swimming| super::validator::cast_water_refusal(swimming, Some(d)).is_some())
    {
        return (false, false);
    }
    // The place legs (`0x80b5d0`'s tail): an indoors-only spell greys outdoors and an
    // outdoors-only one (every mount) indoors; then a flyable-zone spell (the flying mounts, the
    // flight forms) greys outside a flyable zone, as Dalaran City is (`AreaTable` flag
    // `0x20000000`).
    if d.attributes & (ATTR_INDOORS_ONLY | ATTR_OUTDOORS_ONLY) != 0 {
        let refused = if ctx.place.outdoors {
            ATTR_INDOORS_ONLY
        } else {
            ATTR_OUTDOORS_ONLY
        };
        if d.attributes & refused != 0 {
            return (false, false);
        }
    }
    if d.attributes_ex4 & ATTR_EX4_ONLY_FLYABLE_ZONE != 0 && !ctx.place.flyable_zone {
        return (false, false);
    }
    // Leg 12: power, the only notEnoughMana writer. A rune spell asks the rune table instead of a
    // pool (the power check, `0x801826`).
    let affordable = if d.power_type == POWER_RUNE {
        ctx.runes.is_some_and(|r| r.has_runes(d, ctx.spell_mods))
    } else {
        can_afford(d, ctx.store, ctx.spell_mods, ctx.predicted, &ctx.cost)
    };
    if !affordable {
        return (false, true);
    }
    (true, false)
}

/// The live values the power cost reads past the unit's fields (`0x8012f0`): the active player, the bar its totem branch walks (`0x5a8c30`), the spell tables and the worn items.
#[derive(Clone, Copy)]
pub(crate) struct PowerCostCtx<'a> {
    pub(crate) player: Option<&'a ObjectStore>,
    pub(crate) slots: Option<&'a crate::windows::action::ActionSlots>,
    pub(crate) bound: Option<&'a crate::windows::macros::MacroBoundSpells>,
    pub(crate) pet_bar: Option<&'a crate::windows::pet::PetBar>,
    pub(crate) catalog: Option<&'a benilla_formats::SpellCatalog>,
    pub(crate) skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
    pub(crate) items: Option<&'a Items>,
}

impl<'a> PowerCostCtx<'a> {
    /// No player, action bar, catalog or items: the cost reads its unit's fields alone.
    pub(crate) const NONE: PowerCostCtx<'a> = PowerCostCtx {
        player: None,
        slots: None,
        bound: None,
        pet_bar: None,
        catalog: None,
        skill_lines: None,
        items: None,
    };
}

/// The caster's spell rank over five (`0x801319`), capped at `maxLevel`: a player's skill, ours alone (`0x6dc330`, `0x6dc1e9`), else the unit's level (`0x71aa70`).
pub(crate) fn caster_spell_level(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    ctx: &PowerCostCtx,
) -> u32 {
    if unit.object_type() == Some(benilla_protocol::messages::ObjectType::Player) {
        if let Some(player) = ctx.player.filter(|p| std::ptr::eq(&p.0, unit)) {
            return crate::spell::player_spell_level(
                d,
                d.id,
                Some(player),
                ctx.skill_lines,
                ctx.catalog,
                ctx.items,
            );
        }
        crate::spell::inspect_spell_level(
            d,
            d.id,
            Some(unit),
            ctx.player,
            ctx.skill_lines,
            ctx.catalog,
            ctx.items,
        )
    } else {
        crate::spell::pet_spell_level(d, unit.unit_level())
    }
}

/// `0x80132d`: the rank only scales the per-level term, so a spell without one skips the read.
fn cost_level(d: &SpellDisplay, rank: impl FnOnce() -> u32) -> u32 {
    if d.mana_cost_per_level == 0 {
        0
    } else {
        rank()
    }
}

/// `SPELL_EFFECT_CAST_BUTTON` (97): the effect whose misc values name a totem call's bar slots.
const EFFECT_CAST_BUTTON: u32 = 97;
/// `AttributesEx7` bit `0x20`: the bar slot's spell is a totem the call's cost sums (`0x8015f3`).
const ATTR_EX7_TOTEM_COST: u32 = 0x20;
/// The first totem call bar slot (`0x8015b4`: `+ 0x84`), twelve in all (`0x80158f`, `0x8015a1`).
const TOTEM_SLOT_BASE: u32 = 132;
const TOTEM_SLOT_LIMIT: u32 = 12;

/// The totem branch (`0x80154a`-`0x801632`): each effect 97's `(first, count)` adds the whole cost of every bar slot `132 + first + j` whose spell has `AttributesEx7` `0x20`, uncapped and not de-duplicated.
fn totem_cost(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    cost: i32,
    mods: &SpellModifiers,
    ctx: &PowerCostCtx,
) -> i32 {
    let mut cost = cost;
    for i in 0..3 {
        if d.effects[i] != EFFECT_CAST_BUTTON {
            continue;
        }
        // `first` below 12 and `first + count` to 12 unsigned (`0x80158f`, `0x8015a1`), `count` above 0 signed (`0x8015ac`).
        let first = d.effect_misc_value[i] as u32;
        let count = d.effect_misc_value_b[i];
        if first >= TOTEM_SLOT_LIMIT
            || first.wrapping_add(count as u32) > TOTEM_SLOT_LIMIT
            || count <= 0
        {
            continue;
        }
        for j in 0..count as u32 {
            let slot = (first + j + TOTEM_SLOT_BASE) as u8;
            let spell_id = match ctx.slots {
                Some(slots) => crate::windows::action::slots::cost_slot_spell(
                    slot,
                    slots,
                    ctx.bound,
                    ctx.items,
                    ctx.pet_bar,
                ),
                None => 0,
            };
            // `0x8015c6`/`0x8015ca`: an empty slot and any high nibble skip; `0x8015ef` misses.
            if spell_id == 0 || (spell_id as u32) & 0xf000_0000 != 0 {
                continue;
            }
            let Some(inner) = ctx
                .catalog
                .and_then(|c| c.get(spell_id as u32))
                .filter(|inner| inner.attributes_ex7 & ATTR_EX7_TOTEM_COST != 0)
            else {
                continue;
            };
            let inner_level = cost_level(inner, || caster_spell_level(inner, unit, ctx));
            cost = cost.wrapping_add(power_cost_at(inner, unit, inner_level, mods, ctx) as i32);
        }
    }
    cost
}

/// The power cost (`0x8012f0`) of a cast by `store`, at its own spell rank over five.
pub(crate) fn power_cost(
    d: &SpellDisplay,
    store: &ObjectStore,
    mods: &SpellModifiers,
    ctx: &PowerCostCtx,
) -> u32 {
    let ctx = PowerCostCtx {
        player: Some(store),
        ..*ctx
    };
    let level = cost_level(d, || {
        crate::spell::player_spell_level(
            d,
            d.id,
            Some(store),
            ctx.skill_lines,
            ctx.catalog,
            ctx.items,
        )
    });
    power_cost_at(d, &store.0, level, mods, &ctx)
}

/// The spell's `fint`: `fistp` under the default FPU state, rounding half to even, not truncating.
fn fint(value: f32) -> i32 {
    value.round_ties_even() as i32
}

/// The caster's school step (`0x80145a`-`0x80148b`, `0x5ee61b`-`0x5ee641`) on a cost.
fn school_cost(unit: &benilla_protocol::ObjectFields, d: &SpellDisplay, cost: i32) -> i32 {
    let modified = cost.wrapping_add(unit.unit_power_cost_modifier(d.school_mask)) as f32;
    fint((unit.unit_power_cost_multiplier(d.school_mask) * f64::from(modified)) as f32)
}

/// The weapon term (`0x801371`-`0x801457`): the active player's hand speed / 100.
fn weapon_cost(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    mods: &SpellModifiers,
) -> u32 {
    if d.attributes_ex4 & ATTR_EX4_WEAPON_SPEED_COST == 0 {
        return 0;
    }
    let off_hand = d.attributes_ex3 & ATTR_EX3_OFF_HAND_ONLY != 0;
    mods.weapon_speed(unit.object_guid(), off_hand)
        .map_or(0, |speed| speed / 100)
}

/// The level scale of a non-player caster's level-scaled spell (`0x8014cc`-`0x801539`).
fn npc_scaled_cost(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    mods: &SpellModifiers,
    cost: i32,
) -> i32 {
    if unit.object_type() == Some(benilla_protocol::messages::ObjectType::Player)
        || d.attributes & ATTR_LEVEL_SCALED_COST == 0
        || d.spell_level == 0
    {
        return cost;
    }
    let spell = mods.npc_cost_scaler(d.spell_level);
    let caster = mods.npc_cost_scaler(unit.unit_level().unwrap_or(0));
    if spell > 0.0 && caster > 0.0 {
        fint((f64::from(caster) / f64::from(spell) * f64::from(cost)) as f32)
    } else {
        cost
    }
}

/// [`power_cost`] on `unit`'s fields with the per-level term at `level`, `[vtbl+0x13c]` over 5.
pub(crate) fn power_cost_at(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    level: u32,
    mods: &SpellModifiers,
    ctx: &PowerCostCtx,
) -> u32 {
    let base = match cost_basis(d) {
        CostBasis::None => 0,
        CostBasis::BaseMana => unit.unit_base_mana().unwrap_or(0),
        CostBasis::BaseHealth => unit.unit_base_health().unwrap_or(0),
        CostBasis::Fixed(value) => value,
    };
    let level_delta = i64::from(level) - i64::from(d.base_level);
    let cost = i64::from(d.mana_cost)
        + level_delta * i64::from(d.mana_cost_per_level)
        + i64::from(base) * i64::from(d.mana_cost_pct) / 100
        + i64::from(weapon_cost(d, unit, mods));
    let cost = cost.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let cost = mods.apply(d, OP_COST, school_cost(unit, d, cost));
    let cost = npc_scaled_cost(d, unit, mods, cost);
    // `0x80154a`-`0x801632`: the totem branch runs last, before the final clamp at 0.
    let cost = if unit.object_type() == Some(benilla_protocol::messages::ObjectType::Player)
        && d.effects.contains(&EFFECT_CAST_BUTTON)
    {
        totem_cost(d, unit, cost, mods, ctx)
    } else {
        cost
    };
    u32::try_from(cost).unwrap_or(0)
}

/// The per-second power cost (`0x7ff100`) at the caster's spell level, op 14's percentage on a positive sum alone, truncating (`0x7ff163`-`0x7ff174`).
pub(crate) fn power_cost_per_second_at(d: &SpellDisplay, level: u32, mods: &SpellModifiers) -> i32 {
    let cost = (d.mana_per_second as i32).wrapping_add(
        (d.mana_per_second_per_level as i32)
            .wrapping_mul((level as i32).wrapping_sub(d.base_level as i32)),
    );
    match mods.pct_of(d, OP_COST) {
        Some(pct) if cost > 0 => cost.wrapping_mul(pct) / 100,
        _ => cost,
    }
}

/// The speed the weapon term reads (`0x801396`-`0x801445`): the form's round time, else the hand's.
pub(crate) fn weapon_cost_speed(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    forms: Option<&std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>>,
    off_hand: bool,
) -> u32 {
    let form = u32::from(store.0.unit_shapeshift_form());
    let round_time = forms
        .and_then(|f| f.get(&form))
        .map_or(0, |f| f.combat_round_time);
    if round_time != 0 {
        return round_time;
    }
    let slot = if off_hand {
        crate::items::EQUIPMENT_SLOT_OFFHAND
    } else {
        crate::items::EQUIPMENT_SLOT_MAINHAND
    };
    store
        .0
        .player_inv_slot(slot)
        .filter(|&guid| guid != 0)
        .and_then(|guid| objects.object(guid))
        .filter(|item| held_item_usable(item) && !hand_disarmed(store, objects, items, slot))
        .map_or(UNARMED_COST_SPEED, |item| {
            item.object_entry()
                .and_then(|entry| items.template_cached(entry))
                .map_or(0, |t| t.delay_ms)
        })
}

/// The held-item test (`0x6d71a0`) on the item's own flags and durability.
pub(crate) fn held_item_usable(item: &benilla_protocol::ObjectFields) -> bool {
    let flags = item.item_flags().unwrap_or(0);
    let broken =
        item.item_max_durability().unwrap_or(0) > 0 && item.item_durability().unwrap_or(0) == 0;
    flags & ITEM_FLAG_DEPRECATED == 0 && (flags & ITEM_FLAG_BREAK_IGNORED != 0 || !broken)
}

/// The per-hand disarm test (`0x718fc0`) on equipment `slot`, main or off hand.
fn hand_disarmed(store: &ObjectStore, objects: &Objects, items: &Items, slot: u8) -> bool {
    crate::items::disarmed_equipment_slots_cached(store, objects, items) & (1 << slot) != 0
}

/// What [`power_cost_at`] scales `d`'s percentage cost (`0x71b770`), a jump table on the power type
/// plus 2, on the caster's fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CostBasis {
    /// No percentage, or a type the table sends to 0: the cost reads no unit field.
    None,
    /// Mana: `UNIT_FIELD_BASE_MANA`, unit block `+0x270`.
    BaseMana,
    /// Health (-2): `UNIT_FIELD_BASE_HEALTH`, unit block `+0x274`.
    BaseHealth,
    /// A constant, not the pool: 1000 for rage and runic power, 100 for focus and energy, 1 for
    /// runes.
    Fixed(u32),
}

pub(crate) fn cost_basis(d: &SpellDisplay) -> CostBasis {
    if d.mana_cost_pct == 0 {
        return CostBasis::None;
    }
    match d.power_type as i32 {
        -2 => CostBasis::BaseHealth,
        0 => CostBasis::BaseMana,
        1 | 6 => CostBasis::Fixed(1000),
        2 | 3 => CostBasis::Fixed(100),
        5 => CostBasis::Fixed(1),
        _ => CostBasis::None,
    }
}

/// `predictedHealth` and `predictedPower` as `0x71c2c0` and `0x71c2e0` read them, at every call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Predicted {
    pub(crate) health: bool,
    pub(crate) power: bool,
}

impl Predicted {
    /// Each CVar's integer; a harness without the table reads the registered "1".
    pub(crate) fn read(cvars: Option<&crate::host::cvars::Cvars>) -> Self {
        let on = |name| {
            cvars
                .and_then(|c| c.num(name))
                .is_none_or(|v| v as i32 != 0)
        };
        Self {
            health: on("predictedHealth"),
            power: on("predictedPower"),
        }
    }
}

/// Whether the caster can afford `d`, for leg 12 and the press-path gate (`0x8017e0`): health
/// strictly above the cost for `POWER_HEALTH` (`0x801866`), else the cost at most the pool
/// (`0x80181d`). Runes go to [`RuneCheck`] before this.
pub(crate) fn can_afford(
    d: &SpellDisplay,
    store: &ObjectStore,
    mods: &SpellModifiers,
    predicted: Predicted,
    ctx: &PowerCostCtx,
) -> bool {
    let unit = &store.0;
    let ctx = PowerCostCtx {
        player: Some(store),
        ..*ctx
    };
    let level = cost_level(d, || caster_spell_level(d, unit, &ctx));
    let cost = power_cost_at(d, unit, level, mods, &ctx);
    let health = |on| unit.unit_health_read(on).unwrap_or(0);
    match d.power_type as i32 {
        POWER_HEALTH => cost < health(predicted.health),
        // `0x71c2e0` indexes the pools by type, so -1 lands on the health slot before power 0,
        // predicted or the field, under `predictedPower`.
        -1 => cost <= health(predicted.power),
        ty => cost <= unit.unit_power_read(ty as u8, predicted.power).unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No bar, catalog or items for the costs in these tests.
    const NO_COST: PowerCostCtx<'static> = PowerCostCtx::NONE;
    use benilla_protocol::ObjectFields;

    /// Both CVars at their default.
    const ON: Predicted = Predicted {
        health: true,
        power: true,
    };

    // Field indices, private in the protocol crate: health 22, power1 23, max health 28, flags
    // 46, aurastate 125, bytes_1 138, player flags 190.
    fn player(pairs: &[(u16, u32)]) -> ObjectStore {
        // `UNIT_FLAG_PVP_ATTACKABLE` (bit 3), which every player carries: the attack check picks
        // its arm on that bit for both parties.
        let mut base = vec![
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
            (benilla_protocol::field::FIELD_UNIT_POWER1, 500),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 1 << 3),
        ];
        base.extend_from_slice(pairs);
        ObjectStore(ObjectFields::from_pairs(&base))
    }

    /// The disarm ladder hides one weapon, main hand first, so a dual-wielder still qualifies.
    #[test]
    fn a_disarmed_hand_does_not_satisfy_the_equipped_item_requirement() {
        use crate::items::TestDeps;

        // `PLAYER_FIELD_INV_SLOT_HEAD + 2 * slot` for equipment slots 15 and 16.
        const INV_MAINHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
        const INV_OFFHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 16;
        const DISARMED: u32 = 0x0020_0000;

        // A class-2 weapon requirement.
        let needs_a_weapon = SpellDisplay {
            equipped_item_class: 2,
            // Subclass 7, Sword1H; a zero mask would short-circuit to "fits".
            equipped_item_subclass_mask: 1 << 7,
            ..Default::default()
        };
        let fits = |disarmed: bool, hands: &[(u16, u64)]| {
            let mut deps = TestDeps::new();
            let mut pairs = vec![(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                (1 << 3) | if disarmed { DISARMED } else { 0 },
            )];
            let mut item_dbc = std::collections::HashMap::new();
            for (i, (field, guid)) in hands.iter().enumerate() {
                pairs.push((*field, *guid as u32));
                let entry = 500 + i as u32;
                deps.spawn_item(
                    *guid,
                    ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_OBJECT_ENTRY,
                        entry,
                    )]),
                );
                deps.items.insert_template(
                    entry,
                    Some(benilla_protocol::messages::ItemInfo {
                        class: 2,
                        subclass: 7,
                        ..crate::items::test_template("Sword")
                    }),
                );
                item_dbc.insert(
                    entry,
                    benilla_formats::ItemDbcRow {
                        class: 2,
                        subclass: 7,
                        ..Default::default()
                    },
                );
            }
            let store = ObjectStore(ObjectFields::from_pairs(&pairs));
            deps.with_objects(|objects, items, commands| {
                equipped_item_fits(
                    &needs_a_weapon,
                    &store,
                    objects,
                    items,
                    commands,
                    Some(&item_dbc),
                )
            })
        };

        // Armed.
        assert!(fits(false, &[(INV_MAINHAND, 0x2a)]));
        assert!(!fits(true, &[(INV_MAINHAND, 0x2a)]));
        // Disarmed dual-wielder: only the main hand is hidden.
        assert!(fits(true, &[(INV_MAINHAND, 0x2a), (INV_OFFHAND, 0x2b)]));
        // With an off hand only, the ladder hides that one.
        assert!(!fits(true, &[(INV_OFFHAND, 0x2b)]));
    }

    /// The reference's slot mask and its two rejects, deprecated and broken; both flags read the
    /// item instance's `ITEM_FIELD_FLAGS` (`0x6de2b6`), not the template's.
    #[test]
    fn the_equipped_item_search_masks_by_hand_and_rejects_broken_gear() {
        use crate::items::TestDeps;

        const INV_MAINHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
        const INV_OFFHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 16;
        // `ITEM_FIELD_DURABILITY` / `_MAXDURABILITY`, instance fields.
        const ITEM_DURABILITY: u16 = benilla_protocol::field::FIELD_ITEM_DURABILITY;
        const ITEM_MAX_DURABILITY: u16 = benilla_protocol::field::FIELD_ITEM_MAXDURABILITY;

        let spell = |ex3: u32| SpellDisplay {
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7, // Sword1H; a zero mask short-circuits to "fits"
            attributes_ex3: ex3,
            ..Default::default()
        };
        // `hands`: (inv field, guid, instance flags, template flags, max durability, durability).
        let fits = |d: &SpellDisplay, hands: &[(u16, u64, u32, u32, u32, u32)]| {
            let mut deps = TestDeps::new();
            let mut pairs = vec![(benilla_protocol::field::FIELD_UNIT_FLAGS, 1u32 << 3)];
            let mut item_dbc = std::collections::HashMap::new();
            for (i, (field, guid, flags, template_flags, max_dur, dur)) in hands.iter().enumerate()
            {
                pairs.push((*field, *guid as u32));
                let entry = 500 + i as u32;
                deps.spawn_item(
                    *guid,
                    ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_ENTRY, entry),
                        (benilla_protocol::field::FIELD_ITEM_FLAGS, *flags),
                        (ITEM_DURABILITY, *dur),
                        (ITEM_MAX_DURABILITY, *max_dur),
                    ]),
                );
                deps.items.insert_template(
                    entry,
                    Some(benilla_protocol::messages::ItemInfo {
                        class: 2,
                        subclass: 7,
                        flags: *template_flags,
                        ..crate::items::test_template("Sword")
                    }),
                );
                item_dbc.insert(
                    entry,
                    benilla_formats::ItemDbcRow {
                        class: 2,
                        subclass: 7,
                        ..Default::default()
                    },
                );
            }
            let store = ObjectStore(ObjectFields::from_pairs(&pairs));
            deps.with_objects(|objects, items, commands| {
                equipped_item_fits(d, &store, objects, items, commands, Some(&item_dbc))
            })
        };

        let sound = |field| (field, 0x2au64, 0u32, 0u32, 0u32, 0u32);

        // Hand-agnostic: either hand satisfies it.
        assert!(fits(&spell(0), &[sound(INV_MAINHAND)]));
        assert!(fits(&spell(0), &[sound(INV_OFFHAND)]));
        // Main hand only (`0x400`).
        assert!(fits(
            &spell(ATTR_EX3_MAIN_HAND_ONLY),
            &[sound(INV_MAINHAND)]
        ));
        assert!(!fits(
            &spell(ATTR_EX3_MAIN_HAND_ONLY),
            &[sound(INV_OFFHAND)]
        ));
        // Off hand only (`0x1000000`).
        assert!(fits(&spell(ATTR_EX3_OFF_HAND_ONLY), &[sound(INV_OFFHAND)]));
        assert!(!fits(
            &spell(ATTR_EX3_OFF_HAND_ONLY),
            &[sound(INV_MAINHAND)]
        ));

        // Deprecated, and broken (`MaxDurability > 0 && Durability == 0`).
        assert!(!fits(
            &spell(0),
            &[(INV_MAINHAND, 0x2a, ITEM_FLAG_DEPRECATED, 0, 0, 0)]
        ));
        assert!(!fits(&spell(0), &[(INV_MAINHAND, 0x2a, 0, 0, 45, 0)]));
        // A template flag is not the instance flag the search reads: 0x8 on the template does
        // not spare a broken item, 0x10 on the template does not bar a sound one.
        assert!(!fits(
            &spell(0),
            &[(INV_MAINHAND, 0x2a, 0, ITEM_FLAG_BREAK_IGNORED, 45, 0)]
        ));
        assert!(fits(
            &spell(0),
            &[(INV_MAINHAND, 0x2a, 0, ITEM_FLAG_DEPRECATED, 45, 45)]
        ));
        // The instance's 0x8 spares a broken item and its 0x10 bars a sound one (`0x6de2c1`).
        assert!(fits(
            &spell(0),
            &[(INV_MAINHAND, 0x2a, ITEM_FLAG_BREAK_IGNORED, 0, 45, 0)]
        ));
        assert!(!fits(
            &spell(0),
            &[(INV_MAINHAND, 0x2a, ITEM_FLAG_DEPRECATED, 0, 45, 45)]
        ));
        // Damaged still counts, as does no durability at all.
        assert!(fits(&spell(0), &[(INV_MAINHAND, 0x2a, 0, 0, 45, 12)]));
        assert!(fits(&spell(0), &[(INV_MAINHAND, 0x2a, 0, 0, 0, 0)]));
    }

    /// A main-hand-only ability has nothing left to match once the disarm hides the main hand.
    #[test]
    fn a_main_hand_only_ability_is_dead_while_that_hand_is_disarmed() {
        use crate::items::TestDeps;

        const INV_MAINHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
        const INV_OFFHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 16;
        const DISARMED: u32 = 0x0020_0000;

        let fits = |ex3: u32, disarmed: bool| {
            let mut deps = TestDeps::new();
            let mut pairs = vec![(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                (1 << 3) | if disarmed { DISARMED } else { 0 },
            )];
            let mut item_dbc = std::collections::HashMap::new();
            for (i, field) in [INV_MAINHAND, INV_OFFHAND].iter().enumerate() {
                let guid = 0x2a + i as u64;
                pairs.push((*field, guid as u32));
                let entry = 500 + i as u32;
                deps.spawn_item(
                    guid,
                    ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_OBJECT_ENTRY,
                        entry,
                    )]),
                );
                deps.items.insert_template(
                    entry,
                    Some(benilla_protocol::messages::ItemInfo {
                        class: 2,
                        subclass: 7,
                        ..crate::items::test_template("Sword")
                    }),
                );
                item_dbc.insert(
                    entry,
                    benilla_formats::ItemDbcRow {
                        class: 2,
                        subclass: 7,
                        ..Default::default()
                    },
                );
            }
            let store = ObjectStore(ObjectFields::from_pairs(&pairs));
            deps.with_objects(|objects, items, commands| {
                equipped_item_fits(
                    &SpellDisplay {
                        equipped_item_class: 2,
                        equipped_item_subclass_mask: 1 << 7, // Sword1H
                        attributes_ex3: ex3,
                        ..Default::default()
                    },
                    &store,
                    objects,
                    items,
                    commands,
                    Some(&item_dbc),
                )
            })
        };

        assert!(fits(ATTR_EX3_MAIN_HAND_ONLY, false));
        assert!(fits(ATTR_EX3_OFF_HAND_ONLY, false));
        // Disarmed: the main hand is hidden first.
        assert!(!fits(ATTR_EX3_MAIN_HAND_ONLY, true));
        assert!(fits(ATTR_EX3_OFF_HAND_ONLY, true));
        assert!(fits(0, true));
    }

    #[test]
    fn the_aura_spell_legs_read_the_variant_for_the_difficulty() {
        let (_, table) = crate::units::unit_auras::aura_unit_for_test(&[7, 70]);
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    7,
                    SpellDisplay {
                        difficulty_id: 3,
                        ..Default::default()
                    },
                ),
                (8, SpellDisplay::default()),
            ]
            .into_iter()
            .collect(),
        );
        spells.difficulties =
            benilla_formats::SpellDifficultyCatalog::from_rows([(3, [7, 71, 0, 0])]);
        let need = |id| SpellDisplay {
            caster_aura_spell: id,
            ..Default::default()
        };
        let bar = |id| SpellDisplay {
            exclude_caster_aura_spell: id,
            ..Default::default()
        };
        let t = Some(&table);
        assert!(caster_aura_spells_met(&need(7), spells.at(None), t, || {
            false
        }));
        assert!(!caster_aura_spells_met(
            &need(8),
            spells.at(None),
            t,
            || false
        ));
        assert!(!caster_aura_spells_met(&bar(7), spells.at(None), t, || {
            false
        }));
        assert!(caster_aura_spells_met(&bar(8), spells.at(None), t, || {
            false
        }));
        assert!(
            !caster_aura_spells_met(&need(8), spells.at(None), None, || false),
            "no table holds no aura"
        );
        assert!(
            caster_aura_spells_met(&need(8), spells.at(None), None, || true),
            "the aura-262 waiver lifts it"
        );
        // Heroic turns the required 7 into 71, which the unit does not have.
        assert!(!caster_aura_spells_met(
            &need(7),
            spells.at(Some(1)),
            t,
            || false
        ));
        assert!(caster_aura_spells_met(
            &need(7),
            spells.at(Some(1)),
            t,
            || true
        ));
        let target = SpellDisplay {
            exclude_target_aura_spell: 70,
            ..Default::default()
        };
        assert!(!target_aura_spells_met(
            &target,
            spells.at(Some(1)),
            t,
            || false
        ));
        assert!(target_aura_spells_met(
            &target,
            spells.at(Some(1)),
            t,
            || true
        ));
    }

    fn ctx<'a>(
        store: &'a ObjectStore,
        cooldowns: &'a Cooldowns,
        reputations: &'a Reputations,
        carried: &'a std::collections::HashMap<u32, u32>,
        spell_mods: &'a SpellModifiers,
    ) -> UsableCtx<'a> {
        UsableCtx {
            self_auras: None,
            target_auras: None,
            place: OPEN_SKY,
            swim_status: Some(false),
            instance_type: None,
            difficulty: None,
            has_control: true,
            ignore_control: false,
            store,
            target_store: None,
            factions: None,
            reputations,
            party: &crate::target::NoGroup,
            cooldowns,
            carried,
            tool_categories: None,
            sub_classes: None,
            item_dbc: None,
            carried_tools: &[],
            spell_mods,
            cost: PowerCostCtx::NONE,
            predicted: ON,
            runes: None,
            combo_points: 0,
            auto_unshift: false,
            auto_self_cast: true,
            active_player: ActivePlayer {
                store: Some(store),
                auras: None,
            },
            names: None,
            unit_store: None,
        }
    }

    /// Outdoors in a flyable zone: every place leg passes.
    const OPEN_SKY: UsablePlace = UsablePlace {
        outdoors: true,
        flyable_zone: true,
    };

    fn walk(d: &SpellDisplay, store: &ObjectStore) -> (bool, bool) {
        walk_with_combo(d, store, 0)
    }

    fn walk_with_combo(d: &SpellDisplay, store: &ObjectStore, combo_points: u8) -> (bool, bool) {
        walk_full(d, store, combo_points, false)
    }

    fn walk_full(
        d: &SpellDisplay,
        store: &ObjectStore,
        combo_points: u8,
        auto_unshift: bool,
    ) -> (bool, bool) {
        walk_in(d, store, combo_points, auto_unshift, OPEN_SKY)
    }

    fn walk_in(
        d: &SpellDisplay,
        store: &ObjectStore,
        combo_points: u8,
        auto_unshift: bool,
        place: UsablePlace,
    ) -> (bool, bool) {
        walk_as(d, store, combo_points, auto_unshift, place, Some(false))
    }

    fn walk_as(
        d: &SpellDisplay,
        store: &ObjectStore,
        combo_points: u8,
        auto_unshift: bool,
        place: UsablePlace,
        swim_status: Option<bool>,
    ) -> (bool, bool) {
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spells = Spells::empty_for_tests();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&store.0, &objects);
        let spell_mods = SpellModifiers::default();
        spell_usable(
            1,
            d,
            &spells,
            &UsableCtx {
                combo_points,
                auto_unshift,
                place,
                swim_status,
                ..ctx(store, &cooldowns, &reputations, &carried, &spell_mods)
            },
            &objects,
            &items,
            &commands,
            0,
        )
    }

    /// The water legs (`0x80bba1`-`0x80bbea`) read the caster's swim status bit with the cast's
    /// water refusal's columns: `0x100` in `AuraInterruptFlags`, or in a channeled spell's
    /// `ChannelInterruptFlags`, greys on land; `0x80` greys in the water. A caster whose bit is
    /// not kept passes both.
    #[test]
    fn the_water_legs_read_the_caster_s_swim_status() {
        let me = player(&[]);
        let walk =
            |d: &SpellDisplay, swim_status| walk_as(d, &me, 0, false, OPEN_SKY, swim_status).0;
        // Aquatic Form 1066: AuraInterruptFlags 0x100.
        let aquatic = SpellDisplay {
            aura_interrupt_flags: 0x100,
            ..Default::default()
        };
        assert!(!walk(&aquatic, Some(false)), "Aquatic Form greys on land");
        assert!(walk(&aquatic, Some(true)), "and lights in the water");
        // Travel Form 783 and every mount: 0x80.
        let travel = SpellDisplay {
            aura_interrupt_flags: 0x80,
            ..Default::default()
        };
        assert!(!walk(&travel, Some(true)), "Travel Form greys in the water");
        assert!(walk(&travel, Some(false)), "and lights on land");
        // Fishing ranks 2-4: AttributesEx 0x21004004 (channeled), ChannelInterruptFlags 0x3cac
        // with 0x80.
        let fishing = SpellDisplay {
            channel_interrupt_flags: 0x3cac,
            attributes_ex: 0x2100_4004,
            ..Default::default()
        };
        assert!(
            !walk(&fishing, Some(true)),
            "a channel that the water breaks"
        );
        assert!(walk(&fishing, Some(false)));
        // The channel's flags count only for a channeled spell (`0x80bbb5`, `0x80bbd6`).
        let unchanneled = SpellDisplay {
            channel_interrupt_flags: 0x180,
            ..Default::default()
        };
        assert!(walk(&unchanneled, Some(true)));
        assert!(walk(&unchanneled, Some(false)));
        let channeled_needs_water = SpellDisplay {
            channel_interrupt_flags: 0x100,
            attributes_ex: 0x4,
            ..Default::default()
        };
        assert!(
            !walk(&channeled_needs_water, Some(false)),
            "AttributesEx 0x4 is channeled too"
        );
        assert!(walk(&channeled_needs_water, Some(true)));
        // A pet, whose bit we do not keep.
        assert!(walk(&aquatic, None));
        assert!(walk(&travel, None));
    }

    /// The place legs (`0x80b5d0`'s tail) on the mounts' own rows: Brown Horse (458) and Golden
    /// Gryphon (32235) carry `Attributes 0x10158110`, outdoors only; the gryphon also carries
    /// `AttributesExD 0x04000000`, flyable zone only.
    #[test]
    fn mounts_grey_indoors_and_flying_mounts_outside_a_flyable_zone() {
        let me = player(&[]);
        let mount = |attributes_ex4, mana_cost| SpellDisplay {
            attributes: 0x1015_8110,
            attributes_ex4,
            mana_cost,
            ..Default::default()
        };
        let (horse, gryphon) = (mount(0, 0), mount(ATTR_EX4_ONLY_FLYABLE_ZONE, 0));
        let indoors_only = SpellDisplay {
            attributes: ATTR_INDOORS_ONLY,
            ..Default::default()
        };
        let at = |outdoors, flyable_zone| UsablePlace {
            outdoors,
            flyable_zone,
        };
        let walk = |d: &SpellDisplay, place| walk_in(d, &me, 0, false, place);

        // Krasus' Landing: outdoors and flyable.
        assert_eq!(walk(&horse, at(true, true)), (true, false));
        assert_eq!(walk(&gryphon, at(true, true)), (true, false));
        assert_eq!(walk(&indoors_only, at(true, true)), (false, false));
        // Dalaran City: outdoors, not flyable; the ground mount stays lit.
        assert_eq!(walk(&horse, at(true, false)), (true, false));
        assert_eq!(walk(&gryphon, at(true, false)), (false, false));
        // Indoors: every mount greys, the indoors-only spell lights.
        assert_eq!(walk(&horse, at(false, true)), (false, false));
        assert_eq!(walk(&gryphon, at(false, true)), (false, false));
        assert_eq!(walk(&indoors_only, at(false, false)), (true, false));
        // A spell with neither attribute ignores the place.
        assert_eq!(
            walk(&SpellDisplay::default(), at(false, false)),
            (true, false)
        );
        // The place legs run before power, so a gryphon without the mana is grey, not out of mana.
        let costly = mount(ATTR_EX4_ONLY_FLYABLE_ZONE, 501);
        assert_eq!(walk(&costly, at(true, false)), (false, false));
        assert_eq!(walk(&costly, at(true, true)), (false, true));
    }

    /// The flyable-zone test (`0x7261b0`): the area's verdict, then on map 571 Cold Weather Flying
    /// for a player alone.
    #[test]
    fn the_flyable_zone_asks_a_player_in_northrend_for_cold_weather_flying() {
        use crate::game_world::area::PlayerPlace;
        let open = PlayerPlace {
            indoors: false,
            flyable_area: true,
        };
        let city = PlayerPlace {
            indoors: false,
            flyable_area: false,
        };
        let inside = PlayerPlace {
            indoors: true,
            flyable_area: true,
        };
        let flyable = |place, map, cwf| UsablePlace::of(place, map, cwf).flyable_zone;

        assert!(
            flyable(Some(&open), Some(530), Some(false)),
            "Outland needs no spell"
        );
        assert!(!flyable(Some(&open), Some(NORTHREND), Some(false)));
        assert!(flyable(Some(&open), Some(NORTHREND), Some(true)));
        assert!(
            flyable(Some(&open), Some(NORTHREND), None),
            "a pet skips the leg"
        );
        assert!(
            !flyable(Some(&city), Some(NORTHREND), Some(true)),
            "Dalaran City"
        );
        assert!(
            !flyable(None, Some(530), Some(true)),
            "no area resolved yet"
        );
        assert!(!UsablePlace::of(Some(&inside), Some(530), Some(true)).outdoors);
        assert!(UsablePlace::of(Some(&open), Some(530), Some(true)).outdoors);
        assert!(UsablePlace::of(None, None, Some(true)).outdoors);
    }

    /// The form leg (`0x80b5d0`): a spell its form refuses stays lit when the player can leave it.
    #[test]
    fn a_form_refused_spell_stays_usable_when_the_form_can_be_left() {
        let shifted = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 15 << 24),
        ]));
        let no_form = SpellDisplay {
            attributes: 0x0001_0000,
            ..Default::default()
        };
        assert!(!walk_full(&no_form, &shifted, 0, false).0);
        assert!(walk_full(&no_form, &shifted, 0, true).0);
    }

    /// The rune check (`0x5ee5b0`): each kind's ready runes against the row, the shortfall covered
    /// by ready death runes, and a cost cut to nothing is free.
    #[test]
    fn a_rune_spell_needs_its_runes_or_death_runes() {
        use benilla_formats::{SpellRuneCost, SpellRuneCostCatalog};
        use benilla_ui::script::RuneState;

        let costs = SpellRuneCostCatalog::from_rows([SpellRuneCost {
            id: 7,
            unholy: 1,
            frost: 1,
            ..Default::default()
        }]);
        let strike = SpellDisplay {
            power_type: POWER_RUNE,
            rune_cost_id: 7,
            ..Default::default()
        };
        let mods = SpellModifiers::default();
        let check = |ready: u32, kinds: [u8; 8]| {
            let state = RuneState {
                ready,
                kinds,
                ..Default::default()
            };
            RuneCheck {
                state: &state,
                costs: &costs,
                player: &ObjectFields::default(),
            }
            .has_runes(&strike, &mods)
        };
        let base = [0, 0, 1, 1, 2, 2, 0, 0];
        assert!(check(0x3f, base), "all ready");
        assert!(check(0x14, base), "one unholy and one frost");
        assert!(!check(0x0c, base), "no frost");
        // Blood rune 0 turned death covers the missing frost.
        assert!(check(0x0d, [3, 0, 1, 1, 2, 2, 0, 0]));
        assert!(
            !check(0x01, [3, 0, 1, 1, 2, 2, 0, 0]),
            "one death rune short of two"
        );
        // A rune spell with no row, or a non-rune spell, is free.
        let free = SpellDisplay {
            power_type: POWER_RUNE,
            rune_cost_id: 99,
            ..Default::default()
        };
        let state = RuneState {
            ready: 0,
            ..Default::default()
        };
        let none = RuneCheck {
            state: &state,
            costs: &costs,
            player: &ObjectFields::default(),
        };
        assert!(none.has_runes(&free, &mods));
        assert!(!none.has_runes(&strike, &mods));
        // A school multiplier of -1 takes the percentage to 0 (`0x5ee663`): the spell is free.
        let free_school = ObjectFields::from_pairs(&[(COST_MULTIPLIER + 3, (-1.0f32).to_bits())]);
        let frost = SpellDisplay {
            power_type: POWER_RUNE,
            rune_cost_id: 7,
            school_mask: 1 << 3,
            ..Default::default()
        };
        let discounted = RuneCheck {
            player: &free_school,
            ..none
        };
        assert!(discounted.has_runes(&frost, &mods));
        assert!(!discounted.has_runes(&strike, &mods), "another school");
    }

    // The shared places of the two cost runs, seven schools each.
    const COST_MODIFIER: u16 = benilla_protocol::field::FIELD_UNIT_POWER_COST_MODIFIER;
    const COST_MULTIPLIER: u16 = benilla_protocol::field::FIELD_UNIT_POWER_COST_MULTIPLIER;

    fn pct(value: f32) -> u32 {
        value.to_bits()
    }

    /// The smallest of the mask's schools, for each run on its own; an empty mask reads neither.
    #[test]
    fn the_school_step_picks_the_lowest_value_of_the_mask() {
        let store = player(&[
            (COST_MODIFIER + 2, 12),
            (COST_MODIFIER + 3, (-30i32) as u32),
            (COST_MODIFIER + 4, (-5i32) as u32),
            (COST_MULTIPLIER + 2, pct(-0.1)),
            (COST_MULTIPLIER + 3, pct(0.5)),
            (COST_MULTIPLIER + 4, pct(-0.5)),
        ]);
        let mods = SpellModifiers::default();
        let spell = |school_mask| SpellDisplay {
            mana_cost: 130,
            school_mask,
            ..Default::default()
        };
        // Fire and frost: 130 - 30, times 1 - 0.1.
        assert_eq!(
            power_cost(&spell(1 << 2 | 1 << 3), &store, &mods, &NO_COST),
            90
        );
        // Frost and nature: 130 - 30, times 1 - 0.5.
        assert_eq!(
            power_cost(&spell(1 << 3 | 1 << 4), &store, &mods, &NO_COST),
            50
        );
        // Fire alone raises the cost by 12 before the cut.
        assert_eq!(power_cost(&spell(1 << 2), &store, &mods, &NO_COST), 128);
        // A mask of a school with no value, and an empty one, leave the cost.
        assert_eq!(power_cost(&spell(1), &store, &mods, &NO_COST), 130);
        assert_eq!(power_cost(&spell(0), &store, &mods, &NO_COST), 130);
    }

    /// Flat, then multiplier, then `SPELLMOD_COST`, each rounding as the reference does.
    #[test]
    fn the_school_step_runs_before_the_cost_spell_modifier() {
        let store = player(&[(COST_MODIFIER, 10), (COST_MULTIPLIER, pct(1.0))]);
        let d = SpellDisplay {
            spell_family: 3,
            spell_family_flags: 1 << 5,
            mana_cost: 100,
            school_mask: 1,
            ..Default::default()
        };
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(true, 5, OP_COST, 5);
        mods.set(false, 5, OP_COST, -50);
        // (100 + 10) * 2 = 220, then (220 + 5) * 50 / 100, truncating.
        assert_eq!(power_cost(&d, &store, &mods, &NO_COST), 112);
        // `fistp` rounds to nearest with ties to even: 37.5 is 38, 22.5 is 22, 22.6 is 23.
        for (cost, multiplier, shown) in [(50, 0.75, 38), (30, 0.75, 22), (30, 0.7533, 23)] {
            let store = player(&[(COST_MULTIPLIER, pct(multiplier as f32 - 1.0))]);
            let d = SpellDisplay {
                mana_cost: cost,
                school_mask: 1,
                ..Default::default()
            };
            assert_eq!(
                power_cost(&d, &store, &SpellModifiers::default(), &NO_COST),
                shown,
                "{cost} at {multiplier}"
            );
        }
    }

    /// A negative result clamps at 0 after the school step, and a free spell pays the flat rise.
    #[test]
    fn the_school_step_moves_a_free_spell_and_clamps_at_zero() {
        let store = player(&[(COST_MODIFIER, (-200i32) as u32), (COST_MODIFIER + 1, 15)]);
        let mods = SpellModifiers::default();
        let spell = |school_mask| SpellDisplay {
            mana_cost: 50,
            school_mask,
            ..Default::default()
        };
        assert_eq!(power_cost(&spell(1), &store, &mods, &NO_COST), 0);
        let free = SpellDisplay {
            school_mask: 2,
            ..Default::default()
        };
        assert_eq!(power_cost(&free, &store, &mods, &NO_COST), 15);
    }

    /// The power gate pays the modified cost too.
    #[test]
    fn the_gate_reads_the_school_step() {
        let d = SpellDisplay {
            mana_cost: 100,
            school_mask: 4,
            ..Default::default()
        };
        let mods = SpellModifiers::default();
        let store = player(&[
            (benilla_protocol::field::FIELD_UNIT_POWER1, 80),
            (COST_MULTIPLIER + 2, pct(-0.25)),
        ]);
        assert_eq!(power_cost(&d, &store, &mods, &NO_COST), 75);
        assert!(can_afford(&d, &store, &mods, ON, &NO_COST));
        assert!(!can_afford(
            &d,
            &player(&[(benilla_protocol::field::FIELD_UNIT_POWER1, 80)]),
            &mods,
            ON,
            &NO_COST
        ));
    }

    /// A pet spell of level 20 cast at another level; the table's values are the test's own.
    fn npc_scaled_mods() -> SpellModifiers {
        let mut mods = SpellModifiers::default();
        mods.set_npc_cost_scaler((1..=100).map(|level| level as f32 / 20.0));
        mods
    }

    const OBJECT_TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
    const UNIT_LEVEL: u16 = benilla_protocol::field::FIELD_UNIT_LEVEL;
    const TYPE_UNIT: u32 = 0x9;
    const TYPE_PLAYER: u32 = 0x19;

    #[test]
    fn a_non_player_cost_scales_by_level() {
        let scaled = |attributes, spell_level| SpellDisplay {
            attributes,
            spell_level,
            mana_cost: 90,
            ..Default::default()
        };
        let spell = scaled(0x0008_0000, 20);
        let mods = npc_scaled_mods();
        let unit = |ty: u32, level: u32| {
            ObjectFields::from_pairs(&[(OBJECT_TYPE, ty), (UNIT_LEVEL, level)])
        };
        let cost = |d: &SpellDisplay, u: &ObjectFields| {
            power_cost_at(d, u, u.unit_level().unwrap_or(0), &mods, &NO_COST)
        };
        // Level 30 pays half again, level 10 half, and the spell's own level the base.
        assert_eq!(cost(&spell, &unit(TYPE_UNIT, 30)), 135);
        assert_eq!(cost(&spell, &unit(TYPE_UNIT, 10)), 45);
        assert_eq!(cost(&spell, &unit(TYPE_UNIT, 20)), 90);
        // A player is never scaled.
        assert_eq!(cost(&spell, &unit(TYPE_PLAYER, 30)), 90);
        // Neither is a spell without the attribute, or one with no spell level.
        assert_eq!(cost(&scaled(0, 20), &unit(TYPE_UNIT, 30)), 90);
        assert_eq!(cost(&scaled(0x0008_0000, 0), &unit(TYPE_UNIT, 30)), 90);
        // A level past the table reads 0, which leaves the cost.
        assert_eq!(cost(&spell, &unit(TYPE_UNIT, 101)), 90);
        // The caster's own level, never the per-level term's skill level.
        assert_eq!(
            power_cost_at(&spell, &unit(TYPE_UNIT, 30), 7, &mods, &NO_COST),
            135
        );
    }

    /// The pet bar's gate pays the scaled cost through the same lookup.
    #[test]
    fn a_pet_gate_pays_the_scaled_cost() {
        let spell = SpellDisplay {
            attributes: 0x0008_0000,
            spell_level: 20,
            mana_cost: 90,
            ..Default::default()
        };
        let mods = npc_scaled_mods();
        let pet = |mana: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (OBJECT_TYPE, TYPE_UNIT),
                (UNIT_LEVEL, 30),
                (benilla_protocol::field::FIELD_UNIT_POWER1, mana),
            ]))
        };
        assert!(!can_afford(&spell, &pet(134), &mods, ON, &NO_COST));
        assert!(can_afford(&spell, &pet(135), &mods, ON, &NO_COST));
    }

    /// `AttributesEx4` bit 10 with the hand `AttributesEx3` bit 24 picks.
    fn shiv(off_hand: bool) -> SpellDisplay {
        SpellDisplay {
            attributes_ex3: if off_hand { 0x0100_0000 } else { 0 },
            attributes_ex4: 0x400,
            mana_cost: 20,
            power_type: 3,
            ..Default::default()
        }
    }

    const MY_GUID: u64 = 0x77;
    const OBJECT_GUID: u16 = benilla_protocol::field::FIELD_OBJECT_GUID;
    const UNIT_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const UNIT_FLAGS2: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    const UNIT_BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
    const INV_MAINHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
    const INV_OFFHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 16;
    const DISARMED: u32 = 0x0020_0000;

    /// The term adds speed / 100 for the active player alone, by the spell's hand.
    #[test]
    fn the_weapon_term_reads_the_spells_hand_on_the_active_player() {
        let mut mods = SpellModifiers::default();
        mods.set_weapon_speed(MY_GUID, [2600, 1450]);
        let mine = ObjectFields::from_pairs(&[(OBJECT_GUID, MY_GUID as u32)]);
        let cost = |d: &SpellDisplay, u: &ObjectFields| power_cost_at(d, u, 0, &mods, &NO_COST);
        assert_eq!(cost(&shiv(false), &mine), 46, "main hand, 2.6 s");
        assert_eq!(cost(&shiv(true), &mine), 34, "off hand, 1.45 s floors");
        // Another unit, the charmed one included, is not the active player.
        let other = ObjectFields::from_pairs(&[(OBJECT_GUID, 0x78)]);
        assert_eq!(cost(&shiv(true), &other), 20);
        // A spell without the attribute takes no term.
        let plain = SpellDisplay {
            attributes_ex4: 0,
            ..shiv(true)
        };
        assert_eq!(cost(&plain, &mine), 20);
        // The term runs before the school step.
        let store = ObjectFields::from_pairs(&[
            (OBJECT_GUID, MY_GUID as u32),
            (COST_MULTIPLIER + 1, pct(-0.5)),
        ]);
        let physical = SpellDisplay {
            school_mask: 2,
            ..shiv(true)
        };
        assert_eq!(cost(&physical, &store), 17);
    }

    /// Each branch of the speed read, the fallback numbers among them.
    #[test]
    fn the_weapon_speed_walks_the_form_the_hand_and_its_fallbacks() {
        use crate::items::TestDeps;
        const MAIN: u64 = 0x100;
        const OFF: u64 = 0x101;
        const ITEM_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
        const ITEM_FLAGS: u16 = benilla_protocol::field::FIELD_ITEM_FLAGS;
        const ITEM_DURABILITY: u16 = benilla_protocol::field::FIELD_ITEM_DURABILITY;
        const ITEM_MAX_DURABILITY: u16 = benilla_protocol::field::FIELD_ITEM_MAXDURABILITY;

        struct Weapon {
            delay: u32,
            flags: u32,
            durability: (u32, u32),
        }
        let sword = |delay| Weapon {
            delay,
            flags: 0,
            durability: (50, 50),
        };
        let speed =
            |player: &[(u16, u32)],
             main: Option<Weapon>,
             off: Option<Weapon>,
             cached: bool,
             forms: Option<&std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>>,
             hand: bool| {
                let mut deps = TestDeps::new();
                let mut pairs = player.to_vec();
                for (field, guid, weapon) in [(INV_MAINHAND, MAIN, main), (INV_OFFHAND, OFF, off)] {
                    let Some(w) = weapon else { continue };
                    pairs.push((field, guid as u32));
                    let entry = 500 + guid as u32;
                    deps.spawn_item(
                        guid,
                        ObjectFields::from_pairs(&[
                            (ITEM_ENTRY, entry),
                            (ITEM_FLAGS, w.flags),
                            (ITEM_DURABILITY, w.durability.0),
                            (ITEM_MAX_DURABILITY, w.durability.1),
                        ]),
                    );
                    if cached {
                        deps.items.insert_template(
                            entry,
                            Some(benilla_protocol::messages::ItemInfo {
                                class: 2,
                                delay_ms: w.delay,
                                ..crate::items::test_template("Sword")
                            }),
                        );
                    }
                }
                let store = ObjectStore(ObjectFields::from_pairs(&pairs));
                deps.with_objects(|objects, items, _| {
                    weapon_cost_speed(&store, objects, items, forms, hand)
                })
            };
        // Each hand reads its own weapon.
        let both = || (Some(sword(2600)), Some(sword(1400)));
        let (m, o) = both();
        assert_eq!(speed(&[], m, o, true, None, false), 2600);
        let (m, o) = both();
        assert_eq!(speed(&[], m, o, true, None, true), 1400);
        // An empty hand reads 2000, the other hand's weapon no matter.
        assert_eq!(speed(&[], Some(sword(2600)), None, true, None, true), 2000);
        // An uncached record reads 0.
        assert_eq!(speed(&[], Some(sword(2600)), None, false, None, false), 0);
        // An item with the unusable flag reads 2000.
        let flagged = Weapon {
            flags: 0x10,
            ..sword(2600)
        };
        assert_eq!(speed(&[], Some(flagged), None, true, None, false), 2000);
        // A broken one reads 2000, unless the flag `0x8` keeps it.
        let broken = |flags| Weapon {
            flags,
            durability: (0, 50),
            ..sword(2600)
        };
        assert_eq!(speed(&[], Some(broken(0)), None, true, None, false), 2000);
        assert_eq!(speed(&[], Some(broken(8)), None, true, None, false), 2600);
        // A 0 durability of a 0 maximum is not broken.
        let unbreakable = Weapon {
            durability: (0, 0),
            ..sword(2600)
        };
        assert_eq!(speed(&[], Some(unbreakable), None, true, None, false), 2600);
        // The disarm flag hides the main hand first, and the off hand then reads its own weapon.
        let disarmed = [(UNIT_FLAGS, DISARMED)];
        let (m, o) = both();
        assert_eq!(speed(&disarmed, m, o, true, None, false), 2000);
        let (m, o) = both();
        assert_eq!(speed(&disarmed, m, o, true, None, true), 1400);
        // With no main-hand weapon the disarm falls on the off hand.
        assert_eq!(
            speed(&disarmed, None, Some(sword(1400)), true, None, true),
            2000
        );
        // The off-hand disarm flag is the off hand's alone.
        let off_disarmed = [(UNIT_FLAGS2, 0x80)];
        let (m, o) = both();
        assert_eq!(speed(&off_disarmed, m, o, true, None, true), 2000);
        let (m, o) = both();
        assert_eq!(speed(&off_disarmed, m, o, true, None, false), 2600);
        // A form with a round time wins over both hands; one without falls through.
        let forms = std::collections::HashMap::from([
            (
                1,
                benilla_formats::ShapeshiftForm {
                    combat_round_time: 1000,
                    ..Default::default()
                },
            ),
            (3, benilla_formats::ShapeshiftForm::default()),
        ]);
        let in_form = |form: u32| [(UNIT_BYTES_2, form << 24)];
        let (m, o) = both();
        assert_eq!(speed(&in_form(1), m, o, true, Some(&forms), false), 1000);
        let (m, o) = both();
        assert_eq!(speed(&in_form(1), m, o, true, Some(&forms), true), 1000);
        let (m, o) = both();
        assert_eq!(speed(&in_form(3), m, o, true, Some(&forms), false), 2600);
    }

    /// A level reads its row, level 1 the first, and a level outside the table reads 0.
    #[test]
    fn the_scaler_reads_by_level_and_zero_outside_the_table() {
        let mods = npc_scaled_mods();
        assert_eq!(mods.npc_cost_scaler(20), 1.0);
        assert_eq!(mods.npc_cost_scaler(0), 0.0);
        assert_eq!(mods.npc_cost_scaler(101), 0.0);
    }

    /// Bloodrage (2687) takes 20% of base health, even when gear raises max health.
    #[test]
    fn bloodrage_cost_uses_base_health_for_cost_and_gates() {
        let bloodrage = SpellDisplay {
            power_type: (-2i32) as u32,
            mana_cost_pct: 20,
            ..Default::default()
        };
        let mods = SpellModifiers::default();
        let with_gear = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 400),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 4_000),
            (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1_689),
        ]);
        assert_eq!(power_cost(&bloodrage, &with_gear, &mods, &NO_COST), 337);
        assert!(can_afford(&bloodrage, &with_gear, &mods, ON, &NO_COST));
        assert_eq!(walk(&bloodrage, &with_gear), (true, false));

        let below_cost = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 336),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 4_000),
            (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1_689),
        ]);
        assert!(!can_afford(&bloodrage, &below_cost, &mods, ON, &NO_COST));
        assert_eq!(walk(&bloodrage, &below_cost), (false, true));

        let equal_cost = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 337),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 4_000),
            (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1_689),
        ]);
        assert!(!can_afford(&bloodrage, &equal_cost, &mods, ON, &NO_COST));
        assert_eq!(walk(&bloodrage, &equal_cost), (false, true));

        let without_gear = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 400),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 1_689),
            (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1_689),
        ]);
        assert_eq!(power_cost(&bloodrage, &without_gear, &mods, &NO_COST), 337);
    }

    /// The power check (`0x8017e0`): health must exceed a `POWER_HEALTH` cost, -1 reads health
    /// through the pool index at most the cost, and a pool type is at most the cost.
    #[test]
    fn the_power_check_is_strict_on_health_alone() {
        let mods = SpellModifiers::default();
        let flat = |power_type: i32| SpellDisplay {
            power_type: power_type as u32,
            mana_cost: 100,
            ..Default::default()
        };
        let health = |hp: u32| {
            player(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, hp),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 0),
            ])
        };
        assert!(can_afford(&flat(-2), &health(101), &mods, ON, &NO_COST));
        assert!(!can_afford(&flat(-2), &health(100), &mods, ON, &NO_COST));
        assert!(!can_afford(&flat(-2), &health(99), &mods, ON, &NO_COST));
        assert!(can_afford(&flat(-1), &health(101), &mods, ON, &NO_COST));
        assert!(can_afford(&flat(-1), &health(100), &mods, ON, &NO_COST));
        assert!(!can_afford(&flat(-1), &health(99), &mods, ON, &NO_COST));
        assert!(can_afford(
            &flat(0),
            &player(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 100)
            ]),
            &mods,
            ON,
            &NO_COST
        ));
        assert!(!can_afford(
            &flat(0),
            &player(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 1_000),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 99)
            ]),
            &mods,
            ON,
            &NO_COST
        ));
    }

    /// `0x71c2c0` reads the predicted health `SMSG_HEALTH_UPDATE` set over the raw field.
    #[test]
    fn a_health_cost_reads_the_predicted_health() {
        let mods = SpellModifiers::default();
        let spell = SpellDisplay {
            power_type: POWER_HEALTH as u32,
            mana_cost: 100,
            ..Default::default()
        };
        let mut store = player(&[(benilla_protocol::field::FIELD_UNIT_HEALTH, 100)]);
        assert!(!can_afford(&spell, &store, &mods, ON, &NO_COST));
        assert!(store.0.set_predicted_health(101));
        assert!(can_afford(&spell, &store, &mods, ON, &NO_COST));
    }

    /// With its CVar at 0 the check reads the field: health under `predictedHealth`, power and
    /// the -1 type's health slot under `predictedPower`.
    #[test]
    fn a_cost_reads_the_field_while_its_cvar_is_off() {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_MAXPOWER1, FIELD_UNIT_POWER1};
        let mods = SpellModifiers::default();
        let flat = |power_type: i32| SpellDisplay {
            power_type: power_type as u32,
            mana_cost: 100,
            ..Default::default()
        };
        let mut store = player(&[
            (FIELD_UNIT_HEALTH, 90),
            (FIELD_UNIT_POWER1, 90),
            (FIELD_UNIT_MAXPOWER1, 200),
        ]);
        assert!(store.0.set_predicted_health(101));
        assert!(store.0.set_predicted_power(0, 101));
        let health_off = Predicted {
            health: false,
            power: true,
        };
        let power_off = Predicted {
            health: true,
            power: false,
        };
        for (power_type, off, other) in [
            (-2, health_off, power_off),
            (-1, power_off, health_off),
            (0, power_off, health_off),
        ] {
            let spell = flat(power_type);
            assert!(
                can_afford(&spell, &store, &mods, ON, &NO_COST),
                "{power_type}"
            );
            assert!(
                can_afford(&spell, &store, &mods, other, &NO_COST),
                "{power_type}"
            );
            assert!(
                !can_afford(&spell, &store, &mods, off, &NO_COST),
                "{power_type}"
            );
        }
    }

    /// The reference's jump table (indexed by the type plus 2): base health for -2, base mana,
    /// fixed bases for rage, focus and energy, and 0 for -1, happiness and past the table.
    #[test]
    fn percentage_cost_bases_follow_power_type() {
        let store = player(&[
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 4_000), // max health
            (benilla_protocol::field::FIELD_UNIT_MAXPOWER1, 2_000), // max mana
            (benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 1, 800), // max rage
            (benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 2, 80), // max focus
            (benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 3, 120), // max energy
            (benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 4, 500), // max happiness
            (benilla_protocol::field::FIELD_UNIT_BASE_MANA, 1_500),
            (benilla_protocol::field::FIELD_UNIT_BASE_HEALTH, 1_689),
        ]);
        let mods = SpellModifiers::default();
        let cases = [
            (-3, 0),
            (-2, 337),
            (-1, 0),
            (0, 300),
            (1, 200),
            (2, 20),
            (3, 20),
            (4, 0),
            (5, 0),
            (6, 200),
        ];
        for (power_type, cost) in cases {
            let spell = SpellDisplay {
                power_type: power_type as u32,
                mana_cost_pct: 20,
                ..Default::default()
            };
            assert_eq!(
                power_cost(&spell, &store, &mods, &NO_COST),
                cost,
                "type {power_type}"
            );
        }
    }

    /// A -30% cost cell turns an unaffordable 100-mana spell into an affordable 70 with 80 mana.
    #[test]
    fn a_talent_cost_cut_reaches_the_cost_and_the_press_path_gate() {
        // Family 3 (mage), family bit 5.
        let d = SpellDisplay {
            spell_family: 3,
            spell_family_flags: 1 << 5,
            mana_cost: 100,
            ..Default::default()
        };
        let store = ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_POWER1,
            80,
        )]));

        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        assert_eq!(
            power_cost(&d, &store, &mods, &NO_COST),
            100,
            "no packet yet — the flat DBC cost"
        );
        assert!(
            !can_afford(&d, &store, &mods, ON, &NO_COST),
            "80 mana does not buy a 100 mana spell"
        );

        mods.set(false, 5, OP_COST, -30);
        assert_eq!(power_cost(&d, &store, &mods, &NO_COST), 70);
        assert!(
            can_afford(&d, &store, &mods, ON, &NO_COST),
            "the talent brings it inside the pool, so the cast attempt must send the cast"
        );

        // Another class's family takes nothing.
        let other_class = SpellDisplay {
            spell_family: 4,
            ..d
        };
        assert_eq!(power_cost(&other_class, &store, &mods, &NO_COST), 100);
    }

    /// Each gate trips alone; only the power leg raises notEnoughMana.
    #[test]
    fn gates_trip_independently_and_only_power_sets_oom() {
        let alive = player(&[]);
        let d = SpellDisplay::default();
        assert_eq!(walk(&d, &alive), (true, false));

        // Leg 1: dead, or a ghost at health 1 (field 190 bit `0x10`); the attribute waives it.
        let dead = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ]);
        assert_eq!(walk(&d, &dead), (false, false));
        let ghost = player(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 1),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_PLAYER_FLAGS, 0x10),
        ]);
        assert_eq!(walk(&d, &ghost), (false, false));
        let while_dead = SpellDisplay {
            attributes: ATTR_CASTABLE_WHILE_DEAD,
            ..Default::default()
        };
        assert_eq!(walk(&while_dead, &dead), (true, false));
        assert_eq!(walk(&while_dead, &ghost), (true, false));

        // Leg 3: a missing reagent.
        let reagent = SpellDisplay {
            reagents: [
                (17056, 1),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
            ],
            ..Default::default()
        };
        assert_eq!(walk(&reagent, &alive), (false, false));

        // Leg 5: Overpower's shape with no combo points on the target.
        let overpower = SpellDisplay {
            attributes_ex: 0x4810_0200,
            ..Default::default()
        };
        assert!(overpower.needs_combo_points());
        assert_eq!(walk(&overpower, &alive), (false, false));
        assert_eq!(walk_with_combo(&overpower, &alive, 1), (true, false));
        // `PLAYER_FIELD_BYTES` byte 1 is not combo points on 3.3.5a.
        let ranked = player(&[(
            benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES,
            0x05_03_01_01,
        )]);
        assert_eq!(walk(&overpower, &ranked), (false, false));

        // Leg 6: a cat-form spell out of form.
        let claw = SpellDisplay {
            stances: 0x1,
            ..Default::default()
        };
        assert_eq!(walk(&claw, &alive), (false, false));
        let in_cat = player(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 1 << 24)]);
        assert_eq!(walk(&claw, &in_cat), (true, false));

        // Leg 7: only-stealthed vs the CREEP byte.
        let ambush = SpellDisplay {
            attributes: ATTR_ONLY_STEALTHED,
            ..Default::default()
        };
        assert_eq!(walk(&ambush, &alive), (false, false));
        let sneaking = player(&[(benilla_protocol::field::FIELD_UNIT_BYTES_1, 0x2 << 16)]);
        assert_eq!(walk(&ambush, &sneaking), (true, false));

        // Leg 8: not-in-combat vs UNIT_FLAG_IN_COMBAT.
        let mount = SpellDisplay {
            attributes: ATTR_NOT_IN_COMBAT,
            ..Default::default()
        };
        assert_eq!(walk(&mount, &alive), (true, false));
        let fighting = player(&[(
            benilla_protocol::field::FIELD_UNIT_FLAGS,
            UNIT_FLAG_IN_COMBAT,
        )]);
        assert_eq!(walk(&mount, &fighting), (false, false));

        // Leg 9: CasterAuraState (defense = 1 → bit 0).
        let revenge = SpellDisplay {
            caster_aura_state: 1,
            ..Default::default()
        };
        assert_eq!(walk(&revenge, &alive), (false, false));
        let defended = player(&[(benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x1)]);
        assert_eq!(walk(&revenge, &defended), (true, false));

        // Leg 10: TargetAuraState with no current target.
        let execute = SpellDisplay {
            target_aura_state: 2,
            implicit_target_a1: 6,
            ..Default::default()
        };
        assert_eq!(walk(&execute, &alive), (false, false));

        // Leg 12: power, the only oom.
        let costly = SpellDisplay {
            mana_cost: 501,
            ..Default::default()
        };
        assert_eq!(walk(&costly, &alive), (false, true));

        // The early-out beats every gate.
        let tradeskill = SpellDisplay {
            effects: [SPELL_EFFECT_TRADE_SKILL, 0, 0],
            mana_cost: 9999,
            stances: 0x1,
            ..Default::default()
        };
        assert_eq!(walk(&tradeskill, &dead), (true, false));
    }

    /// `0x800d60`: preparation (the unit flag bit with `AttributesEx5` bit 2) or the class mask
    /// (the player's class family and any of the three `SpellFamilyFlags` words); the usable leg
    /// 3 waives reagents with it but still requires totems.
    #[test]
    fn the_no_reagent_cost_waiver_answers_both_cases() {
        use benilla_protocol::field::{
            FIELD_PLAYER_NO_REAGENT_COST_1, FIELD_PLAYER_NO_REAGENT_COST_2,
            FIELD_PLAYER_NO_REAGENT_COST_3,
        };
        let with_flags = |flags: u32| player(&[(benilla_protocol::field::FIELD_UNIT_FLAGS, flags)]);
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);

        // Preparation: both the unit flag and the spell attribute.
        let prepared = with_flags((1 << 3) | 0x20);
        let prep_spell = SpellDisplay {
            attributes_ex5: 0x2,
            ..Default::default()
        };
        assert!(has_no_reagent_cost(&prep_spell, &prepared, &mods));
        assert!(!has_no_reagent_cost(&prep_spell, &player(&[]), &mods));
        let no_attr = SpellDisplay::default();
        assert!(!has_no_reagent_cost(&no_attr, &prepared, &mods));

        // Class mask: each of the three words, against its matching player word.
        for (word_field, flags_word) in [
            (FIELD_PLAYER_NO_REAGENT_COST_1, 0u32),
            (FIELD_PLAYER_NO_REAGENT_COST_2, 1),
            (FIELD_PLAYER_NO_REAGENT_COST_3, 2),
        ] {
            let bit = 5 + 3 * flags_word;
            let holder = player(&[(word_field, 1 << bit)]);
            let make = |family: u32, mask: u128| SpellDisplay {
                spell_family: family,
                spell_family_flags: mask,
                ..Default::default()
            };
            let mask = 1u128 << (32 * flags_word + bit);
            let d = make(3, mask);
            assert!(has_no_reagent_cost(&d, &holder, &mods), "word {flags_word}");
            // The same bit in another word matches nothing.
            let other = make(3, 1u128 << (32 * ((flags_word + 1) % 3) + bit));
            assert!(!has_no_reagent_cost(&other, &holder, &mods));
            // Another family, no family, and another class's family all fail.
            assert!(!has_no_reagent_cost(&make(4, mask), &holder, &mods));
            assert!(!has_no_reagent_cost(&make(0, mask), &holder, &mods));
            let mut other_class = SpellModifiers::default();
            other_class.set_class_family(9);
            assert!(!has_no_reagent_cost(&d, &holder, &other_class));
        }

        // The usable walk asks the same test for leg 3 and keeps totems required.
        let reagent = |totems: [u32; 2]| SpellDisplay {
            spell_family: 3,
            spell_family_flags: 1 << 5,
            totems,
            reagents: [
                (17056, 1),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
            ],
            ..Default::default()
        };
        let holder = player(&[(FIELD_PLAYER_NO_REAGENT_COST_1, 1 << 5)]);
        let usable = |d: &SpellDisplay, store: &ObjectStore, mods: &SpellModifiers| {
            let cooldowns = Cooldowns::default();
            let reputations = Reputations::default();
            let spells = Spells::empty_for_tests();
            let items = Items::default();
            let (tx, _rx) = crossbeam_channel::unbounded();
            let commands = NetCommands(tx);
            let mut objs = crate::windows::items::TestObjects::new();
            let objects = objs.get();
            let carried = crate::windows::items::carried_counts(&store.0, &objects);
            spell_usable(
                1,
                d,
                &spells,
                &ctx(store, &cooldowns, &reputations, &carried, mods),
                &objects,
                &items,
                &commands,
                0,
            )
        };
        assert_eq!(usable(&reagent([0, 0]), &holder, &mods), (true, false));
        assert_eq!(
            usable(&reagent([2901, 0]), &holder, &mods),
            (false, false),
            "a missing totem still refuses while the reagents are waived"
        );
        assert_eq!(
            usable(&reagent([0, 0]), &player(&[]), &mods),
            (false, false),
            "without the word the reagent still refuses"
        );
    }

    /// The walk with a spell table and the caster's auras, for the waiver legs.
    fn walk_auras(
        spells: &Spells,
        self_auras: Option<&crate::units::unit_auras::UnitAuras>,
        d: &SpellDisplay,
        store: &ObjectStore,
    ) -> (bool, bool) {
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&store.0, &objects);
        let spell_mods = SpellModifiers::default();
        let mut ctx = ctx(store, &cooldowns, &reputations, &carried, &spell_mods);
        ctx.self_auras = self_auras;
        spell_usable(1, d, spells, &ctx, &objects, &items, &commands, 0)
    }

    /// A catalog with the type-275 aura `AURA`: its effect 0 has `mask` as family-flag word 0 and
    /// its spell family is `family`.
    fn waiver_spells(family: u32, mask: u32) -> Spells {
        const AURA: u32 = 2750;
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                AURA,
                SpellDisplay {
                    spell_family: family,
                    effect_apply_aura: [275, 0, 0],
                    effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        // Form 1 is a true shapeshift that refuses every unnamed spell (`0x400`); form 2's row
        // carries no flag, so only `StancesNot` or bit 16 can refuse a spell there.
        spells.forms.insert(
            1,
            benilla_formats::ShapeshiftForm {
                flags: 0x400,
                ..Default::default()
            },
        );
        spells
            .forms
            .insert(2, benilla_formats::ShapeshiftForm::default());
        spells
    }

    const AURA_262: u32 = 2620;

    /// A catalog holding the type-262 aura `AURA_262` with family 7 and effect-0 mask `mask`.
    fn waiver_262_spells(mask: u32) -> Spells {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                AURA_262,
                SpellDisplay {
                    spell_family: 7,
                    effect_apply_aura: [262, 0, 0],
                    effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        spells
    }

    /// The asked spell in family 7, flag 5, named by `waiver_262_spells(1 << 5)`.
    fn asked_262() -> SpellDisplay {
        SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        }
    }

    /// A unit with the unit bit set, plus `fields`.
    fn unit(fields: &[(u16, u32)]) -> ObjectStore {
        let mut pairs = vec![
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 1 << 3),
        ];
        pairs.extend_from_slice(fields);
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    /// Units by guid with their aura tables, for the creator walk (`0x72aaf0`).
    struct Units<'a> {
        stores: &'a [(u64, &'a ObjectStore)],
        auras: &'a [(u64, &'a crate::units::unit_auras::UnitAuras)],
    }

    impl UnitStoreLookup for Units<'_> {
        fn store(&self, guid: u64) -> Option<&ObjectStore> {
            self.stores.iter().find(|e| e.0 == guid).map(|e| e.1)
        }

        fn auras(&self, guid: u64) -> Option<&crate::units::unit_auras::UnitAuras> {
            self.auras.iter().find(|e| e.0 == guid).map(|e| e.1)
        }
    }

    /// The usable walk with auras, a target, combo points, a unit lookup and the active player.
    #[allow(clippy::too_many_arguments)] // the walk's inputs, each read at the call
    fn walk_waiver<'a>(
        spells: &Spells,
        d: &SpellDisplay,
        store: &'a ObjectStore,
        self_auras: Option<&'a crate::units::unit_auras::UnitAuras>,
        target: Option<(
            &'a ObjectStore,
            Option<&'a crate::units::unit_auras::UnitAuras>,
        )>,
        combo_points: u8,
        lookup: Option<&'a dyn UnitStoreLookup>,
        active_player: Option<&'a ObjectStore>,
    ) -> (bool, bool) {
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&store.0, &objects);
        let spell_mods = SpellModifiers::default();
        let mut c = ctx(store, &cooldowns, &reputations, &carried, &spell_mods);
        c.self_auras = self_auras;
        c.target_store = target.map(|(s, _)| s);
        c.target_auras = target.and_then(|(_, a)| a);
        c.combo_points = combo_points;
        c.unit_store = lookup;
        if let Some(player) = active_player {
            c.active_player.store = Some(player);
        }
        spell_usable(1, d, spells, &c, &objects, &items, &commands, 0)
    }

    /// `0x80b5d0` caster legs lifted by aura 262, while a disjoint mask or absent aura refuses.
    #[test]
    fn aura_262_waives_the_usable_caster_legs() {
        use crate::units::unit_auras::UnitAuras;
        let matching = waiver_262_spells(1 << 5);
        let disjoint = waiver_262_spells(1 << 6);
        let held = UnitAuras::of(1, &[(0, AURA_262, 1)]);
        let empty = UnitAuras::default();
        let fighting = unit(&[(
            benilla_protocol::field::FIELD_UNIT_FLAGS,
            UNIT_FLAG_IN_COMBAT,
        )]);
        let plain = unit(&[]);
        let check =
            |spells: &Spells, d: &SpellDisplay, caster: &ObjectStore, auras: Option<&UnitAuras>| {
                walk_waiver(spells, d, caster, auras, None, 0, None, None).0
            };
        // Leg 5: a finishing move with no combo points, active player caster (`0x80b818`).
        let finisher = SpellDisplay {
            attributes_ex: 0x0050_0000,
            ..asked_262()
        };
        assert!(!check(&matching, &finisher, &plain, None));
        assert!(check(&matching, &finisher, &plain, Some(&held)));
        assert!(!check(&disjoint, &finisher, &plain, Some(&held)));
        // Leg 8: not-in-combat under UNIT_FLAG_IN_COMBAT (`0x80b8ba`).
        let combat = SpellDisplay {
            attributes: ATTR_NOT_IN_COMBAT,
            ..asked_262()
        };
        assert!(check(&matching, &combat, &plain, None));
        assert!(!check(&matching, &combat, &fighting, None));
        assert!(check(&matching, &combat, &fighting, Some(&held)));
        assert!(!check(&disjoint, &combat, &fighting, Some(&held)));
        // Leg 9: CasterAuraState missing (`0x80b8e1`), ExcludeCasterAuraState held (`0x80b908`).
        let need_state = SpellDisplay {
            caster_aura_state: 1,
            ..asked_262()
        };
        assert!(!check(&matching, &need_state, &plain, None));
        assert!(check(&matching, &need_state, &plain, Some(&held)));
        assert!(!check(&disjoint, &need_state, &plain, Some(&held)));
        assert!(check(
            &matching,
            &need_state,
            &unit(&[(benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x1)]),
            None
        ));
        let exclude_state = SpellDisplay {
            exclude_caster_aura_state: 1,
            ..asked_262()
        };
        let defended = unit(&[(benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x1)]);
        assert!(!check(&matching, &exclude_state, &defended, None));
        assert!(check(&matching, &exclude_state, &defended, Some(&held)));
        assert!(!check(&disjoint, &exclude_state, &defended, Some(&held)));
        assert!(check(&matching, &exclude_state, &plain, None));
        // CasterAuraSpell missing (`0x80b934`), ExcludeCasterAuraSpell present (`0x80b960`).
        let need_spell = SpellDisplay {
            caster_aura_spell: 6788,
            ..asked_262()
        };
        assert!(!check(&matching, &need_spell, &plain, None));
        assert!(!check(&matching, &need_spell, &plain, Some(&empty)));
        assert!(check(&matching, &need_spell, &plain, Some(&held)));
        assert!(!check(&disjoint, &need_spell, &plain, Some(&held)));
        let with_spell = UnitAuras::of(1, &[(1, 6788, 1)]);
        assert!(check(&disjoint, &need_spell, &plain, Some(&with_spell)));
        let both = UnitAuras::of(1, &[(0, AURA_262, 1), (1, 6788, 1)]);
        assert!(check(&matching, &need_spell, &plain, Some(&both)));
        let exclude_spell = SpellDisplay {
            exclude_caster_aura_spell: 6788,
            ..asked_262()
        };
        assert!(!check(&matching, &exclude_spell, &plain, Some(&with_spell)));
        assert!(check(&matching, &exclude_spell, &plain, Some(&both)));
        assert!(!check(&disjoint, &exclude_spell, &plain, Some(&both)));
    }

    /// `0x80b5d0` target legs lifted by the caster's aura 262: both states and both aura spells.
    #[test]
    fn aura_262_waives_the_usable_target_legs() {
        use crate::units::unit_auras::UnitAuras;
        let matching = waiver_262_spells(1 << 5);
        let disjoint = waiver_262_spells(1 << 6);
        let held = UnitAuras::of(1, &[(0, AURA_262, 1)]);
        let me = unit(&[]);
        let plain = unit(&[]);
        let wounded = unit(&[(benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x2)]);
        let empty = UnitAuras::default();
        let exposed = UnitAuras::of(1, &[(1, 6788, 1)]);
        let check = |spells: &Spells,
                     d: &SpellDisplay,
                     caster_auras: Option<&UnitAuras>,
                     target: &ObjectStore,
                     target_auras: Option<&UnitAuras>| {
            walk_waiver(
                spells,
                d,
                &me,
                caster_auras,
                Some((target, target_auras)),
                0,
                None,
                None,
            )
            .0
        };
        let need_state = SpellDisplay {
            target_aura_state: 2,
            ..asked_262()
        };
        assert!(!check(&matching, &need_state, None, &plain, None));
        assert!(check(&matching, &need_state, Some(&held), &plain, None));
        assert!(!check(&disjoint, &need_state, Some(&held), &plain, None));
        assert!(check(&matching, &need_state, None, &wounded, None));
        let exclude_state = SpellDisplay {
            exclude_target_aura_state: 2,
            ..asked_262()
        };
        assert!(!check(&matching, &exclude_state, None, &wounded, None));
        assert!(check(
            &matching,
            &exclude_state,
            Some(&held),
            &wounded,
            None
        ));
        assert!(!check(
            &disjoint,
            &exclude_state,
            Some(&held),
            &wounded,
            None
        ));
        assert!(check(&matching, &exclude_state, None, &plain, None));
        let need_spell = SpellDisplay {
            target_aura_spell: 6788,
            ..asked_262()
        };
        assert!(!check(&matching, &need_spell, None, &plain, Some(&empty)));
        assert!(check(
            &matching,
            &need_spell,
            Some(&held),
            &plain,
            Some(&empty)
        ));
        assert!(!check(
            &disjoint,
            &need_spell,
            Some(&held),
            &plain,
            Some(&empty)
        ));
        assert!(check(&matching, &need_spell, None, &plain, Some(&exposed)));
        let exclude_spell = SpellDisplay {
            exclude_target_aura_spell: 6788,
            ..asked_262()
        };
        assert!(!check(
            &matching,
            &exclude_spell,
            None,
            &plain,
            Some(&exposed)
        ));
        assert!(check(
            &matching,
            &exclude_spell,
            Some(&held),
            &plain,
            Some(&exposed)
        ));
        assert!(!check(
            &disjoint,
            &exclude_spell,
            Some(&held),
            &plain,
            Some(&exposed)
        ));
    }

    /// `0x72aaf0`: a pet's cast asks its creator's aura 262, and the pet keeps no combo-point waiver (`0x80b857`).
    #[test]
    fn a_pet_cast_asks_its_creators_aura_262() {
        use crate::units::unit_auras::UnitAuras;
        const OWNER: u64 = 0x10;
        let matching = waiver_262_spells(1 << 5);
        let held = UnitAuras::of(1, &[(0, AURA_262, 1)]);
        let owner = unit(&[]);
        let pet = unit(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, OWNER as u32),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
        ]);
        let stores = [(OWNER, &owner)];
        let owner_with = [(OWNER, &held)];
        let owner_empty: [(u64, &UnitAuras); 0] = [];
        let with_owner = Units {
            stores: &stores,
            auras: &owner_with,
        };
        let without_owner = Units {
            stores: &stores,
            auras: &owner_empty,
        };
        let state = SpellDisplay {
            caster_aura_state: 1,
            ..asked_262()
        };
        assert!(
            walk_waiver(
                &matching,
                &state,
                &pet,
                None,
                None,
                0,
                Some(&with_owner),
                Some(&owner)
            )
            .0,
            "the owner's aura waives the pet's state leg"
        );
        assert!(
            !walk_waiver(
                &matching,
                &state,
                &pet,
                None,
                None,
                0,
                Some(&without_owner),
                Some(&owner)
            )
            .0
        );
        // The pet's own aura does not stand in for its known owner's.
        assert!(
            !walk_waiver(
                &matching,
                &state,
                &pet,
                Some(&held),
                None,
                0,
                Some(&without_owner),
                Some(&owner)
            )
            .0
        );
        // The pet's combo-point leg has no waiver (`0x80b857`).
        let finisher = SpellDisplay {
            attributes_ex: 0x0050_0000,
            ..asked_262()
        };
        assert!(
            !walk_waiver(
                &matching,
                &finisher,
                &pet,
                Some(&held),
                None,
                0,
                Some(&with_owner),
                Some(&owner)
            )
            .0
        );
    }

    /// `0x7283a0`: a type-275 aura naming the spell lifts each of the form check's four refusals
    /// (`0x72bac0`) and the stealth check's refusal (`0x72bc20`); without the aura, with a mask
    /// that misses the spell, with another spell family or with the effect bit clear, the refusal
    /// stands.
    #[test]
    fn aura_275_waives_the_form_and_stealth_refusals() {
        use crate::units::unit_auras::UnitAuras;
        use benilla_formats::FormRefusal;
        const AURA: u32 = 2750;
        // (name, spell, form, the refusal `form_refusal` must give)
        let cases = [
            (
                "StancesNot",
                SpellDisplay {
                    stances_not: 0x2,
                    ..Default::default()
                },
                2u8,
                FormRefusal::NotShapeshift,
            ),
            (
                "Attributes bit 16 in a shapeshift",
                SpellDisplay {
                    attributes: 0x0001_0000,
                    ..Default::default()
                },
                2,
                FormRefusal::NotShapeshift,
            ),
            (
                "form flag 0x400",
                SpellDisplay::default(),
                1,
                FormRefusal::NotShapeshift,
            ),
            (
                "Stances unshifted",
                SpellDisplay {
                    stances: 0x1,
                    ..Default::default()
                },
                0,
                FormRefusal::OnlyShapeshift,
            ),
        ];
        for (name, base, form, refusal) in cases {
            assert_eq!(
                base.form_refusal(form, if form == 1 { 0x400 } else { 0 }),
                Some(refusal),
                "{name}: the case exercises the intended refusal"
            );
            let asked = SpellDisplay {
                spell_family: 7,
                spell_family_flags: 1 << 5,
                ..base
            };
            let store = player(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_2,
                u32::from(form) << 24,
            )]);
            let spells = waiver_spells(7, 1 << 5);
            // The matching aura: family 7, mask word flag 5, effect 0 applied.
            let matching = UnitAuras::of(1, &[(0, AURA, 1)]);
            assert!(
                walk_auras(&spells, Some(&matching), &asked, &store).0,
                "{name}: the aura waives the refusal"
            );
            assert!(
                !walk_auras(&spells, None, &asked, &store).0,
                "{name}: no aura refuses"
            );
            // The aura is present but effect 0's bit is clear.
            let unapplied = UnitAuras::of(1, &[(0, AURA, 2)]);
            assert!(
                !walk_auras(&spells, Some(&unapplied), &asked, &store).0,
                "{name}: an unapplied effect does not waive"
            );
            // Another family with the same bit.
            let other_family = waiver_spells(8, 1 << 5);
            assert!(
                !walk_auras(&other_family, Some(&matching), &asked, &store).0,
                "{name}: another spell family does not waive"
            );
            // The same family with a mask that misses the spell.
            let missed = waiver_spells(7, 1 << 6);
            assert!(
                !walk_auras(&missed, Some(&matching), &asked, &store).0,
                "{name}: a mask that misses the spell does not waive"
            );
        }

        // The only-in-stealth refusal (`0x72bc20`), on an unshifted caster.
        let ambush = SpellDisplay {
            attributes: ATTR_ONLY_STEALTHED,
            spell_family: 7,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let store = player(&[]);
        let spells = waiver_spells(7, 1 << 5);
        assert!(!walk_auras(&spells, None, &ambush, &store).0);
        let matching = UnitAuras::of(1, &[(0, AURA, 1)]);
        assert!(walk_auras(&spells, Some(&matching), &ambush, &store).0);
        let unapplied = UnitAuras::of(1, &[(0, AURA, 2)]);
        assert!(!walk_auras(&spells, Some(&unapplied), &ambush, &store).0);
        let other_family = waiver_spells(8, 1 << 5);
        assert!(!walk_auras(&other_family, Some(&matching), &ambush, &store).0);
        let missed = waiver_spells(7, 1 << 6);
        assert!(!walk_auras(&missed, Some(&matching), &ambush, &store).0);
        // Stealthed needs no aura.
        let sneaking = player(&[(benilla_protocol::field::FIELD_UNIT_BYTES_1, 0x2 << 16)]);
        assert!(walk_auras(&spells, None, &ambush, &sneaking).0);
    }

    /// Leg 10: the aura-state bit gates, and the attack check passes on the default neutral
    /// reaction.
    #[test]
    fn target_aura_state_reads_the_current_target() {
        let me = player(&[]);
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spells = Spells::empty_for_tests();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let execute = SpellDisplay {
            target_aura_state: 2,
            implicit_target_a1: 6,
            ..Default::default()
        };

        let healthy = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_AURASTATE, 0),
        ]));
        let low = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 10),
            (benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x2),
        ]));
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&me.0, &objects);
        for (target, expect) in [(&healthy, false), (&low, true)] {
            let ctx = UsableCtx {
                self_auras: None,
                target_auras: None,
                place: OPEN_SKY,
                swim_status: Some(false),
                instance_type: None,
                difficulty: None,
                has_control: true,
                ignore_control: false,
                store: &me,
                target_store: Some(target),
                factions: None,
                reputations: &reputations,
                party: &crate::target::NoGroup,
                cooldowns: &cooldowns,
                carried: &carried,
                tool_categories: None,
                sub_classes: None,
                item_dbc: None,
                carried_tools: &[],
                spell_mods: &SpellModifiers::default(),
                cost: PowerCostCtx::NONE,
                predicted: ON,
                runes: None,
                combo_points: 0,
                auto_unshift: false,
                auto_self_cast: true,
                active_player: ActivePlayer {
                    store: Some(&me),
                    auras: None,
                },
                names: None,
                unit_store: None,
            };
            assert_eq!(
                spell_usable(5308, &execute, &spells, &ctx, &objects, &items, &commands, 0),
                (expect, false)
            );
        }
    }

    /// A player of `guid` on faction template `template` (1 human, 2 orc in
    /// [`crate::spell::targeting::corpse_fixture`]), carrying `UNIT_FLAG` `0x8`.
    fn player_of(guid: u64, template: u32) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(&[
            (0, guid as u32),
            (1, (guid >> 32) as u32),
            (2, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (
                benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                template,
            ),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]))
    }

    /// A group of one other guid, in party or raid-only.
    struct GroupOf {
        guid: u64,
        in_party: bool,
    }

    impl crate::target::GroupMembers for GroupOf {
        fn is_member(&self, guid: u64) -> bool {
            guid == self.guid
        }

        fn is_party_slot(&self, guid: u64) -> bool {
            self.in_party && guid == self.guid
        }
    }

    /// A slice of unit stores indexed by guid, for `0x718b70` in tests.
    struct Stores<'a>(&'a [&'a ObjectStore]);

    impl UnitStoreLookup for Stores<'_> {
        fn store(&self, guid: u64) -> Option<&ObjectStore> {
            self.0
                .iter()
                .copied()
                .find(|s| s.0.object_guid() == Some(guid))
        }
    }

    /// Leg 10 as `0x80b5d0` walks it, on Power Word: Shield's shape (ExcludeTargetAuraSpell
    /// Weakened Soul 6788, implicit target 21) and Hand of Protection's (ExcludeTargetAuraSpell
    /// Forbearance 61988, implicit target 57).
    #[test]
    fn the_target_leg_reads_the_target_or_the_player_under_auto_self_cast() {
        const SHIELD: u32 = 17;
        let me = player_of(0x10, 1);
        let ally = player_of(0x20, 1);
        let enemy = player_of(0x30, 2);
        let factions = crate::spell::targeting::corpse_fixture::factions();
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spells = Spells::empty_for_tests();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&me.0, &objects);
        let spell_mods = SpellModifiers::default();
        let (_, soul) = crate::units::unit_auras::aura_unit_for_test(&[6788]);
        let shield = SpellDisplay {
            exclude_target_aura_spell: 6788,
            implicit_target_a1: IMPLICIT_TARGET_FRIEND,
            ..Default::default()
        };
        let base = || UsableCtx {
            factions: Some(&factions),
            ..ctx(&me, &cooldowns, &reputations, &carried, &spell_mods)
        };
        let walk = |d: &SpellDisplay, c: &UsableCtx| {
            spell_usable(SHIELD, d, &spells, c, &objects, &items, &commands, 0).0
        };
        macro_rules! with {
            ($target:expr, $auto:expr) => {
                UsableCtx {
                    target_store: $target,
                    auto_self_cast: $auto,
                    ..base()
                }
            };
        }

        // autoSelfCast on: an enemy target moves the leg to us, so the shield is lit; off, the
        // enemy stays the unit and the assist check greys it.
        assert!(walk(&shield, &with!(Some(&enemy), true)));
        assert!(!walk(&shield, &with!(Some(&enemy), false)));
        assert!(walk(&shield, &with!(Some(&ally), false)));

        // Our own Weakened Soul greys it with no target and with the enemy, under autoSelfCast.
        for target in [None, Some(&enemy)] {
            let c = UsableCtx {
                active_player: ActivePlayer {
                    store: Some(&me),
                    auras: Some(&soul),
                },
                ..with!(target, true)
            };
            assert!(!walk(&shield, &c), "target {}", target.is_some());
        }
        // The enemy's own Weakened Soul does not: the leg reads us.
        let c = UsableCtx {
            target_auras: Some(&soul),
            ..with!(Some(&enemy), true)
        };
        assert!(walk(&shield, &c));
        // An assistable target is read itself: the ally's Weakened Soul greys it.
        let c = UsableCtx {
            target_auras: Some(&soul),
            ..with!(Some(&ally), true)
        };
        assert!(!walk(&shield, &c));
        // No target and autoSelfCast off: no unit, and an excluded aura alone passes.
        assert!(walk(&shield, &with!(None, false)));

        // Implicit 57 adds the party-or-raid test (`0x718d70`), implicit 35 the party-only test
        // (`0x718ca0`), both resolving controllers through `0x718b70`.
        let hand = SpellDisplay {
            exclude_target_aura_spell: 61988,
            implicit_target_a1: IMPLICIT_TARGET_PARTY,
            ..Default::default()
        };
        let party_only = SpellDisplay {
            exclude_target_aura_spell: 61988,
            implicit_target_a1: IMPLICIT_TARGET_PARTY_ONLY,
            ..Default::default()
        };
        assert!(!walk(&hand, &with!(Some(&ally), true)));
        let in_party = GroupOf {
            guid: 0x20,
            in_party: true,
        };
        let in_raid_only = GroupOf {
            guid: 0x20,
            in_party: false,
        };
        let c = UsableCtx {
            party: &in_party,
            ..with!(Some(&ally), true)
        };
        assert!(walk(&hand, &c));
        assert!(walk(&party_only, &c));
        let c_raid = UsableCtx {
            party: &in_raid_only,
            ..with!(Some(&ally), true)
        };
        assert!(walk(&hand, &c_raid));
        assert!(
            !walk(&party_only, &c_raid),
            "implicit 35 rejects a raid-only member"
        );
        assert!(walk(&hand, &with!(Some(&me), true)));
        // Our own pet (1 hop) and its minion (2 hops) share our controller (`0x718b70`), so
        // `0x52c680` passes them even outside a group.
        let own_pet = ObjectStore(ObjectFields::from_pairs(&[
            (0, 0x40),
            (1, 0),
            (2, 0x9),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, 0x10),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let pet_minion = ObjectStore(ObjectFields::from_pairs(&[
            (0, 0x41),
            (1, 0),
            (2, 0x9),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, 0x40),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let stores = Stores(&[&me, &own_pet, &pet_minion]);
        for target in [&own_pet, &pet_minion] {
            let c = UsableCtx {
                unit_store: Some(&stores),
                ..with!(Some(target), true)
            };
            assert!(
                walk(&hand, &c),
                "controller resolve passes own pet / 2-hop minion outside a group"
            );
        }
        assert!(
            walk(&hand, &with!(Some(&enemy), true)),
            "the enemy sends it to us"
        );

        // ExcludeTargetAuraState opens the leg on its own and fails on a unit holding the state.
        let excluded = SpellDisplay {
            exclude_target_aura_state: 2,
            ..Default::default()
        };
        let wounded = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 10),
            (benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x2),
        ]));
        assert!(!walk(&excluded, &with!(Some(&wounded), true)));
        assert!(walk(&excluded, &with!(Some(&ally), true)));
    }

    /// `0x8092b4`-`0x80931a`: leg 3 raises the count a reagent slot needs for each of the reagent item's spell blocks naming the cast spell with charges.
    #[test]
    fn a_reagent_items_own_cast_charges_raise_the_usable_walks_count() {
        use benilla_protocol::messages::ItemSpellEntry;
        let store = ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            100,
        )]));
        let mut items = Items::default();
        let mut template = crate::items::test_template("Charged reagent");
        template.spells = vec![ItemSpellEntry {
            index: 0,
            spell_id: 130,
            trigger: 0,
            charges: 1,
            cooldown_ms: 0,
            category: 0,
            category_cooldown_ms: 0,
        }];
        items.insert_template(17056, Some(template));
        let mut carried = std::collections::HashMap::new();
        carried.insert(17056u32, 2u32);
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spells = Spells::empty_for_tests();
        let spell_mods = SpellModifiers::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let d = SpellDisplay {
            reagents: [
                (17056, 2),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
            ],
            ..Default::default()
        };
        let c = UsableCtx {
            active_player: ActivePlayer {
                store: Some(&store),
                auras: None,
            },
            ..ctx(&store, &cooldowns, &reputations, &carried, &spell_mods)
        };
        assert_eq!(
            spell_usable(130, &d, &spells, &c, &objects, &items, &commands, 0),
            (false, false),
            "two held is short of the three this spell's own charged block needs"
        );
        assert_eq!(
            spell_usable(131, &d, &spells, &c, &objects, &items, &commands, 0),
            (true, false),
            "another spell needs only the two held"
        );
    }

    /// An item whose template flags hold `0x10000000` skips the whole token check (`0x80b7b4`): its use spell needs neither a tool nor a reagent, while the same item without the flag greys.
    #[test]
    fn an_items_no_reagent_cost_flag_waives_the_token_check() {
        use benilla_protocol::messages::ItemUseSpell;
        let store = ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            100,
        )]));
        let mut items = Items::default();
        let template = |flags| {
            let mut t = crate::items::test_template("Waiver item");
            t.flags = flags;
            t
        };
        items.insert_template(4000, Some(template(0x1000_0000)));
        items.insert_template(4001, Some(template(0)));
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                130u32,
                SpellDisplay {
                    totems: [2901, 0],
                    reagents: [
                        (17056, 1),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                    ],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        let carried = std::collections::HashMap::new();
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spell_mods = SpellModifiers::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let c = ctx(&store, &cooldowns, &reputations, &carried, &spell_mods);
        let use_spell = ItemUseSpell {
            spell_id: 130,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        };
        assert_eq!(
            item_usable(
                4000,
                Some(&use_spell),
                0,
                true,
                &c,
                Some(&spells),
                &objects,
                &items,
                &commands
            ),
            (true, false),
            "the flag waives tools and reagents alike"
        );
        assert_eq!(
            item_usable(
                4001,
                Some(&use_spell),
                0,
                true,
                &c,
                Some(&spells),
                &objects,
                &items,
                &commands
            ),
            (false, false),
            "without the flag the missing totem refuses"
        );
    }

    /// One ranged-slot spell's walk on a player: `weapon` is `(entry, class, subclass, ammo_type,
    /// instance flags, template flags, durability)`, `arrow` `(entry, class, subclass)`.
    #[allow(clippy::type_complexity)]
    fn ranged_walk(
        d: &SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    ) -> (bool, bool) {
        ranged_walk_inner(d, weapon, ammo_id, arrow, sub_classes, true)
    }

    /// [`ranged_walk`] with the weapon's template left uncached, the `Item.dbc` row alone present.
    #[allow(clippy::type_complexity)]
    fn ranged_walk_uncached(
        d: &SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    ) -> (bool, bool) {
        ranged_walk_inner(d, weapon, ammo_id, arrow, sub_classes, false)
    }

    #[allow(clippy::type_complexity)]
    fn ranged_walk_inner(
        d: &SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
        cache_weapon_template: bool,
    ) -> (bool, bool) {
        use crate::items::TestDeps;
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_FLAGS, FIELD_ITEM_MAXDURABILITY, FIELD_OBJECT_ENTRY,
            FIELD_OBJECT_TYPE, FIELD_PLAYER_AMMO_ID, FIELD_PLAYER_INV_SLOT_HEAD,
            FIELD_PLAYER_PACK_SLOT_1, FIELD_UNIT_HEALTH, FIELD_UNIT_POWER1,
        };
        const BOW_GUID: u64 = 0x4000_0000_0000_00b0;
        const ARROW_GUID: u64 = 0x4000_0000_0000_00a1;
        const SLOT_RANGED: u16 = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        let mut deps = TestDeps::new();
        let mut pairs = vec![
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_POWER1, 500),
        ];
        let mut item_dbc = std::collections::HashMap::new();
        if let Some((entry, class, subclass, ammo_type, flags, template_flags, (dur, max))) = weapon
        {
            pairs.push((SLOT_RANGED, BOW_GUID as u32));
            pairs.push((SLOT_RANGED + 1, (BOW_GUID >> 32) as u32));
            deps.spawn_item(
                BOW_GUID,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x2),
                    (FIELD_OBJECT_ENTRY, entry),
                    (FIELD_ITEM_FLAGS, flags),
                    (FIELD_ITEM_DURABILITY, dur),
                    (FIELD_ITEM_MAXDURABILITY, max),
                ]),
            );
            if cache_weapon_template {
                // Another class and subclass than the row's: the check must not read them.
                let mut t = crate::items::test_template("Bow");
                t.class = class + 1;
                t.subclass = subclass + 1;
                t.ammo_type = ammo_type;
                t.flags = template_flags;
                deps.items.insert_template(entry, Some(t));
            }
            item_dbc.insert(
                entry,
                benilla_formats::ItemDbcRow {
                    class: class as u8,
                    subclass: subclass as u8,
                    ..Default::default()
                },
            );
        }
        if let Some((entry, class, subclass)) = arrow {
            pairs.push((FIELD_PLAYER_PACK_SLOT_1, ARROW_GUID as u32));
            pairs.push((FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROW_GUID >> 32) as u32));
            deps.spawn_item(
                ARROW_GUID,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x2),
                    (FIELD_OBJECT_ENTRY, entry),
                ]),
            );
            item_dbc.insert(
                entry,
                benilla_formats::ItemDbcRow {
                    class: class as u8,
                    subclass: subclass as u8,
                    ..Default::default()
                },
            );
        }
        if ammo_id != 0 {
            pairs.push((FIELD_PLAYER_AMMO_ID, ammo_id));
        }
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs));
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let spells = Spells::empty_for_tests();
        let spell_mods = SpellModifiers::default();
        deps.with_objects(|objects, items, commands| {
            let carried = crate::windows::items::carried_counts(&store.0, objects);
            let mut c = ctx(&store, &cooldowns, &reputations, &carried, &spell_mods);
            c.sub_classes = sub_classes;
            c.item_dbc = Some(&item_dbc);
            spell_usable(1, d, &spells, &c, objects, items, commands, 0)
        })
    }

    fn ranged_spell(subclass: u32) -> SpellDisplay {
        SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << subclass,
            ..Default::default()
        }
    }

    /// A ranged-slot spell needs a usable item in slot 17: absent, broken and deprecated fail;
    /// usable and break-ignored pass; the flags read the item instance, not its template
    /// (`0x809415`-`0x809445`).
    #[test]
    fn a_ranged_slot_spell_needs_a_usable_ranged_item() {
        let d = ranged_spell(2);
        let bow = |flags, (dur, max)| Some((3001, 2, 2, 0, flags, 0, (dur, max)));
        let bowed = |flags, template_flags, (dur, max)| {
            Some((3001, 2, 2, 0, flags, template_flags, (dur, max)))
        };
        assert_eq!(ranged_walk(&d, None, 0, None, None), (false, false));
        assert_eq!(
            ranged_walk(&d, bow(0, (0, 45)), 0, None, None),
            (false, false),
            "broken"
        );
        assert_eq!(
            ranged_walk(&d, bow(0x10, (45, 45)), 0, None, None),
            (false, false),
            "deprecated"
        );
        assert_eq!(
            ranged_walk(&d, bow(0x8, (0, 45)), 0, None, None),
            (true, false),
            "break ignored"
        );
        assert_eq!(
            ranged_walk(&d, bowed(0, 0x8, (0, 45)), 0, None, None),
            (false, false),
            "a template 0x8 does not spare a broken item"
        );
        assert_eq!(
            ranged_walk(&d, bowed(0, 0x10, (45, 45)), 0, None, None),
            (true, false),
            "a template 0x10 does not bar a sound item"
        );
        assert_eq!(
            ranged_walk(&d, bow(0, (45, 45)), 0, None, None),
            (true, false)
        );
    }

    /// The ammo leg: no ammo selected or none carried fails; a carried class 6 item of the
    /// selected entry and the weapon's ammo subtype passes; wrong subtype or class fails.
    #[test]
    fn the_ammo_leg_needs_the_selected_ammo_carried_of_its_type() {
        let d = ranged_spell(2);
        let bow = Some((3001, 2, 2, 2, 0, 0, (45, 45)));
        const AMMO: u32 = 2512;
        assert_eq!(
            ranged_walk(&d, bow, 0, Some((AMMO, 6, 2)), None),
            (false, false),
            "no ammo selected"
        );
        assert_eq!(
            ranged_walk(&d, bow, AMMO, None, None),
            (false, false),
            "selected but none carried"
        );
        assert_eq!(
            ranged_walk(&d, bow, AMMO, Some((AMMO, 6, 3)), None),
            (false, false),
            "another subtype"
        );
        assert_eq!(
            ranged_walk(&d, bow, AMMO, Some((AMMO, 2, 2)), None),
            (false, false),
            "another class"
        );
        assert_eq!(
            ranged_walk(&d, bow, AMMO, Some((AMMO, 6, 2)), None),
            (true, false)
        );
    }

    /// The ammo search reads the carried item's class and subclass from `Item.dbc`
    /// (`0x7ffd60` -> `0x707220`/`0x707250`): a carried selected ammo with its row and no template passes.
    #[test]
    fn a_carried_selected_ammo_with_a_dbc_row_and_no_template_passes() {
        let d = ranged_spell(2);
        let bow = Some((3001, 2, 2, 2, 0, 0, (45, 45)));
        const AMMO: u32 = 2512;
        assert_eq!(
            ranged_walk(&d, bow, AMMO, Some((AMMO, 6, 2)), None),
            (true, false),
            "no query answer is needed for the carried ammo"
        );
    }

    /// The equipped-item search reads the worn item's class and subclass from `Item.dbc`
    /// (`0x6de2e5`, `0x6de2f7` -> `0x707220`, `0x707250`), whatever its template says.
    #[test]
    fn the_equipped_item_search_reads_class_and_subclass_from_item_dbc_without_a_template() {
        let d = ranged_spell(2);
        assert_eq!(
            ranged_walk_uncached(&d, Some((3001, 2, 3, 2, 0, 0, (45, 45))), 0, None, None),
            (false, false),
            "the Item.dbc row's wrong subclass refuses without a template"
        );
        assert_eq!(
            ranged_walk(&d, Some((3001, 2, 3, 2, 0, 0, (45, 45))), 0, None, None),
            (false, false),
            "the template's subclass does not stand in for the row"
        );
        assert_eq!(
            ranged_walk_uncached(&d, Some((3001, 2, 2, 2, 0, 0, (0, 45))), 0, None, None),
            (false, false),
            "a broken item refuses without a template"
        );
        assert_eq!(
            ranged_walk_uncached(&d, Some((3001, 2, 2, 2, 0x10, 0, (45, 45))), 0, None, None),
            (false, false),
            "a deprecated item refuses without a template"
        );
        assert_eq!(
            ranged_walk_uncached(&d, Some((3001, 2, 2, 2, 0, 0, (45, 45))), 0, None, None),
            (true, false),
            "the row alone satisfies the search"
        );
    }

    /// A slot whose guid names no item object is skipped (`0x6de2b4` -> `0x6de310`), not a match.
    #[test]
    fn a_worn_slot_with_no_item_object_is_skipped() {
        use crate::items::TestDeps;
        const INV_MAINHAND: u16 = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD
            + 2 * crate::items::EQUIPMENT_SLOT_MAINHAND as u16;
        let mut deps = TestDeps::new();
        let store = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 1 << 3),
            (INV_MAINHAND, 0x2a),
        ]));
        let item_dbc = std::collections::HashMap::from([(
            3001u32,
            benilla_formats::ItemDbcRow {
                class: 2,
                subclass: 7,
                ..Default::default()
            },
        )]);
        let d = SpellDisplay {
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            ..Default::default()
        };
        deps.with_objects(|objects, items, commands| {
            assert!(!equipped_item_fits(
                &d,
                &store,
                objects,
                items,
                commands,
                Some(&item_dbc)
            ));
        });
    }

    /// A weapon subclass whose `ItemSubClass` flags carry `0x10` skips the ammo leg (`0x809540`);
    /// with the catalog absent the leg still refuses.
    #[test]
    fn a_thrown_or_wand_subclass_skips_the_ammo_leg() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let sub_classes = benilla_formats::load_item_sub_classes(&mut chain).expect("subclasses");
        let subclass = (0..32)
            .find(|&s| sub_classes.flags(2, s) & 0x10 != 0)
            .expect("a weapon subclass flagged 0x10");
        let d = ranged_spell(subclass);
        let weapon = Some((3001, 2, subclass, 2, 0, 0, (45, 45)));
        assert_eq!(
            ranged_walk(&d, weapon, 0, None, Some(&sub_classes)),
            (true, false),
            "thrown or wand needs no ammo"
        );
        assert_eq!(
            ranged_walk(&d, weapon, 0, None, None),
            (false, false),
            "the flag test is what skips the leg"
        );
        assert_eq!(
            ranged_walk_uncached(&d, weapon, 0, None, Some(&sub_classes)),
            (true, false),
            "the row's subclass skips the leg with no template cached"
        );
    }

    /// The off-hand half of `AttributesEx3 0x1000400` (`0x8094a3`): a main-hand weapon alone fails.
    #[test]
    fn a_both_hands_requirement_needs_the_off_hand_too() {
        const MAIN: u64 = 0x4000_0000_0000_00b1;
        const OFF: u64 = 0x4000_0000_0000_00b2;
        use crate::items::TestDeps;
        use benilla_protocol::field::{
            FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE, FIELD_PLAYER_INV_SLOT_HEAD,
        };
        let d = SpellDisplay {
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            attributes_ex3: 0x0100_0400,
            ..Default::default()
        };
        let walk = |off: Option<u64>| {
            let mut deps = TestDeps::new();
            let main_field = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 15;
            let off_field = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 16;
            let mut pairs = vec![
                (FIELD_OBJECT_TYPE, 0x19),
                (main_field, MAIN as u32),
                (main_field + 1, (MAIN >> 32) as u32),
            ];
            for (guid, field) in [(Some(MAIN), main_field), (off, off_field)] {
                let Some(guid) = guid else { continue };
                if field == off_field {
                    pairs.push((field, guid as u32));
                    pairs.push((field + 1, (guid >> 32) as u32));
                }
                deps.spawn_item(
                    guid,
                    benilla_protocol::ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, 3001)]),
                );
            }
            deps.items.insert_template(
                3001,
                Some(benilla_protocol::ItemInfo {
                    class: 2,
                    subclass: 7,
                    ..crate::items::test_template("Sword")
                }),
            );
            let item_dbc = std::collections::HashMap::from([(
                3001u32,
                benilla_formats::ItemDbcRow {
                    class: 2,
                    subclass: 7,
                    ..Default::default()
                },
            )]);
            let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs));
            let cooldowns = Cooldowns::default();
            let reputations = Reputations::default();
            let spells = Spells::empty_for_tests();
            let spell_mods = SpellModifiers::default();
            let _ = OFF;
            deps.with_objects(|objects, items, commands| {
                let carried = std::collections::HashMap::new();
                let mut c = ctx(&store, &cooldowns, &reputations, &carried, &spell_mods);
                c.sub_classes = None;
                c.item_dbc = Some(&item_dbc);
                spell_usable(1, &d, &spells, &c, objects, items, commands, 0)
            })
        };
        assert_eq!(walk(None), (false, false), "main hand alone");
        assert_eq!(walk(Some(OFF)), (true, false), "both hands");
    }

    /// One bar slot word for the totem-cost tests.
    fn slot_word(slot: u8, action: u32, kind: u8) -> benilla_protocol::messages::ActionButton {
        benilla_protocol::messages::ActionButton { slot, action, kind }
    }

    /// A totem spell row for the cost tests: `AttributesEx7` `0x20` when `totem`.
    fn totem_spell(id: u32, mana_cost: u32, totem: bool) -> (u32, SpellDisplay) {
        (
            id,
            SpellDisplay {
                id,
                mana_cost,
                attributes_ex7: if totem { 0x20 } else { 0 },
                ..Default::default()
            },
        )
    }

    /// A spell carrying effect 97 on all three slots, each naming `(first, count)`.
    fn call_spell(mana_cost: u32, effects: [(i32, i32); 3]) -> SpellDisplay {
        SpellDisplay {
            mana_cost,
            effects: [EFFECT_CAST_BUTTON; 3],
            effect_misc_value: effects.map(|e| e.0),
            effect_misc_value_b: effects.map(|e| e.1),
            ..Default::default()
        }
    }

    /// The caster's fields: object type `ty` at level 60.
    fn cost_caster(ty: u32) -> ObjectFields {
        ObjectFields::from_pairs(&[(OBJECT_TYPE, ty), (UNIT_LEVEL, 60)])
    }

    /// The bar state the totem branch reads, owned for one test.
    struct TotemBar {
        slots: crate::windows::action::ActionSlots,
        bound: crate::windows::macros::MacroBoundSpells,
        pet_bar: crate::windows::pet::PetBar,
        items: Items,
        catalog: benilla_formats::SpellCatalog,
    }

    impl TotemBar {
        fn new(rows: Vec<(u32, SpellDisplay)>) -> Self {
            Self {
                slots: Default::default(),
                bound: Default::default(),
                pet_bar: Default::default(),
                items: Default::default(),
                catalog: benilla_formats::SpellCatalog::from_displays(rows.into_iter().collect()),
            }
        }

        fn set(&mut self, slot: u8, action: u32, kind: u8) -> &mut Self {
            self.slots
                .buttons
                .insert(slot, slot_word(slot, action, kind));
            self
        }

        fn ctx(&self) -> PowerCostCtx<'_> {
            PowerCostCtx {
                player: None,
                slots: Some(&self.slots),
                bound: Some(&self.bound),
                pet_bar: Some(&self.pet_bar),
                catalog: Some(&self.catalog),
                skill_lines: None,
                items: Some(&self.items),
            }
        }
    }

    fn call_cost(bar: &TotemBar, call: &SpellDisplay, caster: &ObjectFields) -> u32 {
        power_cost_at(call, caster, 60, &SpellModifiers::default(), &bar.ctx())
    }

    #[test]
    fn a_pet_caster_takes_no_totem_branch() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let mut bar = TotemBar::new(vec![totem_spell(101, 40, true)]);
        bar.set(132, 101, ACTION_KIND_SPELL);
        let call = call_spell(10, [(0, 1), (0, 0), (0, 0)]);
        assert_eq!(call_cost(&bar, &call, &cost_caster(TYPE_PLAYER)), 50);
        assert_eq!(call_cost(&bar, &call, &cost_caster(TYPE_UNIT)), 10);
    }

    #[test]
    fn a_spell_without_effect_97_takes_no_totem_branch() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let mut bar = TotemBar::new(vec![totem_spell(101, 40, true)]);
        bar.set(132, 101, ACTION_KIND_SPELL);
        // Another effect whose misc values would name slot 132 if effect 97 were not tested.
        let plain = SpellDisplay {
            mana_cost: 10,
            effects: [6, 0, 0],
            effect_misc_value: [0, 0, 0],
            effect_misc_value_b: [1, 0, 0],
            ..Default::default()
        };
        assert_eq!(call_cost(&bar, &plain, &cost_caster(TYPE_PLAYER)), 10);
    }

    #[test]
    fn the_slot_range_bounds_read_unsigned() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let mut bar = TotemBar::new(vec![totem_spell(101, 40, true), totem_spell(102, 50, true)]);
        bar.set(131, 102, ACTION_KIND_SPELL);
        bar.set(132, 101, ACTION_KIND_SPELL);
        bar.set(142, 101, ACTION_KIND_SPELL);
        bar.set(143, 102, ACTION_KIND_SPELL);
        bar.set(144, 102, ACTION_KIND_SPELL);
        let cost = |first, count| {
            call_cost(
                &bar,
                &call_spell(10, [(first, count), (0, 0), (0, 0)]),
                &cost_caster(TYPE_PLAYER),
            )
        };
        assert_eq!(cost(12, 1), 10, "first 12 skips");
        // -1 wraps the sum to 0: only the unsigned first < 12 check refuses slot 131's totem.
        assert_eq!(cost(-1, 1), 10, "a negative first reads unsigned");
        assert_eq!(cost(10, 3), 10, "first + count 13 skips");
        assert_eq!(cost(10, 2), 100, "first + count 12 counts both");
        assert_eq!(cost(0, 0), 10, "count 0 skips");
        assert_eq!(cost(10, -1), 10, "count negative skips");
        assert_eq!(cost(4, -4), 10, "count negative after the sum check");
    }

    #[test]
    fn a_slot_s_spell_must_be_a_totem_and_empty_slots_are_skipped() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        // A trap row at id 0: an empty slot's 0 must skip before the lookup (`0x8015c6`).
        let mut bar = TotemBar::new(vec![
            totem_spell(101, 40, true),
            totem_spell(102, 30, false),
            totem_spell(0, 77, true),
        ]);
        bar.set(132, 102, ACTION_KIND_SPELL);
        let call = call_spell(10, [(0, 1), (0, 0), (0, 0)]);
        let p = cost_caster(TYPE_PLAYER);
        assert_eq!(call_cost(&bar, &call, &p), 10, "no AttributesEx7 0x20");
        bar.set(132, 101, ACTION_KIND_SPELL);
        assert_eq!(call_cost(&bar, &call, &p), 50, "a totem");
        bar.set(132, 999, ACTION_KIND_SPELL);
        assert_eq!(call_cost(&bar, &call, &p), 10, "row missing");
        bar.slots.buttons.clear();
        assert_eq!(call_cost(&bar, &call, &p), 10, "empty slot");
    }

    #[test]
    fn macro_and_item_slots_resolve_their_bound_or_use_spell() {
        use benilla_protocol::messages::{ItemUseSpell, ACTION_KIND_ITEM, ACTION_KIND_MACRO};
        use benilla_ui::frames::macros::run::BoundSpell;
        // Rows the skips must refuse: an unresolved macro's -1 (`0x8015ca`) and an empty slot's 0 (`0x8015c6`).
        let mut bar = TotemBar::new(vec![
            totem_spell(101, 40, true),
            totem_spell(102, 30, true),
            totem_spell(u32::MAX, 1000, true),
            totem_spell(0, 1000, true),
        ]);
        let p = cost_caster(TYPE_PLAYER);
        let call = call_spell(10, [(0, 2), (0, 0), (0, 0)]);
        bar.bound.0.insert(7, BoundSpell::Spell(101));
        bar.set(132, 7, ACTION_KIND_MACRO);
        bar.bound.0.insert(8, BoundSpell::PetSpell(102));
        bar.set(133, 8, ACTION_KIND_MACRO);
        assert_eq!(call_cost(&bar, &call, &p), 80, "bound spells");
        let item = |spell_id| {
            let mut t = crate::items::test_template("Totem Item");
            t.use_spell = Some(ItemUseSpell {
                spell_id,
                cooldown_ms: 0,
                category: 0,
                category_cooldown_ms: 0,
            });
            t
        };
        bar.items.insert_template(500, Some(item(101)));
        bar.items.insert_template(501, Some(item(102)));
        bar.slots.buttons.clear();
        bar.set(132, 500, ACTION_KIND_ITEM);
        bar.bound.0.insert(9, BoundSpell::Item(501));
        bar.set(133, 9, ACTION_KIND_MACRO);
        assert_eq!(call_cost(&bar, &call, &p), 80, "item use spells");
        bar.bound.0.insert(10, BoundSpell::Unresolved);
        bar.set(133, 10, ACTION_KIND_MACRO);
        assert_eq!(call_cost(&bar, &call, &p), 50, "unresolved macro -1");
        bar.bound.0.insert(11, BoundSpell::None);
        bar.set(133, 11, ACTION_KIND_MACRO);
        assert_eq!(call_cost(&bar, &call, &p), 50, "a macro without a spell");
        bar.set(133, 9999, ACTION_KIND_ITEM);
        assert_eq!(call_cost(&bar, &call, &p), 50, "item template missing");
        let mut pet = crate::windows::pet::PetBar::default();
        pet.spells.pet_guid = 0x77;
        pet.spells.bar[0] = benilla_protocol::messages::PetActionEntry::from((1u32 << 24) | 102);
        bar.pet_bar = pet;
        bar.set(133, 0, crate::windows::action::ACTION_KIND_PET);
        assert_eq!(call_cost(&bar, &call, &p), 80, "pet action spell");
    }

    #[test]
    fn every_effect_sums_and_a_slot_named_twice_counts_twice() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let mut bar = TotemBar::new(vec![totem_spell(101, 40, true), totem_spell(102, 30, true)]);
        bar.set(132, 101, ACTION_KIND_SPELL);
        bar.set(133, 102, ACTION_KIND_SPELL);
        let p = cost_caster(TYPE_PLAYER);
        let two = call_spell(10, [(0, 1), (1, 1), (0, 0)]);
        assert_eq!(call_cost(&bar, &two, &p), 80, "two effects");
        let twice = call_spell(10, [(0, 1), (0, 1), (0, 0)]);
        assert_eq!(call_cost(&bar, &twice, &p), 90, "one slot twice");
    }

    #[test]
    fn an_inner_totem_pays_its_own_percentage_and_op_14_before_the_sum() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let inner = SpellDisplay {
            id: 101,
            mana_cost: 100,
            mana_cost_pct: 20,
            attributes_ex7: 0x20,
            spell_family: 3,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let mut bar = TotemBar::new(vec![(101, inner), totem_spell(102, 30, true)]);
        bar.set(132, 101, ACTION_KIND_SPELL);
        bar.set(133, 102, ACTION_KIND_SPELL);
        // Base mana 500: the inner spell's 20% adds 100; op 14's flat +10 then 50% scales it.
        let caster = ObjectFields::from_pairs(&[
            (OBJECT_TYPE, TYPE_PLAYER),
            (UNIT_LEVEL, 60),
            (benilla_protocol::field::FIELD_UNIT_BASE_MANA, 500),
        ]);
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(true, 5, OP_COST, 10);
        mods.set(false, 5, OP_COST, -50);
        let call = call_spell(10, [(0, 2), (0, 0), (0, 0)]);
        // The call (family 0) pays no op 14: 10 + 30 + ((100 + 100) + 10) * 50 / 100.
        assert_eq!(power_cost_at(&call, &caster, 60, &mods, &bar.ctx()), 145);
    }

    #[test]
    fn the_final_clamp_runs_after_the_sum() {
        use benilla_protocol::messages::ACTION_KIND_SPELL;
        let mut bar = TotemBar::new(vec![
            totem_spell(101, 30, true),
            totem_spell(102, 200, true),
        ]);
        bar.set(132, 101, ACTION_KIND_SPELL);
        bar.set(133, 102, ACTION_KIND_SPELL);
        let call = SpellDisplay {
            mana_cost: 0,
            effects: [EFFECT_CAST_BUTTON; 3],
            effect_misc_value: [0, 1, 0],
            effect_misc_value_b: [1, 1, 0],
            spell_family: 3,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let caster = cost_caster(TYPE_PLAYER);
        // The call's own op 14 flat -100 drives it below zero; the inner costs add after.
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(true, 5, OP_COST, -100);
        assert_eq!(
            power_cost_at(&call, &caster, 60, &mods, &bar.ctx()),
            130,
            "-100 + 30 + 200"
        );
        bar.slots.buttons.remove(&133);
        assert_eq!(
            power_cost_at(&call, &caster, 60, &mods, &bar.ctx()),
            0,
            "-100 + 30 + 30 clamps at 0"
        );
    }

    /// A player skill slot: `line` at `value`, max 375.
    fn skill_cell(slot: u16, line: u32, value: u16) -> [(u16, u32); 2] {
        let base = benilla_protocol::field::FIELD_PLAYER_SKILL_INFO_1_1 + 3 * slot;
        [(base, line), (base + 1, u32::from(value) | 375 << 16)]
    }

    #[test]
    fn the_per_level_term_reads_the_spells_rank_over_five() {
        use benilla_formats::SkillLineCatalog;
        const SPELL: u32 = 700;
        const LINE: u32 = 65;
        let spell = |max_level| SpellDisplay {
            id: SPELL,
            mana_cost: 100,
            mana_cost_per_level: 3,
            base_level: 10,
            max_level,
            ..Default::default()
        };
        let skill = SkillLineCatalog::from_spell_lines([(SPELL, LINE)]);
        let mut fields = vec![
            (OBJECT_TYPE, TYPE_PLAYER),
            (UNIT_LEVEL, 60),
            (OBJECT_GUID, MY_GUID as u32),
            (OBJECT_GUID + 1, (MY_GUID >> 32) as u32),
        ];
        fields.extend(skill_cell(0, LINE, 100));
        let store = ObjectStore(ObjectFields::from_pairs(&fields));
        let ctx = PowerCostCtx {
            player: Some(&store),
            slots: None,
            bound: None,
            pet_bar: None,
            catalog: None,
            skill_lines: Some(&skill),
            items: None,
        };
        // 100 skill over five is 20: 100 + 3 * (20 - 10), not the unit level 60.
        assert_eq!(
            power_cost(&spell(0), &store, &SpellModifiers::default(), &ctx),
            130
        );
        // `maxLevel` 15 caps the rank at 15.
        assert_eq!(
            power_cost(&spell(15), &store, &SpellModifiers::default(), &ctx),
            115
        );
        // A pet reads its own level times five, capped by `maxLevel`.
        let pet = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, TYPE_UNIT),
            (UNIT_LEVEL, 12),
        ]));
        let pet_ctx = PowerCostCtx {
            player: Some(&store),
            ..ctx
        };
        assert_eq!(caster_spell_level(&spell(0), &pet.0, &pet_ctx), 12);
        // `maxLevel` 10 caps a level-12 pet's rank at 10.
        assert_eq!(caster_spell_level(&spell(10), &pet.0, &pet_ctx), 10);
        let pet_mana = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, TYPE_UNIT),
            (UNIT_LEVEL, 12),
            (benilla_protocol::field::FIELD_UNIT_POWER1, 106),
        ]));
        assert!(can_afford(
            &spell(15),
            &pet_mana,
            &SpellModifiers::default(),
            ON,
            &pet_ctx
        ));
        let pet_low = ObjectStore(ObjectFields::from_pairs(&[
            (OBJECT_TYPE, TYPE_UNIT),
            (UNIT_LEVEL, 12),
            (benilla_protocol::field::FIELD_UNIT_POWER1, 105),
        ]));
        assert!(!can_afford(
            &spell(15),
            &pet_low,
            &SpellModifiers::default(),
            ON,
            &pet_ctx
        ));
    }

    #[test]
    fn the_per_level_term_follows_the_weapon_skill_swap() {
        use benilla_formats::{SkillLineCatalog, SpellCatalog};
        const SPELL: u32 = 701;
        const WEAPON: u32 = 702;
        const LINE: u32 = 65;
        const WLINE: u32 = 66;
        const ENTRY: u32 = 500;
        let strike = || SpellDisplay {
            id: SPELL,
            mana_cost: 100,
            mana_cost_per_level: 2,
            base_level: 10,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            ..Default::default()
        };
        let weapon = SpellDisplay {
            id: WEAPON,
            attributes: 0x40,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            ..Default::default()
        };
        let catalog = SpellCatalog::from_displays(
            [(SPELL, strike()), (WEAPON, weapon)].into_iter().collect(),
        );
        let skill = SkillLineCatalog::from_spell_lines([(SPELL, LINE), (WEAPON, WLINE)]);
        let mut items = Items::default();
        let mut sword = crate::items::test_template("Sword");
        sword.class = 2;
        sword.subclass = 7;
        items.insert_template(ENTRY, Some(sword));
        let mut fields = vec![
            (OBJECT_TYPE, TYPE_PLAYER),
            (UNIT_LEVEL, 60),
            (OBJECT_GUID, MY_GUID as u32),
            (OBJECT_GUID + 1, (MY_GUID >> 32) as u32),
            (
                benilla_protocol::field::player_visible_item_entry_field(15),
                ENTRY,
            ),
        ];
        fields.extend(skill_cell(0, WLINE, 350));
        fields.extend(skill_cell(1, LINE, 100));
        let store = ObjectStore(ObjectFields::from_pairs(&fields));
        let ctx = PowerCostCtx {
            player: Some(&store),
            slots: None,
            bound: None,
            pet_bar: None,
            catalog: Some(&catalog),
            skill_lines: Some(&skill),
            items: Some(&items),
        };
        // Swords 350 over five is 70, not the spell's own line's 100 over five (20).
        assert_eq!(
            power_cost(&strike(), &store, &SpellModifiers::default(), &ctx),
            220
        );
        // Without the worn sword's template the spell stays on its own line.
        let bare = PowerCostCtx { items: None, ..ctx };
        assert_eq!(
            power_cost(&strike(), &store, &SpellModifiers::default(), &bare),
            120
        );
    }

    #[test]
    fn the_per_second_cost_reads_the_rank_and_op_14_only_when_positive() {
        let spell = |mana_per_second, per_level, base_level| SpellDisplay {
            mana_per_second,
            mana_per_second_per_level: per_level,
            base_level,
            spell_family: 3,
            spell_family_flags: 1 << 5,
            ..Default::default()
        };
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        // Flat 100 is ignored; the percentage 50 applies.
        mods.set(true, 5, OP_COST, 100);
        mods.set(false, 5, OP_COST, -50);
        // Rank 30 less base 10 is 20: 10 + 3 * 20 = 70, halved is 35.
        assert_eq!(power_cost_per_second_at(&spell(10, 3, 10), 30, &mods), 35);
        // The division truncates toward zero: 7 * 50 / 100 = 3.
        assert_eq!(power_cost_per_second_at(&spell(7, 0, 0), 10, &mods), 3);
        // A positive sum the modifier brings to a fraction truncates too: 25 * 50 / 100 = 12.
        assert_eq!(power_cost_per_second_at(&spell(10, 3, 10), 15, &mods), 12);
        // A nonpositive sum skips op 14 and is returned as it stands.
        assert_eq!(power_cost_per_second_at(&spell(0, 3, 10), 0, &mods), -30);
        assert_eq!(power_cost_per_second_at(&spell(0, 0, 0), 0, &mods), 0);
        // Without the class match the raw sum stands.
        assert_eq!(
            power_cost_per_second_at(&spell(10, 3, 10), 30, &SpellModifiers::default()),
            70
        );
    }

    /// The walk on `store` with `held` auras and `set`'s context changes.
    fn walk_gate(
        spells: &Spells,
        d: &SpellDisplay,
        store: &ObjectStore,
        held: &[u32],
        set: impl FnOnce(&mut UsableCtx),
    ) -> bool {
        let cooldowns = Cooldowns::default();
        let reputations = Reputations::default();
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let carried = crate::windows::items::carried_counts(&store.0, &objects);
        let spell_mods = SpellModifiers::default();
        let slots: Vec<(u8, u32, u8)> = (0u8..).zip(held).map(|(i, &s)| (i, s, 1)).collect();
        let auras = crate::units::unit_auras::UnitAuras::of(1, &slots);
        let mut c = ctx(store, &cooldowns, &reputations, &carried, &spell_mods);
        c.self_auras = Some(&auras);
        set(&mut c);
        spell_usable(1, d, spells, &c, &objects, &items, &commands, 0).0
    }

    fn gate(d: &SpellDisplay, store: &ObjectStore) -> bool {
        walk_gate(&Spells::empty_for_tests(), d, store, &[], |_| {})
    }

    fn attack_by_effect() -> SpellDisplay {
        SpellDisplay {
            effects: [78, 0, 0],
            ..Default::default()
        }
    }

    fn attack_by_attribute() -> SpellDisplay {
        SpellDisplay {
            attributes: 0x2,
            ..Default::default()
        }
    }

    /// The spells `0x7fcc70` names, one per attribute word and bit.
    fn restricted_abilities() -> [SpellDisplay; 4] {
        let d = SpellDisplay::default;
        [
            SpellDisplay {
                attributes: 0x4,
                ..d()
            },
            SpellDisplay {
                attributes: 0x400,
                ..d()
            },
            SpellDisplay {
                attributes_ex: 0x200,
                ..d()
            },
            SpellDisplay {
                attributes_ex2: 0x10_0000,
                ..d()
            },
        ]
    }

    const PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;

    /// `0x80b628`: the locked-out flag refuses attacks and restricted abilities alone, and skips
    /// the attacks-only test.
    #[test]
    fn the_locked_out_player_flag_refuses_attacks_and_restricted_abilities() {
        let me = player(&[(PLAYER_FLAGS, 0x0100_0000)]);
        for d in [attack_by_effect(), attack_by_attribute()]
            .into_iter()
            .chain(restricted_abilities())
        {
            assert!(gate(&d, &player(&[])), "no flag");
            assert!(!gate(&d, &me));
        }
        assert!(gate(&SpellDisplay::default(), &me));
        let both = player(&[(PLAYER_FLAGS, 0x0180_0000)]);
        assert!(gate(&SpellDisplay::default(), &both));
    }

    /// `0x80b648`: the attacks-only flag refuses everything that is not an attack.
    #[test]
    fn the_attacks_only_player_flag_refuses_all_but_attacks() {
        let me = player(&[(PLAYER_FLAGS, 0x0080_0000)]);
        assert!(!gate(&SpellDisplay::default(), &me));
        for d in restricted_abilities() {
            assert!(!gate(&d, &me));
        }
        assert!(gate(&attack_by_effect(), &me));
        assert!(gate(&attack_by_attribute(), &me));
    }

    /// `0x80b5fc`: a caster that is not the active player (a pet) passes both player-flag gates.
    #[test]
    fn the_player_flag_gates_are_the_active_players_alone() {
        let pet = player(&[(PLAYER_FLAGS, 0x0180_0000)]);
        let spells = Spells::empty_for_tests();
        for flags in [0x0100_0000, 0x0080_0000] {
            let caster = player(&[(PLAYER_FLAGS, flags)]);
            assert!(walk_gate(
                &spells,
                &restricted_abilities()[0],
                &caster,
                &[],
                |c| {
                    c.active_player.store = None;
                }
            ));
        }
        assert!(!gate(&restricted_abilities()[0], &pet));
    }

    fn on_map(instance_type: Option<u32>, d: &SpellDisplay) -> bool {
        walk_gate(&Spells::empty_for_tests(), d, &player(&[]), &[], |c| {
            c.instance_type = instance_type;
        })
    }

    /// `0x80b6b1`-`0x80b6b9`: in an arena either cooldown past 900000 ms, signed, refuses.
    #[test]
    fn an_arena_refuses_a_spell_with_a_cooldown_past_15_minutes() {
        let d = |recovery_ms, category_recovery_ms| SpellDisplay {
            recovery_ms,
            category_recovery_ms,
            ..Default::default()
        };
        for (long, short) in [
            (d(900_001, 0), d(900_000, 0)),
            (d(0, 900_001), d(0, 900_000)),
        ] {
            assert!(!on_map(Some(4), &long));
            assert!(on_map(Some(4), &short), "strict");
            for elsewhere in [None, Some(0), Some(3)] {
                assert!(on_map(elsewhere, &long), "{elsewhere:?}");
            }
        }
        assert!(on_map(Some(4), &d(u32::MAX, u32::MAX)), "signed");
    }

    /// `0x80b6bb`, `0x80b6a4`: `AttributesEx4` `0x10000` refuses in an arena, and `0x20000` passes
    /// the whole arena leg.
    #[test]
    fn an_arena_reads_the_two_arena_attributes() {
        let d = |attributes_ex4, recovery_ms| SpellDisplay {
            attributes_ex4,
            recovery_ms,
            ..Default::default()
        };
        assert!(!on_map(Some(4), &d(0x1_0000, 0)));
        assert!(on_map(Some(0), &d(0x1_0000, 0)));
        assert!(on_map(Some(4), &d(0x3_0000, 0)), "exempt");
        assert!(on_map(Some(4), &d(0x2_0000, 3_600_000)), "exempt");
    }

    /// `0x80b6cc`: `AttributesEx6` `0x2` refuses on a map with a row that is no arena.
    #[test]
    fn an_arena_only_spell_greys_on_any_other_map() {
        let d = SpellDisplay {
            attributes_ex6: 0x2,
            ..Default::default()
        };
        for other in [0, 1, 2, 3] {
            assert!(!on_map(Some(other), &d), "{other}");
        }
        assert!(on_map(Some(4), &d));
        assert!(on_map(None, &d), "no row");
        let exempt = SpellDisplay {
            attributes_ex4: 0x2_0000,
            ..d
        };
        assert!(on_map(Some(4), &exempt), "the exempt arena spell too");
    }

    const FLAGS_FIELD: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const CC_AURA: u32 = 900;

    /// A unit under `flags` (bit 3 beside them) that is not in control of itself.
    fn flagged(flags: u32) -> ObjectStore {
        player(&[(FLAGS_FIELD, (1 << 3) | flags)])
    }

    fn uncontrolled(spells: &Spells, d: &SpellDisplay, store: &ObjectStore, held: &[u32]) -> bool {
        walk_gate(spells, d, store, held, |c| c.has_control = false)
    }

    /// A catalog whose `CC_AURA` applies `aura_type`, with mechanic 5.
    fn cc_spells(aura_type: u32) -> Spells {
        let mut aura = SpellDisplay {
            mechanic: 5,
            ..Default::default()
        };
        aura.effect_apply_aura[0] = aura_type;
        let mut spells = Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(CC_AURA, aura)].into_iter().collect());
        spells
    }

    /// A spell that cancels `CC_AURA`: a mechanic immunity under `AttributesEx` `0x8000`.
    fn breaker() -> SpellDisplay {
        let mut d = SpellDisplay {
            attributes_ex: 0x8000,
            effects: [6, 0, 0],
            ..Default::default()
        };
        d.effect_apply_aura[0] = 77;
        d.effect_misc_value[0] = 5;
        d
    }

    /// `0x80b6d6`, `0x80b6e4`: without control every spell greys, a stunned caster's too, unless
    /// the call ignores control.
    #[test]
    fn no_control_greys_a_spell_unless_the_call_ignores_control() {
        let spells = Spells::empty_for_tests();
        let d = SpellDisplay::default();
        for flags in [0, 0x4_0000, 0x80_0000, 0x40_0000, 0x10_0000] {
            let me = flagged(flags);
            assert!(!uncontrolled(&spells, &d, &me, &[]), "{flags:#x}");
            assert!(walk_gate(&spells, &d, &me, &[], |_| {}), "control held");
            assert!(walk_gate(&spells, &d, &me, &[], |c| {
                c.has_control = false;
                c.ignore_control = true;
            }));
        }
    }

    /// `0x80b6fa`-`0x80b75b`: fear and confusion each pass their own `AttributesEx5` bit, or a
    /// spell that cancels their aura, type 7 and 5.
    #[test]
    fn a_feared_or_confused_caster_keeps_what_works_through_it() {
        for (flag, other_flag, ex5, aura_type) in [
            (0x80_0000, 0x40_0000, 0x2_0000, 7),
            (0x40_0000, 0x80_0000, 0x4_0000, 5),
        ] {
            let spells = cc_spells(aura_type);
            let me = flagged(flag);
            let works_through = SpellDisplay {
                attributes_ex5: ex5,
                ..Default::default()
            };
            assert!(uncontrolled(&spells, &works_through, &me, &[]));
            assert!(!uncontrolled(
                &spells,
                &works_through,
                &flagged(other_flag),
                &[]
            ));
            assert!(uncontrolled(&spells, &breaker(), &me, &[CC_AURA]));
            assert!(
                !uncontrolled(&spells, &breaker(), &me, &[]),
                "nothing to cancel"
            );
            assert!(!uncontrolled(&spells, &breaker(), &flagged(0), &[CC_AURA]));
            assert!(!uncontrolled(
                &spells,
                &SpellDisplay::default(),
                &me,
                &[CC_AURA]
            ));
        }
    }

    /// `0x80b76a`-`0x80b783`: a charmed caster keeps a spell that cancels one of the charm aura
    /// types (`0x8046c0`).
    #[test]
    fn a_charmed_caster_keeps_what_cancels_the_charm() {
        let charmed = player(&[(benilla_protocol::field::FIELD_UNIT_CHARMEDBY, 7)]);
        for aura_type in [6, 177, 2] {
            let spells = cc_spells(aura_type);
            assert!(uncontrolled(&spells, &breaker(), &charmed, &[CC_AURA]));
            assert!(!uncontrolled(&spells, &breaker(), &flagged(0), &[CC_AURA]));
            assert!(!uncontrolled(
                &spells,
                &SpellDisplay::default(),
                &charmed,
                &[CC_AURA]
            ));
        }
    }

    /// `0x80b792`-`0x80b7a1`: on a taxi flight, a spell castable while mounted passes.
    #[test]
    fn a_taxi_flight_keeps_what_is_castable_mounted() {
        let spells = Spells::empty_for_tests();
        let d = SpellDisplay {
            attributes: 0x0100_0000,
            ..Default::default()
        };
        assert!(uncontrolled(&spells, &d, &flagged(0x10_0000), &[]));
        assert!(!uncontrolled(&spells, &d, &flagged(0), &[]));
    }

    /// The player's walk and `IsUsableSpell`'s pet walk (`0x541765`, ignore-control 0) read our
    /// control flag and the current map's row.
    #[test]
    fn the_spell_walks_read_our_control_and_the_map() {
        use crate::spell::shapeshift_waiver_tests::{asked, Rig, ASKED};
        let d = benilla_formats::SpellDisplay {
            attributes_ex6: 0x2,
            ..asked()
        };
        let mut rig = Rig::new(vec![(ASKED, d)], 0);
        rig.pet(0);
        let both = |rig: &mut Rig| (rig.usable(ASKED, false), rig.usable(ASKED, true));
        let world = rig.app.world_mut();
        world.insert_resource(benilla_assets::MapCatalogRes(
            benilla_formats::MapCatalog::from_instance_types([(0, 0), (559, 4)]),
        ));
        world.insert_resource(benilla_world::world_map::CurrentMap(559));
        world.insert_resource(benilla_session::net::ControlFlag(true));
        assert_eq!(both(&mut rig), (true, true));
        rig.app
            .world_mut()
            .insert_resource(benilla_session::net::ControlFlag(false));
        assert_eq!(both(&mut rig), (false, false), "no control");
        let world = rig.app.world_mut();
        world.insert_resource(benilla_session::net::ControlFlag(true));
        world.insert_resource(benilla_world::world_map::CurrentMap(0));
        assert_eq!(both(&mut rig), (false, false), "outside the arena");
    }
}
