//! The item layer: item objects in the guid index and the item template cache.
//!
//! An item is `Guid` + [`ObjectStore`] + [`ItemObject`] in the guid index; item fields are private,
//! so only our own arrive. Templates are keyed by entry, asked once, and survive disconnect.

pub(crate) mod item_names;
pub(crate) mod pending_item_ops;

use std::time::{Duration, Instant};

use bevy::prelude::*;

use benilla_protocol::{ItemInfo, ObjectFields};

use bevy::ecs::system::SystemParam;

use crate::net::Objects;
use benilla_session::net::{ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore};
use benilla_session::query_cache::QueryCache;

/// An item or container entity's kind (`TYPEMASK_ITEM` / `TYPEMASK_CONTAINER`), with no model or
/// pose. Unit readers filter it out (`Without<ItemObject>`): an item block's dwords overlap the
/// unit block's indices.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemObject {
    /// `TYPEMASK_CONTAINER`: a bag's slot array lives past the item block.
    pub(crate) container: bool,
}

/// Spawn an item object into the index. The seed is never merged, so the create raises no field
/// notify; a re-create of a live guid takes the handler's values path instead.
pub(crate) fn spawn_item(
    commands: &mut Commands,
    index: &mut GuidIndex,
    guid: u64,
    fields: ObjectFields,
    container: bool,
) -> Entity {
    let e = commands
        .spawn((
            Guid(guid),
            ObjectStore(fields),
            ItemObject { container },
            Countdowns::default(),
        ))
        .id();
    index.0.insert(guid, e);
    e
}

/// `ITEM_FIELD_ENCHANTMENT`'s 36 dwords, three per slot; the reference's twelve deadline cells at
/// `obj + 0x3a4 + slot*4` (`0x707120`).
pub(crate) const ENCHANT_SLOTS: usize = 12;

/// An item's countdowns, the reference's deadline cells on the item object: its lifetime at
/// `+0x320` (fed only by `SMSG_ITEM_TIME_UPDATE`) and one temporary-enchant deadline per slot at
/// `+0x324` (fed only by `SMSG_ITEM_ENCHANT_TIME_UPDATE`; the enchantment field's duration is never
/// read). Absolute deadlines, recomputed on every read and never ticked.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Countdowns {
    lifetime: Option<Instant>,
    enchants: [Option<Instant>; ENCHANT_SLOTS],
}

/// The setters' store rule: a signed `<= 0` (`jle`) clears the cell, so a top-bit value is absence,
/// not a 68-year deadline; anything else parks `now + seconds`.
fn deadline(seconds: u32) -> Option<Instant> {
    ((seconds as i32) > 0).then(|| Instant::now() + Duration::from_secs(u64::from(seconds)))
}

/// A cell's time left: `None` when unset, `Some(0)` once elapsed (the reference's `max(0, …)`).
fn left(cell: Option<Instant>) -> Option<Duration> {
    cell.map(|at| at.saturating_duration_since(Instant::now()))
}

/// The tooltip's read: an elapsed cell is no timer (its `!= 0` gate prints the plain line).
fn remaining_ms(cell: Option<Instant>) -> Option<u64> {
    left(cell)
        .filter(|l| !l.is_zero())
        .map(|l| l.as_millis() as u64)
}

impl Countdowns {
    /// `SMSG_ITEM_ENCHANT_TIME_UPDATE`'s setter. A slot past the twelfth is refused (`false`),
    /// where the reference indexes unchecked and overruns into the next member.
    pub(crate) fn set_enchant(&mut self, slot: u32, seconds: u32) -> bool {
        let Some(cell) = self.enchants.get_mut(slot as usize) else {
            return false;
        };
        *cell = deadline(seconds);
        true
    }

    /// `SMSG_ITEM_TIME_UPDATE`'s setter.
    pub(crate) fn set_lifetime(&mut self, seconds: u32) {
        self.lifetime = deadline(seconds);
    }

    fn enchant(&self, slot: u32) -> Option<Instant> {
        self.enchants.get(slot as usize).copied().flatten()
    }

    /// Milliseconds left on the temporary enchant in `slot`; `None` also once expired.
    pub(crate) fn enchant_remaining_ms(&self, slot: u32) -> Option<u64> {
        remaining_ms(self.enchant(slot))
    }

    /// [`Self::enchant_remaining_ms`] floored to the second, for the snapshot feeds: a per-ms read
    /// would fire `UNIT_INVENTORY_CHANGED` every frame while a timer runs.
    pub(crate) fn enchant_remaining_display_ms(&self, slot: u32) -> Option<u64> {
        self.enchant_remaining_ms(slot).map(|ms| ms - ms % 1000)
    }

    /// The deadline read without the expired-is-absent collapse: `Some(0)` once run out, `None`
    /// only when never set. `GetWeaponEnchantInfo` returns `max(0, deadline - now)`, so an elapsed
    /// enchant answers 0 and `BuffFrame_Enchant_OnUpdate` draws "0 s".
    pub(crate) fn enchant_deadline_ms(&self, slot: u32) -> Option<u64> {
        left(self.enchant(slot)).map(|l| l.as_millis() as u64)
    }

    /// Milliseconds left on the item's own lifetime; `None` also once elapsed.
    pub(crate) fn lifetime_remaining_ms(&self) -> Option<u64> {
        remaining_ms(self.lifetime)
    }

    /// [`Self::lifetime_remaining_ms`] floored to the whole second, as the enchant read is.
    pub(crate) fn lifetime_remaining_display_ms(&self) -> Option<u64> {
        self.lifetime_remaining_ms().map(|ms| ms - ms % 1000)
    }
}

/// An item entity whose fields or countdown cells were written since the reader last ran.
type ItemMoved = (
    With<ItemObject>,
    Or<(Changed<ObjectStore>, Changed<Countdowns>)>,
);

/// Whether any item object was created, written or destroyed this frame; the inventory feeds' gate.
#[derive(SystemParam)]
pub(crate) struct ItemChanges<'w, 's> {
    changed: Query<'w, 's, (), ItemMoved>,
    removed: RemovedComponents<'w, 's, ItemObject>,
}

impl ItemChanges<'_, '_> {
    /// Drains the removal reader, so call it once per run.
    pub(crate) fn moved(&mut self) -> bool {
        let removed = self.removed.read().count() > 0;
        !self.changed.is_empty() || removed
    }
}

/// The Copy slice of an [`ItemInfo`] that equipment rendering and combat animation read.
#[derive(Clone, Copy)]
pub(crate) struct HeldTemplate {
    pub(crate) display_info_id: u32,
    pub(crate) inventory_type: u32,
    pub(crate) sheath: u32,
    pub(crate) class: u32,
    pub(crate) subclass: u32,
    /// The sound override as the held record packs it: a byte, -1 as 0xff (`0x6e05ae`).
    pub(crate) sound_override: u8,
    /// `Material.dbc` id (1 metal, 2 wood, 5 chain, 6 plate, 7 cloth, 8 leather, 0 undefined), the
    /// only input to the draw/stow sound (`0x4d07b0`).
    pub(crate) material: u32,
}

/// `SpellItemEnchantment.dbc`, for the weapon glow ([`crate::units::entities::item_glow`]) and the
/// tooltip enchant line ([`crate::frames::items`]), with `GemProperties.dbc` for a socketed gem's
/// colour. Optional: absent, neither draws.
#[derive(Resource)]
pub(crate) struct Enchants(
    pub(crate) benilla_formats::EnchantCatalog,
    pub(crate) benilla_formats::GemPropertiesCatalog,
);

/// One enchant slot: `(slot index, id, charges, remaining ms)`. The id is signed: the sign picks
/// the line's colour only, and `abs(id)` names the DBC row.
pub(crate) type EnchantSlot = (u8, i32, u32, Option<u64>);

/// The tooltip lines an item's enchant slots contribute; every tooltip surface feeds through here.
/// The reference's per-slot gate: `id != 0` and `abs(id)` names a `SpellItemEnchantment` row, else
/// nothing. Our own items carry all twelve slots; another player's visible item carries only the
/// permanent and temporary ones.
pub(crate) fn enchant_lines(
    slots: impl IntoIterator<Item = EnchantSlot>,
    enchants: Option<&Enchants>,
) -> Vec<benilla_ui::script::EnchantView> {
    let lines = enchant_lines_quiet(slots, enchants);
    // Logged once per session: a missing enchant looks exactly like an unenchanted item.
    if !lines.is_empty() {
        static FIRST: std::sync::Once = std::sync::Once::new();
        // The whole view: the id, charges and countdown each ride a different wire lane.
        FIRST.call_once(|| info!("item enchant: {lines:?} (the first resolved this session)"));
    }
    lines
}

/// Already bound when `ITEM_FIELD_FLAGS & 1` is set or a live enchant slot names a binding
/// `SpellItemEnchantment` row. The enchant cursor's bind question and the tooltip's Soulbound line
/// both read it. It reads the raw descriptor, not [`enchant_lines`]: Firestone and Orb of Fire both
/// bind and print no line.
pub(crate) fn already_bound(fields: &ObjectFields, cat: Option<&Enchants>) -> bool {
    fields.item_flags().is_some_and(|f| f & 0x1 != 0) || binding_enchant(fields, None, cat)
}

/// The binding-enchant scan (`0x7073e0`): a live enchant slot names a binding row. It answers no
/// for a template flagged `0x2000` (`0x7073f7`-`0x7073fe`); an uncached one is scanned.
pub(crate) fn binding_enchant(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
) -> bool {
    template.is_none_or(|t| t.flags & 0x2000 == 0)
        && (0..ENCHANT_SLOTS as u8)
            .any(|slot| live_enchant(fields, slot, cat).is_some_and(|id| binds(id, cat)))
}

/// The gem item in each socket enchant slot, 2..4, 0 for none (`GetInventoryItemGems`
/// `0x5ea4f0`, `GetContainerItemGems` `0x5d9300`).
pub(crate) fn gems(fields: &ObjectFields, cat: Option<&Enchants>) -> [u32; 3] {
    std::array::from_fn(|i| {
        u32::try_from(fields.item_enchant(2 + i as u8).unwrap_or(0))
            .ok()
            .and_then(|id| cat.and_then(|c| c.0.gem_item(id)))
            .unwrap_or(0)
    })
}

/// One enchant slot as the bind checks read it: the raw id must be positive (`jl`) and name a row,
/// where the tooltip line uses `abs(id)`.
pub(crate) fn live_enchant(fields: &ObjectFields, slot: u8, cat: Option<&Enchants>) -> Option<u32> {
    let id = u32::try_from(fields.item_enchant(slot)?).ok()?;
    cat.is_some_and(|c| c.0.has_row(id)).then_some(id)
}

/// The skill and rank an item's use enchant asks (`0x706ec0`, `0x708f15`): the first of the twelve
/// slots whose row casts a use spell, `None` when that row asks no skill.
pub(crate) fn use_enchant_skill(
    fields: &ObjectFields,
    cat: Option<&Enchants>,
) -> Option<(u32, u32)> {
    let cat = &cat?.0;
    let id = (0..ENCHANT_SLOTS as u8)
        .filter_map(|slot| u32::try_from(fields.item_enchant(slot)?).ok())
        .find(|&id| cat.use_spell(id) != 0)?;
    let r = cat.requirement(id)?;
    (r.skill != 0).then_some((r.skill, r.skill_rank))
}

/// `SpellItemEnchantment`'s use effect (`ITEM_ENCHANTMENT_TYPE_USE_SPELL`).
const ENCHANT_USE_SPELL: u32 = 7;

/// The enchant ids of an item's twelve slots that name a row, in slot order: an id must be positive
/// (the signed range test `jl`) and its row present (`0x706ee1`-`0x706efa`, `0x707d33`-`0x707d52`).
fn slot_enchant_rows<'a>(
    fields: &'a ObjectFields,
    cat: &'a benilla_formats::EnchantCatalog,
) -> impl Iterator<Item = u32> + 'a {
    (0..ENCHANT_SLOTS as u8)
        .filter_map(|slot| u32::try_from(fields.item_enchant(slot)?).ok())
        .filter(|&id| cat.has_row(id))
}

/// An item object's use enchant (`0x706ec0`): the first slot's row with a use effect whose spell
/// is nonzero, and that effect's index (0..3).
pub(crate) fn use_enchant(fields: &ObjectFields, cat: Option<&Enchants>) -> Option<(u32, usize)> {
    let cat = &cat?.0;
    slot_enchant_rows(fields, cat).find_map(|id| {
        let effect = cat
            .effects(id)
            .iter()
            .position(|e| e.kind == ENCHANT_USE_SPELL && e.arg != 0)?;
        Some((id, effect))
    })
}

/// An item object's use spell (`0x707c60` with 0): the template's first on-use spell, else the
/// spell of the first slot whose row's first use effect names one; 0 with neither, and 0 with no
/// template cached, which is read with no callback.
pub(crate) fn object_use_spell(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
) -> u32 {
    let Some(t) = template else {
        return 0;
    };
    if let Some(u) = t.use_spell {
        return u.spell_id;
    }
    cat.map_or(0, |c| {
        slot_enchant_rows(fields, &c.0)
            .map(|id| c.0.use_spell(id))
            .find(|&spell| spell != 0)
            .unwrap_or(0)
    })
}

/// The template's first on-use block: its ordinal and charges (`0x706e60`, `0x706bf0`).
fn first_use_block(
    template: Option<&ItemInfo>,
) -> Option<&benilla_protocol::messages::ItemSpellEntry> {
    template?.spells.iter().find(|s| s.trigger == 0)
}

/// The template's first on-use block's charges (`0x706bf0`), 0 with none.
pub(crate) fn template_use_charges(template: &ItemInfo) -> i32 {
    first_use_block(Some(template)).map_or(0, |b| b.charges)
}

/// An item object's base charges (`0x706f40`): its use enchant's row `Charges`, else the
/// template's first on-use block's charges, 0 with neither.
pub(crate) fn object_base_charges(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
) -> i32 {
    match (use_enchant(fields, cat), cat) {
        (Some((id, _)), Some(c)) => c.0.charges(id) as i32,
        _ => first_use_block(template).map_or(0, |b| b.charges),
    }
}

/// An item object's cooldown and category cooldown in ms, signed (`0x707e90`): with a use enchant
/// ([`use_enchant`]), the `RecoveryTime` and `CategoryRecoveryTime` of the Spell row of its use
/// spell ([`object_use_spell`], `0x707ed8`); with none, or with no row for that spell, the
/// template's first on-use block's (`0x706c50`), 0 with none.
pub(crate) fn object_use_cooldowns(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
    spells: Option<&benilla_formats::SpellCatalog>,
) -> (i32, i32) {
    let row =
        use_enchant(fields, cat).and_then(|_| spells?.get(object_use_spell(fields, template, cat)));
    match row {
        Some(d) => (d.recovery_ms as i32, d.category_recovery_ms as i32),
        None => {
            first_use_block(template).map_or((0, 0), |b| (b.cooldown_ms, b.category_cooldown_ms))
        }
    }
}

/// An item object's charges left (`0x707dc0`). With a use enchant: 0 when the template's flags
/// carry `0x2000` (`0x707e41`), else the signed low half of the charges of the enchant slot whose
/// index is the use effect's index, not the slot the enchant sits in (`0x707e4d`). Without one:
/// `ITEM_FIELD_SPELL_CHARGES` at the template's first on-use block's ordinal, 0 with none.
pub(crate) fn object_charges_left(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
) -> i32 {
    /// The template flag the use-enchant leg tests (`0x707e41`, `0x707390` reads `+0x18`).
    const NO_ENCHANT_CHARGES: u32 = 0x2000;
    if let Some((_, effect)) = use_enchant(fields, cat) {
        if template.is_some_and(|t| t.flags & NO_ENCHANT_CHARGES != 0) {
            return 0;
        }
        return i32::from(fields.item_enchant_charges(effect as u8) as u16 as i16);
    }
    first_use_block(template)
        .and_then(|b| fields.item_spell_charges(b.index))
        .unwrap_or(0)
}

/// An item object's charges as the tooltip reads them: each template slot's field (`0x62c305`), the
/// charges left and the first on-use spell's (`0x62f154`).
pub(crate) fn tooltip_charges(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
) -> benilla_ui::script::ItemObjectCharges {
    let slot = |i: u8| fields.item_spell_charges(i).unwrap_or(0);
    benilla_ui::script::ItemObjectCharges {
        spells: std::array::from_fn(|i| slot(i as u8)),
        left: object_charges_left(fields, template, cat),
        first_use: first_use_block(template).map(|b| slot(b.index)),
    }
}

/// Which base charges the slot cooldown readers' charge gate takes for a charged item.
#[derive(Clone, Copy)]
pub(crate) enum ChargeGate {
    /// Any base but 0, a negative one too: `GetInventoryItemCooldown` (`0x5e7edc`-`0x5e7ef0`).
    AnyBase,
    /// A base above 0, a negative one reading on: `GetContainerItemCooldown`
    /// (`0x5d7df5`-`0x5d7e21`).
    PositiveBase,
}

/// A charged item object with no charge left ([`object_base_charges`] as `gate` takes it, and
/// [`object_charges_left`] 0), which the slot cooldown readers answer off for.
pub(crate) fn charges_spent(
    fields: &ObjectFields,
    template: Option<&ItemInfo>,
    cat: Option<&Enchants>,
    gate: ChargeGate,
) -> bool {
    let base = object_base_charges(fields, template, cat);
    let charged = match gate {
        ChargeGate::AnyBase => base != 0,
        ChargeGate::PositiveBase => base > 0,
    };
    charged && object_charges_left(fields, template, cat) == 0
}

/// A gem enchant's condition row as the VM's tooltip reads it.
pub(crate) fn condition_view(
    c: &benilla_formats::EnchantCondition,
) -> benilla_ui::script::EnchantConditionView {
    c.tests.map(|t| benilla_ui::script::EnchantConditionTest {
        left_type: t.left_type,
        operator: t.operator,
        right_type: t.right_type,
        right_value: t.right_value,
        logic: t.logic,
    })
}

/// An enchant's skill and level requirement as the VM's tooltip reads it.
pub(crate) fn requirement_view(
    r: &benilla_formats::EnchantRequirement,
) -> benilla_ui::script::EnchantRequirementView {
    benilla_ui::script::EnchantRequirementView {
        skill: r.skill,
        skill_rank: r.skill_rank,
        skill_name: r.skill_name.clone(),
        min_level: r.min_level,
    }
}

/// `SpellItemEnchantment.Flags & 1`: this enchant soulbinds the item it lands on.
pub(crate) fn binds(id: u32, cat: Option<&Enchants>) -> bool {
    cat.is_some_and(|c| c.0.binds_the_item(id))
}

/// [`enchant_lines`] without the log line, for the load-time resolve of the whole
/// `ItemRandomProperties` table ([`random_property_views`]).
fn enchant_lines_quiet(
    slots: impl IntoIterator<Item = EnchantSlot>,
    enchants: Option<&Enchants>,
) -> Vec<benilla_ui::script::EnchantView> {
    let Some(enchants) = enchants else {
        return Vec::new();
    };
    let lines: Vec<benilla_ui::script::EnchantView> = slots
        .into_iter()
        .filter(|&(_, id, _, _)| id != 0)
        // `SpellItemEnchantment.Flags & 0x2`: no line; both reference printers return before
        // reading the name. Twelve rows: the totem weapon imbues, Firestone, Orb of Fire.
        .filter(|&(_, id, _, _)| !enchants.0.tooltip_hides_name(id.unsigned_abs()))
        .filter_map(|(slot, id, charges, remaining_ms)| {
            let name = enchants.0.name(id.unsigned_abs())?.to_string();
            Some(benilla_ui::script::EnchantView {
                slot,
                id: id.unsigned_abs(),
                gem_type: enchants.1.gem_type(id.unsigned_abs()),
                name,
                negative: id < 0,
                charges,
                remaining_ms,
                use_spell: enchants.0.use_spell(id.unsigned_abs()),
                use_line: enchants.0.effects(id.unsigned_abs())[0].kind == ENCHANT_USE_SPELL,
                prismatic_sockets: enchants.0.prismatic_sockets(id.unsigned_abs()),
                condition: enchants.0.condition(id.unsigned_abs()).map(condition_view),
                gem_item: enchants.0.gem_item(id.unsigned_abs()).unwrap_or(0),
                requirement: enchants
                    .0
                    .requirement(id.unsigned_abs())
                    .map(requirement_view),
            })
        })
        .collect();
    lines
}

/// Every `SpellItemEnchantment` row as a link reads it: its line, effects and gem.
pub(crate) fn enchant_rows(
    enchants: &Enchants,
) -> std::collections::HashMap<u32, benilla_ui::script::EnchantRowView> {
    enchants
        .0
        .ids()
        .map(|id| {
            let row = benilla_ui::script::EnchantRowView {
                line: enchant_lines_quiet([(0, id as i32, 0, None)], Some(enchants))
                    .into_iter()
                    .next(),
                effects: enchants
                    .0
                    .effects(id)
                    .map(|e| benilla_ui::script::EnchantEffectView {
                        kind: e.kind,
                        points_min: e.points_min,
                        points_max: e.points_max,
                        arg: e.arg,
                    }),
                gem_item: enchants.0.gem_item(id).unwrap_or(0),
            };
            (id, row)
        })
        .collect()
}

/// `ItemRandomProperties.dbc`, the random-suffix roll: a name suffix and tooltip enchant slots
/// 7..11. Optional: absent, names stay unsuffixed.
#[derive(Resource)]
pub(crate) struct RandomProperties(pub(crate) benilla_formats::RandomPropertyCatalog);

/// The item's display name, the reference's one formatter over `(entry, randomPropertyId)`:
/// `ITEM_SUFFIX_TEMPLATE` (`"%s %s"`) with the roll's suffix, a negative id's `ItemRandomSuffix`
/// name, or the plain name when the id names no suffix. Every surface that shows an item name goes
/// through here.
pub(crate) fn item_display_name(
    base: &str,
    random_property_id: i32,
    props: Option<&RandomProperties>,
) -> String {
    props.map_or_else(
        || base.to_string(),
        |p| p.0.suffixed_name(base, random_property_id),
    )
}

/// The tooltip lines of a roll, for a source with no item object: the reference copies the row's
/// five enchant ids into slots 7..11 and prints them as its own.
pub(crate) fn random_property_lines(
    row: &benilla_formats::RandomProperty,
    enchants: Option<&Enchants>,
) -> Vec<benilla_ui::script::EnchantView> {
    let slots = row.enchants.iter().enumerate().map(|(i, &id)| {
        (
            benilla_formats::RANDOM_PROPERTY_FIRST_SLOT + i as u8,
            id as i32,
            0,
            None,
        )
    });
    enchant_lines_quiet(slots, enchants)
}

/// Every `ItemRandomProperties` row as its suffix and named enchant lines, pushed to the engine
/// whole: a chat-link tooltip has no hover re-enter, so a per-id ask would miss the first click.
pub(crate) fn random_property_views(
    props: &RandomProperties,
    enchants: Option<&Enchants>,
) -> std::collections::HashMap<u32, benilla_ui::script::RandomPropertyView> {
    props
        .0
        .iter()
        .map(|(id, row)| {
            (
                id,
                benilla_ui::script::RandomPropertyView {
                    suffix: row.suffix.clone(),
                    enchants: random_property_lines(row, enchants),
                },
            )
        })
        .collect()
}

/// The two catalogs a random-suffix roll resolves through: the roll table and the enchant names.
#[derive(Clone, Copy)]
pub(crate) struct RollCatalogs<'a> {
    pub(crate) props: Option<&'a RandomProperties>,
    pub(crate) enchants: Option<&'a Enchants>,
}

impl RollCatalogs<'_> {
    /// No DBC catalogs: the plain name and no suffix lines.
    #[cfg(test)]
    pub(crate) const NONE: RollCatalogs<'static> = RollCatalogs {
        props: None,
        enchants: None,
    };

    /// [`item_display_name`] with this roll's suffix.
    pub(crate) fn name(&self, base: &str, random_property_id: u32) -> String {
        item_display_name(base, random_property_id as i32, self.props)
    }

    /// [`random_property_lines`] for one id; the live surfaces read the engine's pushed table.
    #[cfg(test)]
    pub(crate) fn lines(&self, random_property_id: u32) -> Vec<benilla_ui::script::EnchantView> {
        match self.props.and_then(|p| p.0.get(random_property_id as i32)) {
            Some(row) => random_property_lines(row, self.enchants),
            None => Vec::new(),
        }
    }
}

/// Item templates by entry, asked once, and the enchant times queued for items not yet held.
#[derive(Resource, Default)]
pub(crate) struct Items {
    /// A `None` answer is the server's unknown entry, kept for the polling readers; a reader's own
    /// ask ([`Self::ask_template`]) asks it again.
    templates: QueryCache<u32, ItemInfo>,
    /// The reference's pending item-expiration list (at player object `+0x1cc8`): `(guid, slot,
    /// seconds)` enchant updates for an item not yet held. The reference applies them when the item
    /// is set up, counting seconds from then; they live as long as the player, here the session.
    /// `SMSG_ITEM_TIME_UPDATE` has no such list.
    pending_enchant_times: Vec<(u64, u32, u32)>,
}

/// The item cache's callbacks still waiting on their record, every subsystem's on one list: 12340 links each ask's callback to the tail of its record's list (`0x67ca82`, `0x67cab1`, `0x67cb8b`), and the answer runs that list in order.
#[derive(Default)]
pub(crate) struct RecordWaits(Vec<(u32, RecordWait)>);

/// A callback an ask left on an item record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordWait {
    /// An item's post-init (`0x70af17` -> `0x70ae90`).
    PostInit(u64),
    /// An item's entry watch (`0x7079cf` -> `0x7078e0`).
    Entry(u64),
    /// A quest log verb's miss (`0x5e4516`, `0x5e46e6` -> `0x5dea40`).
    QuestLog,
    /// A turn-in's reward line, with its count (`0x6d102c`, `0x6d106d` -> `0x6cd8c0`).
    QuestReward(u32),
    /// The guild bank's slots' or log's count (`0x5a7664` -> `0x5a47a0`, `0x5a489c` -> `0x5a47d0`).
    GuildBank(crate::frames::guild_bank::Callback),
    /// The item-text reader's, from its page-id call (`0x707180` -> `0x58a450`).
    ItemText(u64),
    /// The merchant rows', from a row's record read (`0x584680` -> `0x5844c0`).
    Merchant,
    /// The buyback rows', from a buyback row's record read (`0x58515d` -> `0x5840b0`).
    Buyback,
    /// The trainer's, from a recipe's description read (`0x595b02` -> `0x593ca0`).
    Trainer,
    /// The tradeskill list's, from a rebuild's product read (`0x5d9f80`).
    TradeSkillList,
    /// The tradeskill list's, from a reagent's or tool's read (`0x5de100`).
    TradeSkillItem,
    /// The petition vendor's, from a row's read (`0x5a1fb0` -> `0x5a1f30`).
    PetitionVendor,
    /// A dressing-room pane's try-on, from its record read (`0x5980fa` -> `0x5980b0`).
    DressUp(crate::frames::dressup::Pane),
    /// A callback the UI left inside a verb's call.
    Ui(benilla_ui::script::ItemRecordWait),
    /// The bar's item update, linked once by a table put's slot set (`0x5aaee6`-`0x5aaf0f` ->
    /// `0x5aadb0`).
    ActionBar,
    /// The loot window's, from a row's record read at the open or a slot change (`0x589899`,
    /// `0x589af3` -> `0x589460`), with the window's generation.
    Loot(u64),
    /// A group loot roll's start, by roll id (`0x6fb410` -> `0x6fb1f0`).
    GroupRollStart(u32),
    /// A group loot roll line's, by line id (`0x6faf04`, `0x6fbc11`, `0x6fb6c6`).
    GroupRollLine(u32),
    /// An item push's, from the push handler's miss (`0x52398d` -> `0x512b60`).
    ItemPush,
    /// The inbox's, from a mail read's or a list's miss (`0x56e711`, `0x56f672` -> `0x56d4b0`,
    /// `0x56f4e0`).
    MailInbox,
    /// The stationery list's, from the world entry's asks (`0x5715e3` -> `0x571520`).
    MailStationery,
    /// A refusal's line that named the item, linked each time (`0x8086bc`, `0x80874e` ->
    /// `0x7fea80`, `0x7feb50`): it shows again, unlogged.
    CastFailure(crate::frames::action::CastFail),
    /// The auction house's: a list row's, a sold row's or a notice's line (`0x59cb70`, `0x59cbb0`,
    /// `0x59cbe0`, `0x59cc10`, `0x59a400`).
    Auction(crate::frames::auction::Callback),
    /// A tradeskill-create line's, by caster (`0x50bdb1` -> `0x4fb970`).
    TradeskillLine(u64),
    /// A feed-pet line's, by caster (`0x50bb11` -> `0x4fb950`).
    FeedPetLine(u64),
    /// A combat-log entry's item name, by its wait (`0x750210` -> `0x74fe90`).
    CombatLog(u32),
    /// An inebriation line's item, by drinker and threshold (`0x6d01f8` -> `0x6cfff0`).
    Inebriation { player: u64, threshold: u32 },
}

impl RecordWaits {
    /// `wait` on `entry`'s record, at the list's tail (`0x67cab1`); a `once` ask whose callback and argument already wait adds none (`0x67cae8`-`0x67cb16`).
    pub(crate) fn wait(&mut self, entry: u32, wait: RecordWait, once: bool) {
        if once && self.0.contains(&(entry, wait)) {
            return;
        }
        self.0.push((entry, wait));
    }

    /// The callbacks waiting on `entry`'s record, in ask order, unlinked.
    pub(crate) fn take(&mut self, entry: u32) -> Vec<RecordWait> {
        let mut taken = Vec::new();
        self.0.retain(|&(e, wait)| {
            let hit = e == entry;
            if hit {
                taken.push(wait);
            }
            !hit
        });
        taken
    }

    /// Unlink every callback `cancel` names, on any record (`0x67a0f0`).
    pub(crate) fn cancel(&mut self, cancel: impl Fn(RecordWait) -> bool) {
        self.0.retain(|&(_, wait)| !cancel(wait));
    }

    /// Unlink every callback `cancel` names on `entry`'s record (`0x67a0f0`).
    pub(crate) fn cancel_on(&mut self, entry: u32, cancel: impl Fn(RecordWait) -> bool) {
        self.0.retain(|&(e, wait)| e != entry || !cancel(wait));
    }

    /// The waits, in ask order.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> &[(u32, RecordWait)] {
        &self.0
    }

    /// Disconnect: the asks in flight died with the socket.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

impl Items {
    /// The entry watch's drop of the old record (`0x7079bb`): the next read asks again.
    pub(crate) fn evict_template(&mut self, entry: u32) {
        self.templates.evict(entry);
    }

    /// Queue an `SMSG_ITEM_ENCHANT_TIME_UPDATE` for an item not held (`0x6e61b0`). The caller has
    /// checked the active player resolves: the reference drops the update when none does.
    pub(crate) fn queue_enchant_time(&mut self, guid: u64, slot: u32, seconds: u32) {
        debug!("enchant timer: item {guid:#x} not held — queued for its arrival");
        self.pending_enchant_times.push((guid, slot, seconds));
    }

    /// The item `guid` arrived: its queued enchant updates in arrival order, unlinked (`0x6e6250`).
    pub(crate) fn take_enchant_times(&mut self, guid: u64) -> Vec<(u32, u32)> {
        let mut taken = Vec::new();
        self.pending_enchant_times.retain(|&(g, slot, seconds)| {
            let hit = g == guid;
            if hit {
                taken.push((slot, seconds));
            }
            !hit
        });
        taken
    }

    /// The template for `entry` if known; a miss asks once per entry per connection (`guid` rides
    /// along, `0` for template-only). A cached negative is also `None`, without a re-ask.
    pub(crate) fn template(
        &self,
        entry: u32,
        guid: u64,
        commands: &NetCommands,
    ) -> Option<&ItemInfo> {
        self.templates.get_or_ask(entry, || {
            debug!("items: asking template (entry {entry})");
            let _ = commands.0.send(ClientCommand::ItemQuery { entry, guid });
        })
    }

    /// Whether the server answered `entry` as unknown, not still pending; the cast-fail redisplay
    /// then shows the reference's `"UNKNOWN"` instead of waiting.
    pub(crate) fn template_answered_unknown(&self, entry: u32) -> bool {
        self.templates.answered_unknown(entry)
    }

    /// A reader's own ask: a denied entry is asked again, as a denial leaves no entry (`0x67cbd0`).
    /// Deviation for performance: a polling reader keeps the denial, or it re-asks each round trip.
    pub(crate) fn ask_template(
        &self,
        entry: u32,
        guid: u64,
        commands: &NetCommands,
    ) -> Option<&ItemInfo> {
        self.templates.ask_again(entry, || {
            debug!("items: asking a denied template again (entry {entry})");
            let _ = commands.0.send(ClientCommand::ItemQuery { entry, guid });
        });
        self.template(entry, guid, commands)
    }

    /// The [`HeldTemplate`] view of [`Self::template`], asked template-only.
    pub(crate) fn held(&self, entry: u32, commands: &NetCommands) -> Option<HeldTemplate> {
        self.template(entry, 0, commands).map(|i| HeldTemplate {
            display_info_id: i.display_info_id,
            inventory_type: i.inventory_type,
            sheath: i.sheath,
            class: i.class,
            subclass: i.subclass,
            sound_override: i.sound_override_subclass as u8,
            material: i.material,
        })
    }

    /// [`Self::template`] without the ask: the cached record only.
    pub(crate) fn template_cached(&self, entry: u32) -> Option<&ItemInfo> {
        self.templates.get(entry)
    }

    /// Record a template answer (`SMSG_ITEM_QUERY_SINGLE_RESPONSE`); `None` = unknown entry.
    pub(crate) fn insert_template(&mut self, entry: u32, info: Option<ItemInfo>) {
        // A negative answer moves the generation too: "still asking" to "answered unknown" is a
        // display transition for the cast-fail redisplay.
        self.templates.insert(entry, info);
    }

    /// Bumped by every landed answer, for consumers besides the drain; the stand-in for the
    /// reference's cache-callback redisplay.
    pub(crate) fn template_epoch(&self) -> u64 {
        self.templates.generation()
    }

    /// World enter: release the ask-once latch and keep what the cache learned. An ask is marked
    /// pending before the send, and a send made while no writer is held is dropped silently.
    pub(crate) fn clear_pending(&mut self) {
        self.templates.clear_pending();
    }

    /// Disconnect: drop the in-flight asks and the queued enchant times, keep the templates. The
    /// item objects and their countdowns go with the index's sweep.
    pub(crate) fn clear_session(&mut self) {
        self.pending_enchant_times.clear();
        self.templates.clear_pending();
    }
}

/// `itemcache.wdb`.
impl crate::runtime::wdb::Persisted for Items {
    fn drop_persisted(&mut self) {
        self.templates.clear();
    }
}

impl benilla_session::query_cache::AskOnce for Items {
    fn clear_pending(&mut self) {
        Items::clear_pending(self);
    }
}

/// The ask-once test fixture; it holds the live receiver, without which every send fails.
#[cfg(test)]
pub(crate) struct TestDeps {
    pub(crate) items: Items,
    pub(crate) commands: NetCommands,
    /// The object index: seed with [`Self::spawn_item`], read through [`Self::with_objects`].
    pub(crate) world: World,
    rx: crossbeam_channel::Receiver<ClientCommand>,
}

#[cfg(test)]
impl TestDeps {
    pub(crate) fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        TestDeps {
            items: Items::default(),
            commands: NetCommands(tx),
            world,
            rx,
        }
    }

    /// An item object in the index, as the wire's `ItemCreate` spawns it.
    pub(crate) fn spawn_item(&mut self, guid: u64, fields: ObjectFields) -> Entity {
        test_spawn_item(&mut self.world, guid, fields, false)
    }

    /// Run `f` with the object lookup, the template cache and the command channel borrowed apart.
    pub(crate) fn with_objects<R>(
        &mut self,
        f: impl FnOnce(&Objects, &Items, &NetCommands) -> R,
    ) -> R {
        let (world, items, commands) = (&mut self.world, &self.items, &self.commands);
        let mut state = bevy::ecs::system::SystemState::<Objects>::new(world);
        let objects = state.get(world);
        f(&objects, items, commands)
    }

    /// The entries asked of the server, observable while the icon they feed is still `None`.
    pub(crate) fn queried_entries(&self) -> Vec<u32> {
        self.rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemQuery { entry, .. } => Some(entry),
                _ => None,
            })
            .collect()
    }
}

/// [`spawn_item`] straight into a test world, without the command queue.
#[cfg(test)]
pub(crate) fn test_spawn_item(
    world: &mut World,
    guid: u64,
    fields: ObjectFields,
    container: bool,
) -> Entity {
    let e = world
        .spawn((Guid(guid), ObjectStore(fields), ItemObject { container }))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(guid, e);
    e
}

/// `EQUIPMENT_SLOT_MAINHAND` / `_OFFHAND` (vmangos `EquipmentSlots`).
pub(crate) const EQUIPMENT_SLOT_MAINHAND: u8 = 15;
pub(crate) const EQUIPMENT_SLOT_OFFHAND: u8 = 16;
/// The ranged equipment slot.
pub(crate) const EQUIPMENT_SLOT_RANGED: u8 = 17;

/// One equipment slot's item class; `None` while empty or its template is in flight.
fn equipped_class(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
    slot: u8,
) -> Option<u8> {
    let guid = store.0.player_inv_slot(slot).filter(|&g| g != 0)?;
    let entry = objects.object(guid).and_then(|o| o.object_entry())?;
    Some(items.template(entry, guid, commands)?.class as u8)
}

/// Whether the disarm flag is up (`UNIT_FIELD_FLAGS & UNIT_FLAG_DISARMED`), which hides one hand
/// from the equipped-item search.
pub(crate) fn is_disarmed(store: &ObjectStore) -> bool {
    store.0.unit_flags() & crate::units::creature_anim::UNIT_FLAG_DISARMED != 0
}

/// The equipment slots this character's disarm hides, one bit per slot, as the equipped-item
/// search strips them (`0x6de230`): main and off hand by
/// [`crate::units::creature_anim::hand_disarmed`] over the raw inventory, ranged by
/// `UNIT_FIELD_FLAGS_2 & 0x400`. 0 with every flag down.
pub(crate) fn disarmed_equipment_slots(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
    commands: &NetCommands,
) -> u32 {
    disarmed_slots_by(store, |slot| {
        equipped_class(store, objects, items, commands, slot)
    })
}

/// [`disarmed_equipment_slots`] without the ask.
pub(crate) fn disarmed_equipment_slots_cached(
    store: &ObjectStore,
    objects: &Objects,
    items: &Items,
) -> u32 {
    disarmed_slots_by(store, |slot| {
        let guid = store.0.player_inv_slot(slot).filter(|&g| g != 0)?;
        let entry = objects.object(guid).and_then(|o| o.object_entry())?;
        Some(items.template_cached(entry)?.class as u8)
    })
}

/// [`disarmed_equipment_slots`] over `class_of`, which reads one slot's item class.
fn disarmed_slots_by(store: &ObjectStore, class_of: impl Fn(u8) -> Option<u8>) -> u32 {
    use crate::units::creature_anim::{UNIT_FLAG2_DISARM_OFFHAND, UNIT_FLAG2_DISARM_RANGED};
    let flags2 = store.0.unit_flags2();
    let disarmed = is_disarmed(store);
    let disarm_offhand = flags2 & UNIT_FLAG2_DISARM_OFFHAND != 0;
    let mut slots = 0;
    if disarmed || disarm_offhand {
        let (main, off) = (
            class_of(EQUIPMENT_SLOT_MAINHAND),
            class_of(EQUIPMENT_SLOT_OFFHAND),
        );
        for (hand, slot) in [EQUIPMENT_SLOT_MAINHAND, EQUIPMENT_SLOT_OFFHAND]
            .into_iter()
            .enumerate()
        {
            if crate::units::creature_anim::hand_disarmed(hand, disarmed, disarm_offhand, main, off)
            {
                slots |= 1 << slot;
            }
        }
    }
    if flags2 & UNIT_FLAG2_DISARM_RANGED != 0 {
        slots |= 1 << EQUIPMENT_SLOT_RANGED;
    }
    slots
}

/// A minimal valid item template named `name`; the sentinels that matter are `allowable_*` = -1
/// and `stackable` = 1.
#[cfg(test)]
pub(crate) fn test_template(name: &str) -> ItemInfo {
    ItemInfo {
        class: 0,
        subclass: 0,
        sound_override_subclass: -1,
        name: name.into(),
        display_info_id: 1,
        quality: 1,
        flags: 0,
        buy_price: 0,
        sell_price: 0,
        inventory_type: 0,
        allowable_class: -1,
        allowable_race: -1,
        item_level: 0,
        required_level: 0,
        required_skill: 0,
        required_skill_rank: 0,
        required_spell: 0,
        required_honor_rank: 0,
        required_city_rank: 0,
        required_rep_faction: 0,
        required_rep_rank: 0,
        max_count: 0,
        stackable: 1,
        container_slots: 0,
        stats: Vec::new(),
        damages: Vec::new(),
        dmg_min: 0.0,
        dmg_max: 0.0,
        dmg_type: 0,
        armor: 0,
        resistances: [0; 6],
        delay_ms: 0,
        ammo_type: 0,
        ranged_mod_range: 0.0,
        spells: Vec::new(),
        spell_charges_0: 0,
        use_spell: None,
        bonding: 0,
        description: String::new(),
        page_text: 0,
        language_id: 0,
        page_material: 0,
        start_quest: 0,
        lock_id: 0,
        material: 0,
        sheath: 0,
        random_property: 0,
        random_suffix: 0,
        block: 0,
        item_set: 0,
        max_durability: 0,
        area: 0,
        map: 0,
        bag_family: 0,
        totem_category: 0,
        socket_colors: [0; 3],
        socket_bonus: 0,
        gem_properties: 0,
        flags2: 0,
        required_disenchant_skill: -1,
        item_limit_category: 0,
        duration: 0,
        scaling_stat_distribution: 0,
        scaling_stat_value: 0,
        armor_damage_modifier: 0.0,
        holiday: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::test_template as info;
    use benilla_protocol::messages::{
        ITEM_DYNFLAG_UNLOCKED, ITEM_DYNFLAG_WRAPPED, ITEM_FLAG_LOOTABLE, ITEM_FLAG_WRAPPER,
    };
    use crossbeam_channel::TryRecvError;
    use std::collections::HashMap;

    fn commands() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    #[test]
    fn template_miss_queries_once_then_serves_the_answer() {
        let (cmds, rx) = commands();
        let mut items = Items::default();

        assert!(items.template(117, 0x42, &cmds).is_none());
        // Second copy of the same item: no second query.
        assert!(items.template(117, 0x43, &cmds).is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::ItemQuery {
                entry: 117,
                guid: 0x42
            })
        ));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        items.insert_template(117, Some(info("Tough Jerky")));
        assert_eq!(
            items.template(117, 0x43, &cmds).map(|i| i.name.as_str()),
            Some("Tough Jerky")
        );
    }

    #[test]
    fn the_template_epoch_counts_landings_and_asks_count_nothing() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        let t0 = items.template_epoch();

        assert!(items.template(117, 0x42, &cmds).is_none());
        assert_eq!(
            items.template_epoch(),
            t0,
            "an ask-once miss is not a change"
        );
        items.insert_template(117, Some(info("Tough Jerky")));
        assert_ne!(items.template_epoch(), t0, "a landing is");
    }

    #[test]
    fn the_setters_clear_on_signed_non_positive_and_refuse_a_slot_past_the_array() {
        let mut c = Countdowns::default();
        c.set_lifetime(600);
        assert!(c.lifetime_remaining_ms().is_some());
        c.set_lifetime(0x8000_0000);
        assert_eq!(
            c.lifetime_remaining_ms(),
            None,
            "a negative-as-signed duration clears, it does not park a far future"
        );

        assert!(c.set_enchant(1, 600));
        assert!(c.enchant_remaining_ms(1).is_some());
        assert!(c.set_enchant(1, 0xffff_fff0));
        assert_eq!(
            c.enchant_remaining_ms(1),
            None,
            "the enchant setter's test is the same signed `jle`"
        );

        assert!(c.set_enchant(11, 30), "the twelfth slot is the last cell");
        let before = c.clone();
        assert!(!c.set_enchant(12, 30), "the thirteenth is past the array");
        assert!(!c.set_enchant(u32::MAX, 30));
        assert_eq!(c, before, "a refused slot writes nothing");

        assert_eq!(c.enchant_deadline_ms(0), None, "never set");
        assert!(c.enchant_deadline_ms(11).is_some_and(|ms| ms <= 30_000));
    }

    /// The tooltip's open line waits for an unlocked instance; the click is the bare template bit,
    /// so a locked junkbox still sends and the server refuses.
    #[test]
    fn open_line_carries_the_lock_gate_the_open_send_does_not() {
        let plain = |flags: u32, lock_id: u32| {
            let mut t = info("Small Barnacled Clam");
            t.flags = flags;
            t.lock_id = lock_id;
            t
        };

        // The clam: lootable, no lock; line and send agree.
        assert!(plain(ITEM_FLAG_LOOTABLE, 0).shows_open_line(0));
        assert!(plain(ITEM_FLAG_LOOTABLE, 0).opens_loot());
        // An ordinary item does neither, however its instance is flagged.
        assert!(!plain(0, 0).shows_open_line(ITEM_DYNFLAG_UNLOCKED | ITEM_DYNFLAG_WRAPPED));
        assert!(!plain(0, 0).opens_loot());
        // A junkbox, lootable but locked: no line until unlocked, but the click goes out.
        assert!(!plain(ITEM_FLAG_LOOTABLE, 7).shows_open_line(0));
        assert!(plain(ITEM_FLAG_LOOTABLE, 7).shows_open_line(ITEM_DYNFLAG_UNLOCKED));
        assert!(
            plain(ITEM_FLAG_LOOTABLE, 7).opens_loot(),
            "the send ignores LockID entirely — the server owns the refusal"
        );
        // Gift wrap unwraps only while the instance is still wrapped, its own dispatcher arm.
        assert!(!plain(ITEM_FLAG_WRAPPER, 0).unwraps_gift(0));
        assert!(plain(ITEM_FLAG_WRAPPER, 0).unwraps_gift(ITEM_DYNFLAG_WRAPPED));
        assert!(
            !plain(ITEM_FLAG_WRAPPER, 0).opens_loot(),
            "WRAPPER is not LOOTABLE"
        );
        assert!(plain(ITEM_FLAG_WRAPPER, 0).shows_open_line(ITEM_DYNFLAG_WRAPPED));
        // A wrapped gift of a locked box: the gift arm ignores the lock gate on both sides.
        let gift_box = plain(ITEM_FLAG_WRAPPER | ITEM_FLAG_LOOTABLE, 7);
        assert!(gift_box.unwraps_gift(ITEM_DYNFLAG_WRAPPED));
        assert!(gift_box.shows_open_line(ITEM_DYNFLAG_WRAPPED));
    }

    #[test]
    fn negative_template_answer_is_cached() {
        let (cmds, rx) = commands();
        let mut items = Items::default();

        assert!(items.template(9999, 0, &cmds).is_none());
        let _ = rx.try_recv();
        items.insert_template(9999, None); // server: unknown entry
        assert!(items.template(9999, 0, &cmds).is_none());
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "no re-ask"
        );
    }

    #[test]
    fn an_item_is_an_object_in_the_index_and_its_changes_are_watched() {
        use bevy::ecs::system::RunSystemOnce;
        const GUID: u64 = 0x4000_0000_0000_0042;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world
            .run_system_once(|mut commands: Commands, mut index: ResMut<GuidIndex>| {
                spawn_item(
                    &mut commands,
                    &mut index,
                    GUID,
                    ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_ENTRY, 117),
                        (benilla_protocol::field::FIELD_ITEM_STACK_COUNT, 5),
                    ]),
                    false,
                );
            })
            .unwrap();
        // A registered system keeps its change ticks between runs (a one-shot would read every
        // store as new every time).
        let read = world.register_system(
            |objects: Objects, mut changes: ItemChanges| -> (Option<u32>, Option<u32>, bool) {
                let o = objects.object(GUID);
                (
                    o.and_then(|o| o.object_entry()),
                    o.and_then(|o| o.item_stack_count()),
                    changes.moved(),
                )
            },
        );
        assert_eq!(
            world.run_system(read).unwrap(),
            (Some(117), Some(5), true),
            "the spawn is a change"
        );
        assert_eq!(
            world.run_system(read).unwrap(),
            (Some(117), Some(5), false),
            "nothing moved since"
        );
        // A values delta lands in the store and moves the watch once.
        let e = world.resource::<GuidIndex>().0[&GUID];
        world
            .get_mut::<ObjectStore>(e)
            .unwrap()
            .0
            .merge(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_ITEM_STACK_COUNT,
                4,
            )]));
        assert_eq!(world.run_system(read).unwrap(), (Some(117), Some(4), true));
        assert!(!world.run_system(read).unwrap().2);
        // A countdown landing is the item's own change.
        world
            .get_mut::<Countdowns>(e)
            .expect("every item carries its cells")
            .set_enchant(1, 90);
        assert!(
            world.run_system(read).unwrap().2,
            "a landing moves the watch"
        );
        // The destroy: the index drops the guid, the entity goes, the watch moves once more.
        world.resource_mut::<GuidIndex>().0.remove(&GUID);
        world.despawn(e);
        assert_eq!(world.run_system(read).unwrap(), (None, None, true));
        assert!(!world.run_system(read).unwrap().2);
    }

    #[test]
    fn a_queued_enchant_time_waits_for_its_item_and_the_session_keeps_templates() {
        let mut items = Items::default();
        items.queue_enchant_time(0x42, 1, 30);
        items.queue_enchant_time(0x43, 1, 60);
        items.queue_enchant_time(0x42, 1, 45);
        assert_eq!(
            items.take_enchant_times(0x42),
            vec![(1, 30), (1, 45)],
            "arrival order — the later record is applied last and wins"
        );
        assert!(
            items.take_enchant_times(0x42).is_empty(),
            "unlinked once replayed"
        );

        // A disconnect drops unarrived records and in-flight asks, and keeps the templates.
        let (cmds, rx) = commands();
        items.insert_template(117, Some(info("Tough Jerky")));
        assert!(items.template(118, 0, &cmds).is_none()); // leaves 118 in flight
        items.clear_session();
        assert!(items.take_enchant_times(0x43).is_empty());
        assert!(items.template(117, 0, &cmds).is_some(), "templates survive");
        // 118's ask was dropped with the writer, so it re-asks now.
        let _ = rx.try_recv();
        assert!(items.template(118, 0, &cmds).is_none());
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::ItemQuery { entry: 118, .. })
        ));
    }

    /// `abs(id)` names the row and the sign only travels.
    #[test]
    fn enchant_lines_join_named_ids_in_slot_order() {
        let cat = Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                Default::default(),
                [
                    (2564, "Agility +15".to_string()),
                    (1900, "Crusader".to_string()),
                ]
                .into_iter()
                .collect(),
                Default::default(),
            ),
            Default::default(),
        );
        let named = |v: Vec<benilla_ui::script::EnchantView>| -> Vec<String> {
            v.into_iter().map(|e| e.name).collect()
        };
        assert_eq!(
            named(enchant_lines(
                [(0, 2564, 0, None), (1, 0, 0, None), (4, 1900, 0, None)],
                Some(&cat)
            )),
            vec!["Agility +15".to_string(), "Crusader".to_string()]
        );
        // A negative id resolves off `abs(id)` and carries its sign onward.
        let neg = enchant_lines([(0, -2564, 0, None)], Some(&cat));
        assert_eq!(neg.len(), 1);
        assert_eq!(neg[0].name, "Agility +15");
        assert!(neg[0].negative, "the sign travels to the colour rule");
        // Charges and a countdown ride the slot through untouched (the engine formats them).
        let temp = enchant_lines([(1, 1900, 5, Some(90_000))], Some(&cat));
        assert_eq!((temp[0].charges, temp[0].remaining_ms), (5, Some(90_000)));
        // An id the table does not name contributes nothing.
        assert!(enchant_lines([(0, 999_999, 0, None)], Some(&cat)).is_empty());
        // No DBC, no lines.
        assert!(enchant_lines([(0, 2564, 0, None)], None).is_empty());
    }

    /// `SpellItemEnchantment.Flags` for three synthetic rows: one that binds, one that binds AND
    /// hides its tooltip line (the Firestone shape), one that does neither.
    fn catalog() -> Enchants {
        Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                HashMap::new(),
                HashMap::new(),
                HashMap::from([(11, 0x1), (12, 0x1 | 0x2), (13, 0x0)]),
            ),
            Default::default(),
        )
    }

    /// One item object with the given `ITEM_FIELD_FLAGS` and enchant slot 0.
    fn item(flags: u32, slot0: u32) -> ObjectFields {
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_ITEM_FLAGS, flags),
            (benilla_protocol::field::FIELD_ITEM_ENCHANTMENT_1_1, slot0),
        ])
    }

    /// Against the install: a use enchant that asks a skill answers it from its slot; a negative
    /// id, a skill enchant with no use spell and an empty item answer none. Skips without data.
    #[test]
    fn a_use_enchant_answers_its_skill_requirement() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let cat = Enchants(
            benilla_formats::load_enchant_catalog(&mut chain).expect("the enchant table"),
            Default::default(),
        );
        let asks_skill = |id: u32| cat.0.requirement(id).is_some_and(|r| r.skill != 0);
        let asked: Vec<u32> = (cat.0.ids())
            .filter(|&id| cat.0.use_spell(id) != 0 && asks_skill(id))
            .collect();
        assert!(!asked.is_empty(), "no use enchant asks a skill");
        for id in asked {
            let r = cat.0.requirement(id).expect("asked");
            assert_eq!(
                use_enchant_skill(&item(0, id), Some(&cat)),
                Some((r.skill, r.skill_rank)),
                "enchant {id}"
            );
            assert_eq!(
                use_enchant_skill(&item(0, id.wrapping_neg()), Some(&cat)),
                None
            );
        }
        let plain = (cat.0.ids())
            .find(|&id| cat.0.use_spell(id) == 0 && asks_skill(id))
            .expect("a skill enchant with no use spell");
        assert_eq!(use_enchant_skill(&item(0, plain), Some(&cat)), None);
        assert_eq!(use_enchant_skill(&item(0, 0), Some(&cat)), None);
        assert_eq!(use_enchant_skill(&item(0, plain), None), None);
    }

    /// The Firestone shape binds and prints no line, so a predicate read off [`enchant_lines`]
    /// would call it unbound.
    #[test]
    fn the_bind_predicate_reads_the_descriptor_not_the_rendered_lines() {
        let cat = catalog();
        let cat = Some(&cat);
        assert!(
            already_bound(&item(0x1, 0), cat),
            "ITEM_FIELD_FLAGS & 1 — already soulbound"
        );
        assert!(
            !already_bound(&item(0x0, 0), cat),
            "no flag, no enchant — the plain BoE"
        );
        assert!(
            !already_bound(&item(0x8, 0), cat),
            "a WRAPPED gift is not a bound item — the bit is 0x1, not any bit"
        );
        assert!(
            already_bound(&item(0x0, 11), cat),
            "a live enchant slot naming a binding row"
        );
        assert!(
            !already_bound(&item(0x0, 13), cat),
            "a non-binding enchant leaves the item unbound"
        );
        assert!(
            !already_bound(&item(0x0, 99), cat),
            "an id that names no row binds nothing (the reference's `testl` after the table load)"
        );
        assert!(
            !already_bound(&item(0x0, 11), None),
            "no catalog loaded — the enchant half cannot answer, and does not guess"
        );
        // The case that pins the design: bound, and no line.
        assert!(
            already_bound(&item(0x0, 12), cat),
            "the Firestone shape — binds AND hides its line"
        );
        assert!(
            enchant_lines_quiet([(0u8, 12i32, 0u32, None)], cat).is_empty(),
            "…and the rendered lines are empty for it, which is why they are not the source"
        );
    }
}
