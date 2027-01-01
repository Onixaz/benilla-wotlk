//! Overhead unit names, the 3.3.5a world-text name system.
//!
//! - Geometry: a camera-facing glyph mesh in the world pass, depth-tested like the reference's name
//!   batch, so walls occlude names. Deviation: `AlphaMode::Blend` writes no depth where the
//!   reference does, because overlapping names resolving by sort order look the same.
//! - Colour: the render calls the ground ring's selector.
//! - Anchor: the posed PlayerName attachment, re-read every frame with no smoothing, as the
//!   reference does.
//! - Seat: the top line's baseline is at `anchor.z + lineCount*scale` and the block hangs down one
//!   pitch per line.
//! - Show gate (`0x729c70`): [`name_shown`] over the thirteen
//!   `UnitName*` bits of [`NameConfig`].
//! - Lines (`0x72d4f0`): an NPC's name and `<Subname>`; a player's AFK/DND/GM/Dev prefixes, the
//!   a4 title slot (`UnitNamePlayerPVPTitle`, bit `0x8`) and name, and `<Guild>`. The guild (a5)
//!   and subname (a6) slots share the format `"\n<%s>"` and are never both reached; a5 alone is
//!   CVar-gated. A unit holding an applied aura-279 effect takes its caster's lines (`0x72d590`).
//! - The a4 slot is 12340's chosen-title lookup (`0x72a290`): a player's `PLAYER_CHOSEN_TITLE` row
//!   from `CharTitles.dbc` with the name in its `%s`, gendered, and the `PVP_MEDAL<n>` line under
//!   it for a set `PLAYER_BYTES_3` byte 2; never a creature's.
//!
//! - A unit with a pet number shows no subname (`0x72d85d`); under it, the owner line
//!   (`0x61e830`, [`owner_line`]), which the unit tooltip shares. Another realm's player has
//!   `FOREIGN_SERVER_LABEL` at the block's end (`0x72d7f6`), after the guild line.

use std::collections::HashMap;

use bevy::prelude::*;

use benilla_protocol::{EntityKind, OwnerFallback};
use benilla_ui::script::{JustifyH, JustifyV, Outline, TitleRow};

use crate::target::{highlight_variant, CombatFlash, Factions, RingVariant, Selection};
use crate::ui_host::text::{layout_text_quads, Justify, TextSeat, UiFontAtlas};
use crate::units::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use crate::units::names::NameCache;
use benilla_session::net::{Guid, NetCommands, NetEntity, ObjectStore, Reputations, SelfPlayer};
use benilla_ui::text::layout::FontSpec;
use benilla_world::view::WorldCamera;

/// The height-scale law: `d > KNEE ? d/KNEE · RATE · FLOOR : FLOOR`, `d` the anchor's height above
/// the feet in world units.
const SCALE_FLOOR: f32 = 0.2; //
const SCALE_KNEE: f32 = 4.0; //
const SCALE_RATE: f32 = 1.5; //

/// The `UnitName*` CVars' bits in the name mask (`[0xd380a0]`): the registrar (`0x7e6150`) hands
/// each row its bit and the rows' change callback (`0x7e60e0`) sets or clears it.
pub(crate) mod name_bit {
    pub(crate) const OWN: u32 = 0x1;
    pub(crate) const NPC: u32 = 0x2;
    /// The guild line (`0x72d789`), not a whole name.
    pub(crate) const PLAYER_GUILD: u32 = 0x4;
    /// The a4 title slot (`0x72d749`), not a whole name.
    pub(crate) const PLAYER_PVP_TITLE: u32 = 0x8;
    pub(crate) const ENEMY_PLAYER: u32 = 0x10;
    pub(crate) const ENEMY_PET: u32 = 0x20;
    pub(crate) const ENEMY_TOTEM: u32 = 0x40;
    pub(crate) const FRIENDLY_PLAYER: u32 = 0x80;
    pub(crate) const FRIENDLY_PET: u32 = 0x100;
    pub(crate) const FRIENDLY_TOTEM: u32 = 0x200;
    pub(crate) const NON_COMBAT: u32 = 0x400;
    pub(crate) const ENEMY_GUARDIAN: u32 = 0x1000;
    /// Set and cleared by its row, but no reader tests it: a guardian on either side reads
    /// [`ENEMY_GUARDIAN`] (`0x729e54`).
    pub(crate) const FRIENDLY_GUARDIAN: u32 = 0x2000;
}

/// Each `UnitName*` row, lowercased, with its bit.
pub(crate) const NAME_CVARS: [(&str, u32); 13] = [
    ("unitnameown", name_bit::OWN),
    ("unitnamenpc", name_bit::NPC),
    ("unitnameplayerguild", name_bit::PLAYER_GUILD),
    ("unitnameplayerpvptitle", name_bit::PLAYER_PVP_TITLE),
    ("unitnameenemyplayername", name_bit::ENEMY_PLAYER),
    ("unitnameenemypetname", name_bit::ENEMY_PET),
    ("unitnameenemyguardianname", name_bit::ENEMY_GUARDIAN),
    ("unitnameenemytotemname", name_bit::ENEMY_TOTEM),
    ("unitnamefriendlyplayername", name_bit::FRIENDLY_PLAYER),
    ("unitnamefriendlypetname", name_bit::FRIENDLY_PET),
    ("unitnamefriendlyguardianname", name_bit::FRIENDLY_GUARDIAN),
    ("unitnamefriendlytotemname", name_bit::FRIENDLY_TOTEM),
    ("unitnamenoncombatcreaturename", name_bit::NON_COMBAT),
];

/// The name mask (`[0xd380a0]`), the `UnitName*` CVars as one word.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NameConfig(pub(crate) u32);

impl NameConfig {
    pub(crate) fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
}

impl Default for NameConfig {
    /// The registered defaults: guild, title, enemy and friendly players and pets "1".
    fn default() -> Self {
        use name_bit::*;
        Self(
            PLAYER_GUILD
                | PLAYER_PVP_TITLE
                | ENEMY_PLAYER
                | ENEMY_PET
                | FRIENDLY_PLAYER
                | FRIENDLY_PET,
        )
    }
}

/// Whether a plate or a chat bubble keeps the unit's name away (`0x729cea`): neither does while the
/// UI is hidden (`[0xac80a8]`), as neither is drawn then.
fn name_covered(world_ui: bool, plate: bool, bubble: bool) -> bool {
    world_ui && (plate || bubble)
}

/// What the name gate (`0x729c70`) reads off a unit the viewer does not control.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct NameSubject {
    pub(crate) is_player: bool,
    /// The current target (`[0xbd07b0]`), named whatever the CVars.
    pub(crate) is_target: bool,
    /// The player can cooperate with it (`0x729b30`).
    pub(crate) cooperates: bool,
    /// The player can attack it (`0x729740`).
    pub(crate) attackable: bool,
    /// `UNIT_FIELD_BYTES_1` byte 2 bit `0x2`.
    pub(crate) stealthed: bool,
    /// The controller, `CHARMEDBY` else `CREATEDBY`, is a player in view.
    pub(crate) player_controlled: bool,
    /// `CREATEDBY` set, `SUMMONEDBY` clear and flags bit `0x200` (`0x729dc9`).
    pub(crate) created_marker: bool,
    pub(crate) creature_type: u32,
    /// The creator read (`0x71b600`) answers: `CREATEDBY` with neither `CHARMEDBY` nor
    /// `SUMMONEDBY`.
    pub(crate) guardian: bool,
    /// The `CHARMEDBY` unit rides this one and is the viewer or one it can cooperate with
    /// (`0x729e96`-`0x729ec2`).
    pub(crate) friendly_driver: bool,
}

/// `SPELL_AURA` 279, whose holder is named as the aura's caster (`0x72d590`).
const AURA_INITIALIZE_IMAGES: u32 = 279;

/// The casters `0x72d4f0`'s head walks, in aura-slot order: each aura with an applied effect
/// that applies aura 279. The first one in view is the line source; one not found walks on.
pub(crate) fn image_casters(
    auras: &crate::units::unit_auras::UnitAuras,
    effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
) -> Vec<u64> {
    auras
        .iter()
        .filter(|a| applies_images(a, &effect_auras))
        .map(|a| a.caster)
        .collect()
}

/// Whether aura `a` has an applied effect that applies aura 279 (`0x72d590`-`0x72d5a9`).
fn applies_images(
    a: &benilla_ui::frames::unit_auras::UnitAura,
    effect_auras: &impl Fn(u32) -> Option<[u32; 3]>,
) -> bool {
    effect_auras(a.spell_id).is_some_and(|effects| {
        (0..3).any(|i| effects[i] == AURA_INITIALIZE_IMAGES && a.flags & (1 << i) != 0)
    })
}

/// Each spell row's three applied-aura types, which the image walk reads for aura 279
/// (`0x72a087`-`0x72a0a9`); `None` for a spell with no row, or with no spell table.
pub(crate) fn effect_auras(
    spells: Option<&crate::windows::action::Spells>,
) -> impl Fn(u32) -> Option<[u32; 3]> + Copy + '_ {
    move |id| {
        spells
            .and_then(|s| s.catalog.get(id))
            .map(|d| d.effect_apply_aura)
    }
}

/// A guid's `T` in view off a system's query, through the object manager `index`: what the unit
/// name and the by-guid name read of an object in view (`0x4d4db0`).
pub(crate) fn held_by_guid<'a, 'w, 's, 'd, T: Component>(
    index: Option<&'a benilla_session::net::GuidIndex>,
    query: &'a Query<'w, 's, &'d T>,
) -> impl Fn(u64) -> Option<&'a T> + Copy + use<'a, 'w, 's, 'd, T> {
    move |guid| index?.0.get(&guid).and_then(|&e| query.get(e).ok())
}

/// What the unit name (`0x72a000`) reads for a unit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitName<'a> {
    /// The unit's own name, or its image caster's when that is a unit in view (`0x72a16c`);
    /// `None` while it is not cached (asked), which reads the unit name's own text for a unit it
    /// cannot name (`0x72a24d`-`0x72a267`).
    Own(Option<&'a str>),
    /// An image caster that is not a unit in view, named by guid (`0x72a18a` -> `0x74d750`): a
    /// player's name joined with its realm, a creature's, pet's or gameobject's off its cache, and
    /// for none the by-guid name's own text (`0x74d8ef`-`0x74d90b`).
    ByGuid(OwnerName<'a>),
}

impl UnitName<'_> {
    /// The text `0x72a000` returns: `unknown_being` for a unit it cannot name, `unknown_object`
    /// for an out-of-view caster the by-guid name cannot name.
    pub(crate) fn text(
        self,
        unknown_being: impl FnOnce() -> String,
        unknown_object: impl FnOnce() -> String,
    ) -> String {
        match self {
            Self::Own(name) => name.map_or_else(unknown_being, str::to_owned),
            Self::ByGuid(who) => who.text(unknown_object),
        }
    }
}

/// Unit name (`0x72a000`): with `follow` on and an applied aura-279 effect, names the unit by the
/// first aura's caster: as a unit in view with `follow` off (`0x72a16c`), else by guid
/// (`0x72a18a` -> `0x74d750`, so `go_templates` names a gameobject caster); otherwise resolves
/// `guid` off the name cache.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_unit_name<'s, 'a>(
    guid: u64,
    follow: bool,
    unit_store: impl Fn(u64) -> Option<&'s benilla_session::net::ObjectStore>,
    unit_auras: impl Fn(u64) -> Option<&'s crate::units::unit_auras::UnitAuras>,
    effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
    names: &'a crate::units::names::NameCache,
    go_templates: Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
    net: &benilla_session::net::NetCommands,
) -> UnitName<'a> {
    resolve_unit_name_with(
        guid,
        follow,
        unit_store,
        unit_auras,
        effect_auras,
        names,
        || go_templates,
        net,
    )
}

/// [`resolve_unit_name`] with the gameobject cache read only by the leg that names an
/// out-of-view caster by guid (`0x72a18a` -> `0x74d750`). Marked inline: before the split, each
/// caller inlined its unit and aura lookups into this body.
#[allow(clippy::too_many_arguments)]
#[inline]
fn resolve_unit_name_with<'s, 'a>(
    guid: u64,
    follow: bool,
    unit_store: impl Fn(u64) -> Option<&'s benilla_session::net::ObjectStore>,
    unit_auras: impl Fn(u64) -> Option<&'s crate::units::unit_auras::UnitAuras>,
    effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
    names: &'a crate::units::names::NameCache,
    go_templates: impl FnOnce() -> Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
    net: &benilla_session::net::NetCommands,
) -> UnitName<'a> {
    if follow {
        if let Some(caster) = unit_auras(guid).and_then(|a| first_image_caster(a, effect_auras)) {
            return follow_caster(caster, unit_store, names, go_templates, net);
        }
    }
    UnitName::Own(names.resolve_unit(guid, unit_store(guid), net))
}

/// The first of [`image_casters`], walked without collecting: the caster `0x72a000`'s follow
/// reads (`0x72a043`-`0x72a0cc`). Marked inline: each caller's own walk was inlined before they
/// shared this one.
#[inline]
fn first_image_caster(
    auras: &crate::units::unit_auras::UnitAuras,
    effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
) -> Option<u64> {
    auras
        .iter()
        .find(|a| applies_images(a, &effect_auras))
        .map(|a| a.caster)
}

/// The unit name's follow leg for an image's first applied `caster` (`0x72a145`-`0x72a18a`): a
/// unit in view is named again with `follow` off (`0x72a16c`), any other by guid (`0x74d750`).
fn follow_caster<'s, 'a>(
    caster: u64,
    unit_store: impl Fn(u64) -> Option<&'s benilla_session::net::ObjectStore>,
    names: &'a crate::units::names::NameCache,
    go_templates: impl FnOnce() -> Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
    net: &benilla_session::net::NetCommands,
) -> UnitName<'a> {
    match unit_store(caster).filter(|s| s.is_unit()) {
        Some(store) => UnitName::Own(names.resolve_unit(caster, Some(store), net)),
        None => UnitName::ByGuid(OwnerName::by_guid(caster, names, go_templates(), net)),
    }
}

/// Whether the by-guid name (`0x74d750`) names `guid` through the unit name with `follow` on
/// when it is a unit in view (`0x74d7ea`-`0x74d8b1`): its high word masked by `0xF0F0` reads
/// `0xF030` (a creature) or `0xF050` (a vehicle). A player, a pet or a gameobject reads its cache.
pub(crate) fn named_by_unit_walk(guid: u64) -> bool {
    matches!(benilla_protocol::guid::high(guid) & 0xF0F0, 0xF030 | 0xF050)
}

/// [`resolve_unit_name`] off the `World`: the units in view, their auras, the spell rows and the
/// gameobject cache. [`UnitName::Own`]`(None)` while the name is not cached (asked) or without
/// the name cache.
pub(crate) fn world_unit_name(world: &World, guid: u64, follow: bool) -> UnitName<'_> {
    let index = world.get_resource::<benilla_session::net::GuidIndex>();
    world_unit_name_by(world, guid, follow, |g| {
        index.and_then(|i| i.0.get(&g)).copied()
    })
}

/// [`world_unit_name`] of a unit its caller has already found in view: `unit` is `guid`'s object,
/// and any other guid (an image's caster) is looked up through the object manager only when the
/// walk reads it.
pub(crate) fn world_unit_name_of(
    world: &World,
    unit: Entity,
    guid: u64,
    follow: bool,
) -> UnitName<'_> {
    world_unit_name_by(world, guid, follow, |g| {
        if g == guid {
            Some(unit)
        } else {
            world
                .get_resource::<benilla_session::net::GuidIndex>()
                .and_then(|i| i.0.get(&g))
                .copied()
        }
    })
}

/// [`world_unit_name`] over `entity`, each guid's object in view.
fn world_unit_name_by(
    world: &World,
    guid: u64,
    follow: bool,
    entity: impl Fn(u64) -> Option<Entity> + Copy,
) -> UnitName<'_> {
    let spells = world.get_resource::<crate::windows::action::Spells>();
    let Some((names, net)) = world
        .get_resource::<crate::units::names::NameCache>()
        .zip(world.get_resource::<benilla_session::net::NetCommands>())
    else {
        return UnitName::Own(None);
    };
    resolve_unit_name_with(
        guid,
        follow,
        |g| entity(g).and_then(|e| world.get::<benilla_session::net::ObjectStore>(e)),
        |g| entity(g).and_then(|e| world.get::<crate::units::unit_auras::UnitAuras>(e)),
        effect_auras(spells),
        names,
        || world.get_resource::<crate::game_world::go_templates::GameObjectTemplates>(),
        net,
    )
}

/// [`world_unit_name`]'s text, with the texts for a name it lacks off the world's VM; "" for
/// those with no VM.
pub(crate) fn world_unit_text(world: &World, guid: u64, follow: bool) -> String {
    match world.get_non_send_resource::<benilla_ui::script::UiScript>() {
        Some(script) => world_unit_text_in(world, script, guid, follow),
        None => world_unit_name(world, guid, follow).text(String::new, String::new),
    }
}

/// [`world_unit_name`]'s text, with the texts for a name it lacks off `script`, the VM a Lua call
/// runs in: the unit name's for a unit it cannot name (`0x72a24d`-`0x72a267`), the by-guid
/// name's for an out-of-view caster it cannot name (`0x74d8ef`-`0x74d90b`).
pub(crate) fn world_unit_text_in(
    world: &World,
    script: &benilla_ui::script::UiScript,
    guid: u64,
    follow: bool,
) -> String {
    world_unit_name(world, guid, follow).text(|| script.unknown_being(), || script.unknown_object())
}

/// [`world_unit_text_in`] of a unit its caller has already found in view ([`world_unit_name_of`]).
pub(crate) fn world_unit_text_of(
    world: &World,
    script: &benilla_ui::script::UiScript,
    unit: Entity,
    guid: u64,
    follow: bool,
) -> String {
    world_unit_name_of(world, unit, guid, follow)
        .text(|| script.unknown_being(), || script.unknown_object())
}

/// Each named unit's [`image_casters`], re-walked only when its aura packets or the spell table
/// move, so a steady frame reads no spell rows; and this frame's caster line units whose walks
/// it holds without a plate of their own, emptied each frame with its table kept, so a steady
/// frame allocates neither.
#[derive(Default)]
pub(crate) struct ImageCasters(
    bevy::ecs::entity::EntityHashMap<((u64, bool), Vec<u64>)>,
    bevy::ecs::entity::EntityHashSet,
);

/// `unit`'s [`image_casters`] off `cache`, walked again only when its aura packets or the spell
/// table moved, so a steady frame allocates nothing.
fn cached_casters<'c>(
    cache: &'c mut ImageCasters,
    unit: Entity,
    auras: &crate::units::unit_auras::UnitAuras,
    spells_loaded: bool,
    effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
) -> &'c [u64] {
    let stamp = (auras.packets(), spells_loaded);
    let slot = cache.0.entry(unit).or_default();
    if slot.0 != stamp {
        *slot = (stamp, image_casters(auras, effect_auras));
    }
    &slot.1
}

/// Titles 1 and 3 (`UNITNAME_SUMMON_TITLE1` `"%s's Pet"`, `TITLE3` `"%s's Minion"`), the owner
/// line's picks by creature type (`0x61e94a`) for a `-1` title, a missing row or a spell with no
/// summon effect.
const SUMMON_TITLE_BEAST: i32 = 1;
const SUMMON_TITLE_OTHER: i32 = 3;
/// `CreatureType` 1, Beast.
const CREATURE_TYPE_BEAST: u32 = 1;

/// The owner line's pick (`0x61e830`): whose name fills `UNITNAME_SUMMON_TITLE<title>`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct OwnerLine {
    pub(crate) owner: u64,
    pub(crate) title: i32,
}

/// The owner line of a unit with descriptor `fields` (`0x61e830`): its owner is `CHARMEDBY` else
/// `CREATEDBY`, one hop further when that owner is held (`unit`) and has one itself (`0x61e8b7`).
/// The title is the `SummonProperties` row (`summon_title`) named by the first `SUMMON` effect of
/// the unit's `UNIT_CREATED_BY_SPELL` (`summon_row`); `0` is no line, and a `-1`, a missing row
/// or no such effect picks by `creature_type` (`0x61e943`). `None` with no owner.
pub(crate) fn owner_line<'a>(
    fields: &benilla_protocol::ObjectFields,
    unit: impl Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
    summon_row: impl Fn(u32) -> Option<u32>,
    summon_title: impl Fn(u32) -> Option<i32>,
    creature_type: impl FnOnce() -> u32,
) -> Option<OwnerLine> {
    let controller = |f: &benilla_protocol::ObjectFields| f.unit_owner(OwnerFallback::CreatedBy);
    let first = controller(fields)?;
    let owner = unit(first).and_then(controller).unwrap_or(first);
    let title = fields
        .unit_created_by_spell()
        .and_then(summon_row)
        .and_then(summon_title)
        .filter(|&t| t != -1)
        .unwrap_or_else(|| {
            if creature_type() == CREATURE_TYPE_BEAST {
                SUMMON_TITLE_BEAST
            } else {
                SUMMON_TITLE_OTHER
            }
        });
    (title != 0).then_some(OwnerLine { owner, title })
}

/// [`owner_line`] and its owner's name for `unit`, off the live resources: `held` maps a guid to
/// the object in view, `held_auras` its auras for a creature owner under an image aura
/// (`0x74d8a9`-`0x74d8b1` -> `0x72a000`), `go_templates` a gameobject owner's cache record
/// (`0xF110`), the spell rows give the `SUMMON` effect's row, `SummonProperties.dbc` its title.
/// The overhead name and the unit tooltip (`0x621610`) both read it. With no `net` the owner is
/// not named, and the line reads `UNKNOWNOBJECT` as 12340 does for a name it lacks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn unit_owner_line<'s, 'n>(
    unit: &'s ObjectStore,
    held: impl Fn(u64) -> Option<&'s ObjectStore>,
    held_auras: impl Fn(u64) -> Option<&'s crate::units::unit_auras::UnitAuras>,
    spells: Option<&crate::windows::action::Spells>,
    summons: Option<&crate::spell::SummonSlots>,
    names: &'n NameCache,
    go_templates: Option<&'n crate::game_world::go_templates::GameObjectTemplates>,
    net: Option<&NetCommands>,
) -> Option<(OwnerLine, OwnerName<'n>)> {
    let line = owner_line(
        &unit.0,
        |g| held(g).map(|s| &s.0).filter(|f| f.is_unit()),
        |spell| {
            spells
                .and_then(|s| s.catalog.get(spell))
                .and_then(|d| d.summon_properties_row())
        },
        |row| summons.and_then(|s| s.0.title(row)),
        || crate::units::creature_type::CreatureTypeSources::of_resources(names, spells).of(unit),
    )?;
    let who = match net {
        Some(net) => OwnerName::resolve(
            line.owner,
            &held,
            &held_auras,
            effect_auras(spells),
            names,
            go_templates,
            net,
        ),
        None => OwnerName {
            name: None,
            realm: None,
        },
    };
    Some((line, who))
}

/// The owner's name as the line reads it (`0x74d750`): a player's cached name and realm, joined
/// `"%s-%s"` (`0x4fd220`), else a creature/pet owner (following an applied aura-279 image caster
/// when in view, `0x74d8a9`-`0x74d8b1`), else a gameobject owner (`0xF110`) from the gameobject
/// cache; `None` reads `UNKNOWNOBJECT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct OwnerName<'a> {
    pub(crate) name: Option<&'a str>,
    pub(crate) realm: Option<&'a str>,
}

impl<'a> OwnerName<'a> {
    #[cfg(test)]
    pub(crate) fn of(
        owner: u64,
        store: Option<&ObjectStore>,
        names: &'a NameCache,
        net: &NetCommands,
    ) -> Self {
        Self::resolve(
            owner,
            |g| (g == owner).then_some(store).flatten(),
            |_| None,
            |_| None,
            names,
            None,
            net,
        )
    }

    pub(crate) fn resolve<'s>(
        owner: u64,
        held: impl Fn(u64) -> Option<&'s ObjectStore>,
        held_auras: impl Fn(u64) -> Option<&'s crate::units::unit_auras::UnitAuras>,
        effect_auras: impl Fn(u32) -> Option<[u32; 3]>,
        names: &'a NameCache,
        go_templates: Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
        net: &NetCommands,
    ) -> Self {
        if benilla_protocol::guid::is_gameobject(owner) {
            let name = benilla_protocol::guid::entry(owner)
                .and_then(|entry| go_templates?.name_by_entry(entry, net))
                .filter(|s| !s.is_empty());
            return Self { name, realm: None };
        }
        let player = benilla_protocol::guid::is_player(owner);
        let name = if player {
            names.resolve_unit(owner, held(owner).filter(|s| s.0.is_unit()), net)
        } else {
            match resolve_unit_name(
                owner,
                !benilla_protocol::guid::is_pet(owner),
                |g| held(g).filter(|s| s.0.is_unit()),
                held_auras,
                effect_auras,
                names,
                go_templates,
                net,
            ) {
                UnitName::Own(name) => name,
                // The unit name hands back the by-guid name of an out-of-view caster whole, its
                // own text included, which the test at `0x74d8e6` passes.
                UnitName::ByGuid(who) => return who,
            }
        };
        Self {
            name: name.filter(|s| !s.is_empty()),
            realm: player.then(|| names.player_realm(owner)).flatten(),
        }
    }

    /// `0x74d750` for an object that is not a unit in view, so nothing is followed: a player's
    /// name cache record with its realm, a creature's or vehicle's creature record by the guid's
    /// entry, a pet's record by the guid's pet number, a gameobject's cache record.
    pub(crate) fn by_guid(
        guid: u64,
        names: &'a NameCache,
        go_templates: Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
        net: &NetCommands,
    ) -> Self {
        Self::resolve(
            guid,
            |_| None::<&ObjectStore>,
            |_| None::<&crate::units::unit_auras::UnitAuras>,
            |_| None,
            names,
            go_templates,
            net,
        )
    }

    /// The text, with `unknown` (`UNKNOWNOBJECT`) for no name.
    pub(crate) fn text(self, unknown: impl FnOnce() -> String) -> String {
        self.text_or_none().unwrap_or_else(unknown)
    }

    /// The text, `None` for no name.
    pub(crate) fn text_or_none(self) -> Option<String> {
        let name = self.name?;
        Some(match self.realm {
            Some(realm) => format!("{name}-{realm}"),
            None => name.to_owned(),
        })
    }
}

/// The overhead block's name (`0x72a290` -> `0x72a000(0, 1)` at `0x72a3c7` and `0x72a44e`) and,
/// for a player, whether it takes the realm tag (`0x72d7c4`-`0x72d7f0`). Both read the unit name
/// with follow on, so a line unit under an image aura is named by its first applied caster
/// (`follow`): a unit in view by its own name, whose realm the tag reads (`0x72a16c`), any other by
/// guid (`0x72a18a`), its realm in its text and the tag's realm left unset. `None` while a unit's
/// own name is not cached (asked).
#[allow(clippy::too_many_arguments)]
fn plate_name<'s, 'a>(
    line_guid: u64,
    line_store: Option<&'s ObjectStore>,
    line_self: bool,
    is_player: bool,
    follow: Option<u64>,
    held: impl Fn(u64) -> Option<&'s ObjectStore>,
    names: &'a NameCache,
    go_templates: Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
    net: &NetCommands,
) -> Option<(UnitName<'a>, bool)> {
    let (name, realm_of) = match follow {
        None => (
            UnitName::Own(names.resolve_unit(line_guid, line_store, net)),
            Some(line_guid),
        ),
        Some(caster) => match follow_caster(caster, held, names, || go_templates, net) {
            own @ UnitName::Own(_) => (own, Some(caster)),
            by_guid @ UnitName::ByGuid(_) => (by_guid, None),
        },
    };
    if name == UnitName::Own(None) {
        return None;
    }
    let foreign = is_player && realm_of.is_some_and(|g| foreign_player(names, g, line_self));
    Some((name, foreign))
}

/// The first image caster the line unit's name follows (`0x72a000` with follow on): the unit's
/// own first (`own_first`) while it is its own line unit (no caster in view, so that one is out
/// of view), else the caster line unit's own first (`line_first`), as `0x72d4f0` names the caster
/// it passes to (`0x72d827`) with follow on again.
fn name_follow(
    own_first: Option<u64>,
    line: Option<Entity>,
    line_first: impl FnOnce(Entity) -> Option<u64>,
) -> Option<u64> {
    match line {
        None => own_first,
        Some(unit) => line_first(unit),
    }
}

/// What a live plate's name line was built from: a unit's own name, or a by-guid caster's name
/// and realm, compared in place on a steady frame.
#[derive(PartialEq, Eq, Debug)]
enum LineName {
    Own(String),
    ByGuid(Option<String>, Option<String>),
}

impl LineName {
    fn matches(&self, now: UnitName<'_>) -> bool {
        match (self, now) {
            (Self::Own(was), UnitName::Own(Some(name))) => was == name,
            (Self::ByGuid(name, realm), UnitName::ByGuid(who)) => {
                name.as_deref() == who.name && realm.as_deref() == who.realm
            }
            _ => false,
        }
    }

    fn of(now: UnitName<'_>) -> Self {
        match now {
            UnitName::Own(name) => Self::Own(name.unwrap_or_default().to_owned()),
            UnitName::ByGuid(who) => {
                Self::ByGuid(who.name.map(str::to_owned), who.realm.map(str::to_owned))
            }
        }
    }
}

/// Whether a player's block takes the realm tag: its name record holds a realm (`0x72d7c4`) and it
/// is not the active player (`0x72d7e5`).
fn foreign_player(names: &NameCache, guid: u64, is_self: bool) -> bool {
    !is_self && names.player_realm(guid).is_some()
}

/// `FOREIGN_SERVER_LABEL`, printed into the name build's 8-byte slot (`0x72d80b`), so at most
/// seven bytes.
fn foreign_server_label(global: NameGlobal) -> Option<String> {
    let mut label = global("FOREIGN_SERVER_LABEL")?;
    truncate_bytes(&mut label, 7);
    Some(label)
}

/// Cut `text` to at most `max` bytes on a char boundary, as a fixed buffer's print leaves it.
fn truncate_bytes(text: &mut String, max: usize) {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// The a6 slot: the creature record's subname, for a unit with no pet number (`0x72d85d`); an
/// empty one is no line (`0x72d852`).
fn unit_subname<'a>(
    names: &'a NameCache,
    guid: u64,
    store: Option<&ObjectStore>,
) -> Option<&'a str> {
    if store.is_some_and(|s| s.0.unit_pet_number() != 0) {
        return None;
    }
    crate::windows::unit::record_entry(guid, store)
        .and_then(|e| names.creature_subname(e))
        .filter(|s| !s.trim().is_empty())
}

/// The block's last two slots: the owner line as its own `"\n<%s>"` line (`0x72d8c7`), then the
/// realm tag glued onto whatever line ends the block (the last `%s`, `0x72d91d`).
/// `unknown` is the by-guid name's text for an owner it cannot name (`0x74d8ef`-`0x74d90b`).
fn push_tail(
    lines: &mut Vec<String>,
    owner: Option<(OwnerLine, OwnerName)>,
    foreign: bool,
    global: NameGlobal,
    unknown: &dyn Fn() -> String,
) {
    if let Some((line, who)) = owner {
        let text = who.text(unknown);
        // The name build prints the line into a 0x80 buffer (`0x72d8a2`), so 127 bytes.
        if let Some(mut text) = benilla_ui::script::summon_title_line(line.title, &text, global) {
            truncate_bytes(&mut text, 127);
            lines.push(format!("<{text}>"));
        }
    }
    if let Some(label) = foreign.then(|| foreign_server_label(global)).flatten() {
        if let Some(last) = lines.last_mut() {
            last.push_str(&label);
        }
    }
}

/// What the owner line and the realm tag were built from, compared in place on a steady frame.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
struct TailKey {
    owner: Option<(OwnerLine, Option<String>, Option<String>)>,
    /// Another realm's player (`0x72d7c4`-`0x72d7f0`).
    foreign: bool,
}

impl TailKey {
    fn matches(&self, owner: Option<(OwnerLine, OwnerName)>, foreign: bool) -> bool {
        self.foreign == foreign
            && match (&self.owner, owner) {
                (None, None) => true,
                (Some((line, name, realm)), Some((now, who))) => {
                    *line == now && name.as_deref() == who.name && realm.as_deref() == who.realm
                }
                _ => false,
            }
    }

    fn of(owner: Option<(OwnerLine, OwnerName)>, foreign: bool) -> Self {
        Self {
            owner: owner.map(|(line, who)| {
                (
                    line,
                    who.name.map(str::to_owned),
                    who.realm.map(str::to_owned),
                )
            }),
            foreign,
        }
    }
}

/// The name gate's answer for a unit past its targetable, plate/bubble and own-unit legs.
pub(crate) fn name_shown(cfg: NameConfig, s: &NameSubject) -> bool {
    use name_bit::*;
    if s.is_target {
        return true;
    }
    let side = |friendly: bool, friend_bit: u32, enemy_bit: u32| {
        cfg.has(if friendly { friend_bit } else { enemy_bit })
    };
    // Critters (8) and non-combat pets (12).
    let critter = matches!(s.creature_type, 8 | 12);
    if s.is_player {
        return if s.cooperates {
            cfg.has(FRIENDLY_PLAYER)
        } else {
            cfg.has(ENEMY_PLAYER) && !s.stealthed
        };
    }
    if s.player_controlled {
        let friendly = !s.attackable;
        if !friendly && s.stealthed {
            return false;
        }
        if s.created_marker || critter {
            return cfg.has(NON_COMBAT);
        }
        if s.creature_type == 11 {
            return side(friendly, FRIENDLY_TOTEM, ENEMY_TOTEM);
        }
        if s.guardian {
            return cfg.has(ENEMY_GUARDIAN);
        }
        return side(s.cooperates || s.friendly_driver, FRIENDLY_PET, ENEMY_PET);
    }
    if s.stealthed && s.attackable {
        return false;
    }
    if critter {
        return cfg.has(NON_COMBAT);
    }
    cfg.has(NPC)
}

/// The a1-a3 prefix slots, the player's AFK (`0x6dc8d0`), DND (`0x6dc940`) and GM (`0x6dc980`)
/// tags: each `PLAYER_FLAGS` bit reads its global, a missing one no tag; a unit's slots are stubs.
/// The own player's AFK slot also reads the client-side mirror ([`drive_nameplates`]).
const FLAG_TAG_KEYS: [(u32, &str); 3] = [
    (0x2, "CHAT_FLAG_AFK"),
    (0x4, "CHAT_FLAG_DND"),
    (0x8, "CHAT_FLAG_GM"),
];

/// `PLAYER_FLAGS` bit `0x8000`: the Dev slot's literal `<Dev>` (`0x6dc9d0`), which also clears the
/// GM tag (`0x6dc996`).
const PLAYER_FLAGS_DEVELOPER: u32 = 0x8000;

/// A global string as the name build reads it off the VM at its step (`0x819d40`, from the tags'
/// `0x6dc90f`, `0x6dc95d`), `None` where the VM defines none.
pub(crate) type NameGlobal<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The name-line prefix for a player's `PLAYER_FLAGS`, the four slots glued with no separator;
/// empty when unflagged.
fn flag_prefix(player_flags: u32, global: NameGlobal) -> String {
    let dev = player_flags & PLAYER_FLAGS_DEVELOPER != 0;
    let mut out: String = FLAG_TAG_KEYS
        .iter()
        .filter(|&&(bit, _)| player_flags & bit != 0 && !(bit == 0x8 && dev))
        .filter_map(|(_, key)| global(key))
        .collect();
    if dev {
        out.push_str("<Dev>");
    }
    out
}

/// What the a4 slot resolves beside the VM's strings, which the build reads at its step
/// ([`NameGlobal`]): `CharTitles.dbc`'s rows, and the VM session the live lines were built under.
#[derive(Resource, Default)]
pub(crate) struct PvpNameStrings {
    /// The VM session the live lines were built under; `None` before the first VM.
    session: Option<u64>,
    /// Moves when the VM or the rows change, so a line built from the old ones rebuilds.
    generation: u64,
    rows: Vec<TitleRow>,
}

impl PvpNameStrings {
    /// The VM session the live lines were built under; `None` before the first VM.
    pub(crate) fn session(&self) -> Option<u64> {
        self.session
    }

    /// A new VM's session: its strings may differ, so the live lines rebuild under it.
    pub(crate) fn set_session(&mut self, session: Option<u64>) {
        if session != self.session {
            self.session = session;
            self.generation += 1;
        }
    }

    /// `CharTitles.dbc`'s rows in file order.
    pub(crate) fn set_rows(&mut self, rows: Vec<TitleRow>) {
        if rows != self.rows {
            self.rows = rows;
            self.generation += 1;
        }
    }

    /// The chosen-title name for `key`; `None` for no title, where the plain name shows.
    fn decorated(&self, key: TitleKey, name: &str, global: NameGlobal) -> Option<String> {
        benilla_ui::script::chosen_title_name(
            |mask| benilla_ui::script::title_row(&self.rows, mask).cloned(),
            key.chosen,
            key.female,
            key.medal,
            name,
            global,
        )
    }
}

/// The a4 inputs a live line was built with: the steady frame compares these fields, so a title
/// change, a CVar flip or new strings rebuild without reading the strings again.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TitleKey {
    /// `PLAYER_CHOSEN_TITLE`, a mask id.
    chosen: i32,
    /// `UNIT_FIELD_BYTES_0` byte 2 is 1 (`0x72a2f6`).
    female: bool,
    /// `PLAYER_BYTES_3` byte 2.
    medal: u8,
    /// The a4 bit (`0x8`) was set when the line was built.
    on: bool,
    /// The [`PvpNameStrings`] generation the line was built from.
    strings: u64,
}

/// The a4 inputs for one unit, cheap enough for the steady frame: `None` off a player or before
/// its descriptor arrives.
fn title_key(
    cfg: &NameConfig,
    strings: &PvpNameStrings,
    net: &NetEntity,
    store: Option<&ObjectStore>,
) -> Option<TitleKey> {
    let store = store?;
    (net.kind == EntityKind::Player).then(|| TitleKey {
        chosen: store.0.player_chosen_title(),
        female: store.0.unit_gender() == Some(1),
        medal: store.0.player_pvp_medal().unwrap_or(0),
        on: cfg.has(name_bit::PLAYER_PVP_TITLE),
        strings: strings.generation,
    })
}

/// The reference's main name line: the a1-a3 flag tags glued on with no separator, then the a4
/// slot, the chosen-title name where `key` is on and resolves, else the plain name.
fn name_line(
    flags: u32,
    key: Option<TitleKey>,
    strings: &PvpNameStrings,
    global: NameGlobal,
    name: &str,
) -> String {
    let decorated = key
        .filter(|key| key.on)
        .and_then(|key| strings.decorated(key, name, global));
    let mut line = flag_prefix(flags, global);
    line.push_str(decorated.as_deref().unwrap_or(name));
    line
}

/// A live plate: its entity and stack, and the inputs the stack was built from, so a steady frame
/// compares fields and re-reads neither the name cache nor the install strings.
struct LiveName {
    plate: Entity,
    lines: Vec<String>,
    paint: NamePaint,
    /// The reference's line inputs at build time.
    flags: u32,
    name: LineName,
    bracketed: Option<String>,
    key: Option<TitleKey>,
    tail: TailKey,
}

/// The name's world scale for a unit whose overhead anchor sits `d` world units above its feet.
/// Shared with the raid-target marker ([`crate::units::raid_marks`]), which it raises.
pub(crate) fn height_scale(d: f32) -> f32 {
    if d > SCALE_KNEE {
        (d / SCALE_KNEE) * SCALE_RATE * SCALE_FLOOR
    } else {
        SCALE_FLOOR
    }
}

/// What a name line is painted with: the unit's highlight colour, the ring's own, which the
/// reference's name render reads (`0x725980` → `0x718ac0`): the resolver's class
/// ([`highlight_variant`]) or the combat flash.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum NamePaint {
    /// The resolver's answer.
    Variant(RingVariant),
    /// The combat-flash pulse, the highlight colour's first branch; its tint is rewritten each
    /// frame from [`CombatFlash::color`].
    Flash,
}

impl NamePaint {
    // `linear_rgb` passes the authored bytes raw into the gamma framebuffer: unlit writes
    // base_color as-is, and the frame decodes once at FFXGlow.
    fn color(self) -> Color {
        match self {
            Self::Variant(v) => v.color(),
            Self::Flash => Color::linear_rgb(1.0, 0.0, 0.0), // seed: the wave's G=0 endpoint
        }
    }
}

/// Materials per colour, meshes per line stack and the live plate per unit. The meshes bake glyph
/// UVs, so they die when the glyph sheet resets; the sheet's texture handle never changes.
#[derive(Resource, Default)]
pub(crate) struct Nameplates {
    materials: HashMap<NamePaint, Handle<StandardMaterial>>,
    meshes: HashMap<Vec<String>, Handle<Mesh>>,
    /// unit → its live plate and the inputs the stack was built from.
    live: bevy::ecs::entity::EntityHashMap<LiveName>,
    /// The atlas generation the meshes' UVs were built from; `None` before the first build.
    baked_from: Option<u64>,
}

impl Nameplates {
    /// The plate floating over `unit`, if it shows one.
    pub(crate) fn plate_of(&self, unit: Entity) -> Option<Entity> {
        self.live.get(&unit).map(|l| l.plate)
    }

    /// Whether `unit` shows an overhead name (the reference's `[unit+0xb0]` name object is live,
    /// `0x7e5150`); the questgiver marker's raised (anim 190) bob keys on it (`0x715560`).
    pub(crate) fn shows(&self, unit: Entity) -> bool {
        self.live.contains_key(&unit)
    }

    /// The line count of `unit`'s live name, for the raid marker's seat (one pitch above the
    /// block, or at the bare anchor when no name shows).
    pub(crate) fn line_count(&self, unit: Entity) -> Option<usize> {
        self.live.get(&unit).map(|live| live.lines.len())
    }
}

/// Marker on a plate entity (a world-pass billboard mesh, root-level, following its unit). It casts
/// no shadow-map shadow: world text draws in its own pass after the scene, in no caster query of
/// the reference's (`0x7bb9d0`, `0x875f80`).
#[derive(Component)]
#[require(bevy::light::NotShadowCaster)]
struct NamePlate;

/// Deviation: a mounted plate keeps only this fraction of its seat's oscillation about a slow
/// mean, because the raw seat, which the reference also rides, read more intense than the
/// reference side by side. `1.0` is the raw seat; on-foot plates are untouched.
const ROCK_KEEP: f32 = 0.7;
/// The mean tracker's rate (1/s): slow against the ~1 Hz gallop, fast enough to follow a stance.
const ROCK_MEAN_RATE: f32 = 1.5;
/// A residual this large (yd) is a stance change (mount swap, teleport): snap the mean to it.
const ROCK_SNAP: f32 = 1.0;

/// The raster size (logical px) of the mesh bake, which only sets crispness. Deviation: larger than
/// the reference's 32 px `UNIT_NAME_FONT` raster, which it magnifies, because a larger source is
/// crisper up close.
const BAKE_PX: f32 = 36.0;

/// Build one name-block mesh in pitch units: x centered, y up, line `i`'s baseline at
/// `lineCount - i`, one pitch being the font size. The baseline sits `TextEngine::ascent_ratio`
/// into the layout cell (the `[0x17c]` load param), as in the 2-D path.
fn build_name_mesh(atlas: &mut UiFontAtlas, lines: &[String]) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let n = lines.len() as f32;
    // The baseline's place in the one-pitch cell, `round(size * asc/(asc+|desc|))`; it only has to
    // agree with `layout_text_quads`, since the baseline stays on the grid either way.
    let mut e = atlas.lock();
    // The size the glyphs are laid out at: `BAKE_PX` rounded to whole device pixels and back.
    let src = e.drawn_size(BAKE_PX);
    let baseline_frac =
        ((f64::from(src) * f64::from(e.ascent_ratio(None)) + 0.5).floor() / f64::from(src)) as f32;
    for (i, line) in lines.iter().enumerate() {
        let glyphs = layout_text_quads(
            &mut e,
            line,
            Rect::from_center_size(Vec2::ZERO, Vec2::ZERO),
            [1.0, 1.0, 1.0, 1.0], // the material tints; glyph alpha rides the texture
            Justify {
                h: JustifyH::Center,
                v: JustifyV::Middle,
            },
            0,
            FontSpec {
                path: None, // UNIT_NAME_FONT = Friz Quadrata, the default face
                height: Some(BAKE_PX),
                outline: Outline::None,
                alpha_gradient: None,
                spacing: 0.0,
                wrap: benilla_ui::script::TextWrap::default(),
            },
            // A world billboard: the glyphs are re-seated in pitch units below, off the UI grid.
            TextSeat::Exact,
        );
        // Recenter the ink box on x = 0, then normalize px → pitch units, flipping y-down px into
        // y-up locals within this line's band.
        let Some(bounds) = glyphs.iter().map(|q| q.rect).reduce(|a, b| a.union(b)) else {
            continue;
        };
        let cx = (bounds.min.x + bounds.max.x) * 0.5;
        // Line `i`'s baseline lands at local y = n - i; the layout puts it `baseline_frac` of a
        // cell below the cell top, so the cell top maps to n - i + baseline_frac.
        let line_top = n - i as f32 + baseline_frac;
        for q in &glyphs {
            let x0 = (q.rect.min.x - cx) / src;
            let x1 = (q.rect.max.x - cx) / src;
            let y0 = line_top - q.rect.min.y / src; // px top → local (higher)
            let y1 = line_top - q.rect.max.y / src; // px bottom → local (lower)
            let base = positions.len() as u32;
            positions.extend([[x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0], [x0, y1, 0.0]]);
            let [tl, tr, br, bl] = q.uv.corners;
            uvs.extend([tl, tr, br, bl]);
            normals.extend([[0.0, 0.0, 1.0]; 4]);
            indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    drop(e);
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Drive the plates: gate, resolve lines and colour, and rebuild the plate on change, in Update
/// where mesh churn is supported.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn drive_nameplates(
    mut commands: Commands,
    units: Query<
        (
            Entity,
            &NetEntity,
            &Guid,
            &Transform,
            Option<&ObjectStore>,
            // The viewer's own units (`0x71ffc0`): the active player or the unit it moves.
            (Has<SelfPlayer>, Has<benilla_session::net::ActiveMover>),
        ),
        crate::ui_host::portrait::NotBooth,
    >,
    self_store: Query<(&Guid, &ObjectStore), With<SelfPlayer>>,
    // The optimistic AFK mirror, the own player's `<AFK>` override.
    mirror: Res<crate::windows::chat::AfkMirror>,
    // The show-gate inputs, one tuple param for Bevy's 16-param ceiling.
    gates: (
        Res<Selection>,
        Res<CombatFlash>,
        Option<Res<crate::player::CameraControl>>,
        Res<crate::units::vplates::VPlates>,
        Res<crate::units::chat_bubble::BubblesActive>,
        // The group roster: the reaction's party rung and the highlight's party colours.
        Res<crate::windows::party::GroupState>,
        // The friend list: the highlight's friend colour.
        Res<crate::windows::social::SocialState>,
        // The active battlefield's arena test, which drops the highlight's PvP flag.
        crate::windows::arena::ArenaInstance,
        // The UnitName* CVar mask.
        Res<NameConfig>,
        // The title rows and the VM the build reads its strings off.
        crate::windows::honor::NameStrings,
        // A controller guid to its unit, for the player-controlled arm.
        Res<benilla_session::net::GuidIndex>,
        // The seats units ride, for the driver leg.
        Query<&crate::units::vehicle::Passenger>,
        // The auras and their spells' effect auras, for the aura-279 line source.
        Query<&crate::units::unit_auras::UnitAuras>,
        Option<Res<crate::windows::action::Spells>>,
        Local<ImageCasters>,
        // `SummonProperties.dbc`, the owner line's titles.
        Option<Res<crate::spell::SummonSlots>>,
    ),
    names: Res<NameCache>,
    // The guild cache, the a5 line's text; a miss sends `CMSG_GUILD_QUERY`.
    guilds: Res<crate::windows::guild::GuildCache>,
    net_commands: Res<NetCommands>,
    factions: Option<Res<Factions>>,
    reputations: Res<Reputations>,
    camera: Query<&Transform, (With<WorldCamera>, crate::ui_host::portrait::NotBooth)>,
    mut atlas: Option<ResMut<UiFontAtlas>>,
    mut plates: ResMut<Nameplates>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    // The `overhead_anchor` inputs, for the spawn-frame seat only.
    anchor_q: (
        Query<&BoneAttach>,
        Query<&benilla_world::rig_anim::RigPose>,
        Query<&OverheadFallback>,
        Query<&GlobalTransform>,
        Query<(), With<crate::units::entities::mount::MountChild>>,
        // The highlight's viewer: the possessed unit or the flagged seat's vehicle (`0x521ded`).
        crate::player::far_sight::Viewer,
        // Whether the body is drawn: a unit outside the scene has nothing to float a name over.
        benilla_world::scene_draw::SceneShown,
        // Gameobject cache, for a summon created by a gameobject (`0x74d750`, `0xF110`).
        Option<Res<crate::game_world::go_templates::GameObjectTemplates>>,
        Res<crate::ui_host::script::WorldUiShown>,
    ),
) {
    let (
        selection,
        flash,
        rig,
        vplates,
        bubbles,
        group,
        social,
        arena,
        name_cfg,
        mut name_strings,
        index,
        passengers,
        auras,
        spells,
        mut image_cache,
        summons,
    ) = gates;
    let (self_guid, own_store) = self_store
        .single()
        .map_or((None, None), |(g, s)| (Some(g.0), Some(s)));
    let in_arena = arena.active();
    // A new VM may define other strings: the live lines rebuild under it.
    name_strings.sync_session();
    let (Ok(cam_tf), Some(atlas)) = (camera.single(), atlas.as_mut()) else {
        return;
    };
    // A glyph-sheet reset moves every cached UV.
    drop_stale_glyph_caches(&mut plates, atlas.generation, &mut commands);
    // The palette materials, once (they need the atlas image).
    if plates.materials.is_empty() {
        let image = atlas.image();
        for kind in RingVariant::ALL
            .map(NamePaint::Variant)
            .into_iter()
            .chain([NamePaint::Flash])
        {
            plates.materials.insert(
                kind,
                materials.add(StandardMaterial {
                    base_color: kind.color(),
                    base_color_texture: Some(image.clone()),
                    unlit: true,
                    // Depth-tested; Blend skips the depth write (the module doc's deviation).
                    alpha_mode: AlphaMode::Blend,
                    cull_mode: None,
                    // Sorted after every ordinary transparent (sign law in `sky_order`), as the
                    // reference draws world text after the liquid; water cannot cover a name.
                    depth_bias: benilla_world::sky_order::Rung::NAMEPLATE,
                    ..default()
                }),
            );
        }
    }
    // Written only while a flash is live, so an idle frame does not re-upload the material.
    if flash.unit.is_some() {
        if let Some(mat) = plates
            .materials
            .get(&NamePaint::Flash)
            .and_then(|h| materials.get_mut(h))
        {
            mat.base_color = flash.color;
        }
    }
    // The billboard facing: screen-aligned (the camera's own rotation), this frame's camera.
    let facing = cam_tf.rotation;
    let mut seen = bevy::ecs::entity::EntityHashSet::default();
    // Caster line units whose own casters the cache holds without a plate of their own: this
    // frame's only, in a table kept across frames.
    image_cache.1.clear();
    for (entity, net, guid, tf, store, (is_self, moved)) in &units {
        // A name needs a drawn body; this precedes the name-show ladder.
        if !anchor_q.6.drawn(entity) {
            continue;
        }
        if !matches!(net.kind, EntityKind::Player | EntityKind::Unit) {
            continue;
        }
        // No distance cull: the name's update, cull and build compare none.
        // The targetable test (`0x71a390`): a `NOT_SELECTABLE` unit is named only as our own pet.
        let untargetable = store.is_some_and(|s| {
            s.0.unit_flags() & 0x0200_0000 != 0
                && !(s.0.unit_created_by() == self_guid
                    && own_store.and_then(|o| o.0.unit_pet_guid()) == Some(guid.0))
        });
        let covered = name_covered(
            anchor_q.8 .0,
            vplates.0.contains(&entity),
            bubbles.0.contains(&entity),
        );
        let show = if untargetable || covered {
            false
        } else if is_self || moved {
            // The own bit, before the target rescue; no name over a fully faded first-person
            // avatar.
            name_cfg.has(name_bit::OWN)
                && (!is_self
                    || rig
                        .as_deref()
                        .map_or(1.0, crate::player::CameraControl::self_fade)
                        > 0.0)
        } else {
            let is_player = net.kind == EntityKind::Player;
            let fields = store.map(|s| &s.0);
            let controller =
                fields.and_then(|f| f.unit_charmed_by().or_else(|| f.unit_created_by()));
            let player_controlled = controller
                .and_then(|g| index.0.get(&g))
                .and_then(|&e| units.get(e).ok())
                .is_some_and(|u| u.1.kind == EntityKind::Player);
            let subject = NameSubject {
                is_player,
                is_target: selection.target == Some(entity),
                cooperates: crate::target::ring::cooperates_with_player(
                    factions.as_deref(),
                    &reputations,
                    &*group,
                    store,
                    own_store,
                    is_player,
                ),
                attackable: crate::target::ring::can_attack_from_player(
                    factions.as_deref(),
                    &reputations,
                    &*group,
                    store,
                    own_store,
                    is_player,
                ),
                stealthed: fields.is_some_and(|f| f.unit_is_stealthed()),
                player_controlled,
                created_marker: fields.is_some_and(|f| {
                    f.unit_created_by().is_some()
                        && f.unit_summoned_by().is_none()
                        && f.unit_flags() & 0x200 != 0
                }),
                creature_type: fields
                    .and_then(|f| f.object_entry())
                    .and_then(|e| names.creature_type(e))
                    .unwrap_or(0),
                guardian: fields.is_some_and(|f| {
                    f.unit_created_by().is_some()
                        && f.unit_charmed_by().is_none()
                        && f.unit_summoned_by().is_none()
                }),
                friendly_driver: fields
                    .and_then(|f| f.unit_charmed_by())
                    .and_then(|g| index.0.get(&g))
                    .and_then(|&e| units.get(e).ok().zip(passengers.get(e).ok()))
                    .is_some_and(|(driver, seat)| {
                        seat.vehicle == guid.0
                            && (driver.5 .0
                                || crate::target::ring::cooperates_with_player(
                                    factions.as_deref(),
                                    &reputations,
                                    &*group,
                                    driver.4,
                                    own_store,
                                    driver.1.kind == EntityKind::Player,
                                ))
                    }),
            };
            name_shown(*name_cfg, &subject)
        };
        if !show {
            continue;
        }
        // Whose lines these are: the unit's own, or its aura-279 caster's when that is in view.
        let effects = effect_auras(spells.as_deref());
        let casters: &[u64] = match auras.get(entity) {
            Ok(a) => cached_casters(&mut image_cache, entity, a, spells.is_some(), effects),
            Err(_) => &[],
        };
        let own_first = casters.first().copied();
        let line = casters.iter().find_map(|caster| {
            index
                .0
                .get(caster)
                .and_then(|&e| units.get(e).ok())
                .filter(|u| matches!(u.1.kind, EntityKind::Player | EntityKind::Unit))
        });
        let follow = name_follow(own_first, line.map(|u| u.0), |unit| {
            let a = auras.get(unit).ok()?;
            image_cache.1.insert(unit);
            cached_casters(&mut image_cache, unit, a, spells.is_some(), effects)
                .first()
                .copied()
        });
        let (line_guid, line_net, line_store, line_self) = line
            .map_or((guid.0, net, store, is_self), |u| {
                (u.2 .0, u.1, u.4, u.5 .0)
            });
        let held = |g: u64| {
            index
                .0
                .get(&g)
                .and_then(|&e| units.get(e).ok())
                .and_then(|u| u.4)
        };
        let Some((name, foreign)) = plate_name(
            line_guid,
            line_store,
            line_self,
            line_net.kind == EntityKind::Player,
            follow,
            held,
            &names,
            anchor_q.7.as_deref(),
            &net_commands,
        ) else {
            continue;
        };
        // The player flag prefixes (a1-a3 and Dev), glued onto the name with no space.
        let flags = if line_net.kind == EntityKind::Player {
            line_store.map_or(0, |s| s.0.player_flags())
        } else {
            0
        };
        // The AFK slot alone emits `<AFK>` for the active player while the mirror is set, whatever
        // the bit. Folded into `flags`, so the cache compare and [`name_line`] read the same bit.
        let flags = if line_self && mirror.is_afk() {
            flags | 0x2
        } else {
            flags
        };
        // The one `"\n<%s>"` slot: a6 subtitle for an NPC, a5 guild for a player (CVar-gated).
        let bracketed = match line_net.kind {
            EntityKind::Unit => unit_subname(&names, line_guid, line_store),
            EntityKind::Player if name_cfg.has(name_bit::PLAYER_GUILD) => line_store
                .and_then(|s| crate::windows::guild::unit_guild_name(&s.0, &guilds, &net_commands)),
            _ => None,
        };
        // A unit's owner line under the subname (`0x72d8af`).
        let held_auras = |g: u64| index.0.get(&g).and_then(|&e| auras.get(e).ok());
        let owner = match (line_net.kind, line_store) {
            (EntityKind::Unit, Some(line_fields)) => unit_owner_line(
                line_fields,
                held,
                held_auras,
                spells.as_deref(),
                summons.as_deref(),
                &names,
                anchor_q.7.as_deref(),
                Some(&net_commands),
            ),
            _ => None,
        };
        // The highlight colour (`0x718ac0`), the ring's own: the combat flash first, while we
        // melee this unit, then the resolver. A unit whose fields have not streamed reads neutral.
        let color = if flash.unit == Some(entity) {
            NamePaint::Flash
        } else {
            NamePaint::Variant(store.map_or(RingVariant::Neutral, |s| {
                highlight_variant(
                    s,
                    factions.as_deref(),
                    &reputations,
                    &group,
                    anchor_q.5.colour_store(),
                    in_arena,
                    anchor_q.5.player_store(),
                    |g| social.is_friend(g),
                    held,
                )
            }))
        };

        seen.insert(entity);
        let key = title_key(&name_cfg, &name_strings.held, line_net, line_store);
        match plates.live.get(&entity) {
            // The steady frame compares the inputs in place, allocating nothing; a rebuild from
            // these inputs is the stack `LiveName` holds.
            Some(live)
                if live.paint == color
                    && live.flags == flags
                    && live.key == key
                    && live.name.matches(name)
                    && live.bracketed.as_deref() == bracketed
                    && live.tail.matches(owner, foreign) => {}
            stale => {
                if let Some(live) = stale {
                    if let Ok(mut e) = commands.get_entity(live.plate) {
                        e.despawn();
                    }
                }
                let global = |key: &str| name_strings.global(key);
                // Never `Own(None)`: [`plate_name`] gives no block for it.
                let text = name.text(String::new, || name_strings.unknown_object());
                let mut lines = vec![name_line(flags, key, &name_strings.held, &global, &text)];
                if let Some(bracketed) = bracketed {
                    lines.push(format!("<{bracketed}>"));
                }
                push_tail(&mut lines, owner, foreign, &global, &|| {
                    name_strings.unknown_object()
                });
                // The language pass over the whole block (`0x7e57ca`).
                let block = lines.join("\n");
                if let std::borrow::Cow::Owned(done) = benilla_ui::language::process(&block) {
                    lines = done.split('\n').map(str::to_owned).collect();
                }
                debug!("nameplates: rebuild {entity} -> {lines:?} ({color:?})");
                let mesh = plates
                    .meshes
                    .entry(lines.clone())
                    .or_insert_with(|| meshes.add(build_name_mesh(atlas, &lines)))
                    .clone();
                let material = plates.materials[&color].clone();
                // The spawn-frame seat: placement can miss a plate whose unit despawns later
                // this Update, and a plate must never render at the origin.
                let anchor = overhead_anchor(
                    entity,
                    tf,
                    &anchor_q.0,
                    &anchor_q.1,
                    &anchor_q.2,
                    &anchor_q.3,
                    &anchor_q.4,
                );
                let scale = height_scale(anchor.y - tf.translation.y);
                let place = Transform {
                    translation: anchor,
                    rotation: facing,
                    scale: Vec3::splat(scale),
                };
                // The plate draws in this paint's world render (`0x4f8ea0` at `0x4fb03d`), where it
                // is spawned.
                let plate = commands
                    .spawn((Mesh3d(mesh), MeshMaterial3d(material), place, NamePlate))
                    .id();
                plates.live.insert(
                    entity,
                    LiveName {
                        plate,
                        lines,
                        paint: color,
                        flags,
                        name: LineName::of(name),
                        bracketed: bracketed.map(str::to_owned),
                        key,
                        tail: TailKey::of(owner, foreign),
                    },
                );
            }
        }
    }
    let ImageCasters(walks, kept) = &mut *image_cache;
    walks.retain(|unit, _| seen.contains(unit) || kept.contains(unit));
    // Plates whose unit despawned or gated off this frame.
    plates.live.retain(|unit, live| {
        if seen.contains(unit) {
            true
        } else {
            debug!("nameplates: drop {unit} {:?}", live.lines);
            if let Ok(mut e) = commands.get_entity(live.plate) {
                e.despawn();
            }
            false
        }
    });
}

/// The names' seat in the paint's engine half, which the overhead marks follow.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct NameSeat;

/// A billboard's pose write, proven off the views and lights whose `GlobalTransform` Bevy's frusta,
/// cascades and light gizmos read in the same step.
pub(crate) type NotViewOrLight = (
    Without<bevy::camera::Projection>,
    Without<PointLight>,
    Without<SpotLight>,
    Without<DirectionalLight>,
);

/// Seat every live plate from this frame's pose, so a moving name does not trail;
/// plates are roots, so writing `GlobalTransform` directly is exact.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn place_nameplates(
    plates: Res<Nameplates>,
    camera: Query<&Transform, (With<WorldCamera>, Without<NamePlate>)>,
    units: Query<&Transform, (Without<NamePlate>, Without<WorldCamera>)>,
    mut plate_tfs: Query<(&mut Transform, &mut GlobalTransform), (With<NamePlate>, NotViewOrLight)>,
    anchor_q: (
        Query<&BoneAttach>,
        Query<&benilla_world::rig_anim::RigPose>,
        Query<&OverheadFallback>,
        Query<&GlobalTransform, Without<NamePlate>>, // disjoint from the plate global write
        Query<(), With<crate::units::entities::mount::MountChild>>,
    ),
    trace: (
        Res<NameAnchorTrace>,
        Res<Time>,
        Query<(), With<benilla_session::net::SelfPlayer>>,
    ),
    // unit → the slow mean of (anchor - root) while mounted, the rock-damping state.
    mut rock: Local<bevy::ecs::entity::EntityHashMap<Vec3>>,
) {
    let Ok(cam_tf) = camera.single() else {
        return;
    };
    let facing = cam_tf.rotation;
    let blend = 1.0 - (-ROCK_MEAN_RATE * trace.1.delta_secs()).exp();
    for (&unit, live) in plates.live.iter() {
        let (Ok(tf), Ok((mut ptf, mut pglobal))) = (units.get(unit), plate_tfs.get_mut(live.plate))
        else {
            continue; // spawned this frame and not yet flushed, or the unit is despawning
        };
        let raw = overhead_anchor(
            unit,
            tf,
            &anchor_q.0,
            &anchor_q.1,
            &anchor_q.2,
            &anchor_q.3,
            &anchor_q.4,
        );
        // Mounted: mean + ROCK_KEEP * residual, root-relative so the plate never lags.
        let anchor = if anchor_q.4.contains(unit) {
            let off = raw - tf.translation;
            let mean = rock.entry(unit).or_insert(off);
            if (off - *mean).length_squared() > ROCK_SNAP * ROCK_SNAP {
                *mean = off;
            } else {
                *mean += (off - *mean) * blend;
            }
            tf.translation + *mean + (off - *mean) * ROCK_KEEP
        } else {
            raw
        };
        if trace.0 .0 && trace.2.contains(unit) {
            // Root, seated (damped) anchor and camera per frame; `raw` is the undamped joint read.
            let (r, a, c) = (tf.translation, anchor, cam_tf.translation);
            info!(
                "NAME_TRACE t={:.4} root=({:.4},{:.4},{:.4}) anchor=({:.4},{:.4},{:.4}) cam=({:.3},{:.3},{:.3}) raw=({:.4},{:.4},{:.4})",
                trace.1.elapsed_secs(), r.x, r.y, r.z, a.x, a.y, a.z, c.x, c.y, c.z, raw.x, raw.y, raw.z
            );
        }
        let scale = height_scale(anchor.y - tf.translation.y);
        let place = Transform {
            translation: anchor,
            rotation: facing,
            scale: Vec3::splat(scale),
        };
        // Write only on a bit-level change, so a parked plate is not marked changed every frame.
        {
            let t = ptf.bypass_change_detection();
            if *t != place {
                *t = place;
                ptf.set_changed();
                *pglobal = GlobalTransform::from(place);
            }
        }
    }
    // Dismounted or despawned units drop their damping state (a re-mount starts fresh).
    rock.retain(|e, _| anchor_q.4.contains(*e));
}

/// Registers the plate driver (Update) and the per-frame placer (PostUpdate, after the animate,
/// before visibility culling).
pub(crate) struct NameplatesPlugin;

/// `WOW_PROBE_NAME_TRACE=1`: per-frame `NAME_TRACE` lines for the self player's plate seat.
#[derive(Resource)]
struct NameAnchorTrace(bool);

/// The rows' change callback (`0x7e60e0`): a `UnitName*` row sets or clears its bit.
pub(crate) fn on_cvar(ev: On<crate::host::cvars::CvarChanged>, mut names: ResMut<NameConfig>) {
    let key = ev.key();
    let Some(&(_, bit)) = NAME_CVARS.iter().find(|(name, _)| *name == key.as_str()) else {
        return;
    };
    let mask = if ev.flag() {
        names.0 | bit
    } else {
        names.0 & !bit
    };
    names.set_if_neq(NameConfig(mask));
}

impl Plugin for NameplatesPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        app.insert_resource(NameAnchorTrace(
            std::env::var_os("WOW_PROBE_NAME_TRACE").is_some(),
        ))
        .init_resource::<Nameplates>()
        .init_resource::<NameConfig>()
        .init_resource::<PvpNameStrings>()
        // After targeting, V-key plates and chat bubbles: the gate reads their verdicts, in the
        // render's nameplates (`0x4f8ea0`).
        .add_systems(
            PostUpdate,
            drive_nameplates
                .in_set(crate::game_loop::RenderStep::UiRender)
                .after(crate::units::vplates::VPlateSet)
                .after(crate::units::chat_bubble::BubbleSet)
                // The world frame's strata render ahead of the panels' model frames (`0x495461`).
                .before(crate::ui_host::portrait::ModelFrames),
        )
        .add_systems(
            Update,
            // A cache drop, no 12340 counterpart, on the map change the poll's packet names.
            evict_name_meshes
                .after(benilla_world::schedule::WorldWork::Net)
                .in_set(crate::game_loop::NetStep::Handlers),
        )
        .add_systems(
            PostUpdate,
            // The names' world text update (`0x7e6480` at `0x4fb036`), ahead of the world render
            // (`0x4f8ea0` at `0x4fb03d`).
            place_nameplates
                .in_set(NameSeat)
                .in_set(crate::game_loop::RenderStep::World)
                .after(bevy::transform::TransformSystems::Propagate)
                .before(benilla_world::schedule::WorldStage::Present)
                .before(benilla_world::schedule::WorldWork::Render)
                .before(benilla_world::scene_draw::ViewFill),
        );
    }
}

/// Empty the UV-bearing caches when the glyph sheet resets, despawning the live plates too (they
/// hold the old `Mesh3d`); the materials survive. The first build only seeds.
fn drop_stale_glyph_caches(plates: &mut Nameplates, generation: u64, commands: &mut Commands) {
    if plates.baked_from == Some(generation) {
        return;
    }
    if plates.baked_from.is_some() {
        debug!(
            "nameplates: glyph sheet reset (generation {generation}) — dropping {} meshes and {} \
             live plates",
            plates.meshes.len(),
            plates.live.len(),
        );
        for live in plates.live.values() {
            if let Ok(mut e) = commands.get_entity(live.plate) {
                e.despawn();
            }
        }
        plates.live.clear();
        plates.meshes.clear();
    }
    plates.baked_from = Some(generation);
}

/// Drop the line-stack mesh dedup on a cross-map transition: the old map's names never return.
fn evict_name_meshes(
    mut changes: MessageReader<benilla_world::world_map::MapChange>,
    mut plates: ResMut<Nameplates>,
) {
    if changes.is_empty() {
        return;
    }
    changes.clear();
    plates.meshes.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plate spawns out of the shadow maps (#919): world text is no caster of the reference's.
    #[test]
    fn a_plate_casts_no_shadow() {
        let mut world = World::new();
        let plate = world.spawn(NamePlate).id();
        assert!(world.get::<bevy::light::NotShadowCaster>(plate).is_some());
    }

    /// `>` not `>=` at the knee and `0.075*d` beyond: the jump at the knee is the reference's.
    #[test]
    fn height_scale_matches_the_byte_law() {
        assert_eq!(height_scale(1.8), 0.2, "human: the floor");
        assert_eq!(height_scale(4.0), 0.2, "knee is > not >=");
        let big = height_scale(8.0);
        assert!((big - 0.6).abs() < 1e-6, "8/4 · 1.5 · 0.2 = 0.6, got {big}");
        assert!(height_scale(4.1) > 0.2, "past the knee: the jump is real");
    }

    /// The stock tags, as a VM defining `GlobalStrings.lua`'s three answers them.
    fn tag_strings() -> HashMap<String, String> {
        set_of(&[
            ("CHAT_FLAG_AFK", "<AFK>"),
            ("CHAT_FLAG_DND", "<DND>"),
            ("CHAT_FLAG_GM", "<GM>"),
        ])
    }

    /// Bare concatenation in slot order AFK, DND, GM, Dev; other bits ignored.
    #[test]
    fn flag_prefix_matches_the_slot_law() {
        let s = tag_strings();
        assert_eq!(flag_prefix(0, &lookup(&s)), "");
        assert_eq!(flag_prefix(0x8, &lookup(&s)), "<GM>");
        assert_eq!(flag_prefix(0x2, &lookup(&s)), "<AFK>");
        assert_eq!(flag_prefix(0x4, &lookup(&s)), "<DND>");
        assert_eq!(
            flag_prefix(0x8 | 0x2, &lookup(&s)),
            "<AFK><GM>",
            "slot order, a1 first"
        );
        assert_eq!(
            flag_prefix(0x2 | 0x4 | 0x8, &lookup(&s)),
            "<AFK><DND><GM>",
            "all three stack — the client enforces no exclusivity"
        );
        assert_eq!(
            flag_prefix(0x10 | 0x20 | 0x1, &lookup(&s)),
            "",
            "ghost/resting/leader don't decorate"
        );
    }

    /// `0x8000` writes the literal `<Dev>` last and silences the GM slot (`0x6dc996`).
    #[test]
    fn the_developer_bit_writes_dev_and_clears_gm() {
        let s = tag_strings();
        assert_eq!(flag_prefix(0x8000, &lookup(&s)), "<Dev>");
        assert_eq!(flag_prefix(0x8000 | 0x8, &lookup(&s)), "<Dev>");
        assert_eq!(flag_prefix(0x8000 | 0x8 | 0x2, &lookup(&s)), "<AFK><Dev>");
    }

    /// The tags are the VM's globals: a localized one is read as is, an undefined one is no tag.
    #[test]
    fn the_tags_read_the_vms_strings() {
        let s = set_of(&[("CHAT_FLAG_AFK", "<ABS>"), ("CHAT_FLAG_DND", "")]);
        assert_eq!(flag_prefix(0x2 | 0x4 | 0x8, &lookup(&s)), "<ABS>");
    }

    /// The install's Mirror Image images carry 58836, whose effect applies aura 279, so the
    /// line-source walk has a live subject.
    #[test]
    fn the_installs_image_spell_applies_aura_279() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
        let images = catalog.get(58836).expect("spell 58836");
        assert!(images.effect_apply_aura.contains(&AURA_INITIALIZE_IMAGES));
    }

    /// The first aura holding an applied effect that applies aura 279 names its caster, in slot
    /// order; an unapplied effect bit or another aura does not.
    #[test]
    fn image_casters_walk_the_applied_279_effects_in_slot_order() {
        use crate::units::unit_auras::UnitAuras;
        const IMAGES: u32 = 100;
        const OTHER: u32 = 200;
        const FIRST: u32 = 101;
        let effects = |id: u32| match id {
            IMAGES => Some([0, AURA_INITIALIZE_IMAGES, 0]),
            FIRST => Some([AURA_INITIALIZE_IMAGES, 0, 0]),
            OTHER => Some([AURA_INITIALIZE_IMAGES - 1, 0, 0]),
            _ => None,
        };
        // Effect 1 is bit 0x2: flags 0x1 applies only effect 0, which is not 279.
        let unapplied = UnitAuras::of(7, &[(0, IMAGES, 0x1)]);
        assert!(image_casters(&unapplied, effects).is_empty());
        let other = UnitAuras::of(7, &[(0, OTHER, 0x1)]);
        assert!(image_casters(&other, effects).is_empty());
        assert_eq!(
            image_casters(&UnitAuras::of(9, &[(4, IMAGES, 0x2)]), effects),
            vec![9]
        );
        // Flags 1 apply effect 0, where `FIRST` applies 279: slot 2 walks before slot 5.
        let ordered =
            UnitAuras::of_casters(&[(5, FIRST, 0x50), (2, FIRST, 0x20), (3, OTHER, 0x30)]);
        assert_eq!(image_casters(&ordered, effects), vec![0x20, 0x50]);
        let unknown_spell = UnitAuras::of(9, &[(0, 300, 0x7)]);
        assert!(image_casters(&unknown_spell, effects).is_empty());
    }

    /// `0x72a000`: follow on names an image-aura holder by its caster (in view or out of view);
    /// follow off names the unit itself.
    #[test]
    fn resolve_unit_name_follows_aura_279_when_asked() {
        use crate::units::names::NameCache;
        use crate::units::unit_auras::UnitAuras;
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{NetCommands, ObjectStore};

        const IMAGE: u64 = 0x10;
        const CASTER_IN_VIEW: u64 = 0x20;
        const CASTER_AWAY: u64 = 0x30;
        const MIRROR_SPELL: u32 = 58836;

        let mut names = NameCache::default();
        names.insert_player(IMAGE, "Mirror Image".into(), None);
        names.insert_player(CASTER_IN_VIEW, "Jaina".into(), None);
        names.insert_player(CASTER_AWAY, "Khadgar".into(), None);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);

        let unit_fields = ObjectStore(ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, 0x19)]));
        let auras_in_view = UnitAuras::of(CASTER_IN_VIEW, &[(0, MIRROR_SPELL, 0x1)]);
        let auras_away = UnitAuras::of(CASTER_AWAY, &[(0, MIRROR_SPELL, 0x1)]);
        let effects = |id: u32| (id == MIRROR_SPELL).then_some([AURA_INITIALIZE_IMAGES, 0, 0]);

        let store_in_view = |g: u64| matches!(g, IMAGE | CASTER_IN_VIEW).then_some(&unit_fields);
        let aura_in_view = |g: u64| (g == IMAGE).then_some(&auras_in_view);
        assert_eq!(
            resolve_unit_name(
                IMAGE,
                true,
                store_in_view,
                aura_in_view,
                effects,
                &names,
                None,
                &net
            ),
            UnitName::Own(Some("Jaina")),
            "follow on with caster in view"
        );
        assert_eq!(
            resolve_unit_name(
                IMAGE,
                false,
                store_in_view,
                aura_in_view,
                effects,
                &names,
                None,
                &net
            ),
            UnitName::Own(Some("Mirror Image")),
            "follow off keeps own name"
        );
        let aura_away = |g: u64| (g == IMAGE).then_some(&auras_away);
        assert_eq!(
            resolve_unit_name(
                IMAGE,
                true,
                store_in_view,
                aura_away,
                effects,
                &names,
                None,
                &net
            ),
            UnitName::ByGuid(OwnerName {
                name: Some("Khadgar"),
                realm: None,
            }),
            "follow on with caster out of view resolves by guid"
        );
    }

    /// `0x72a000` names an image whose caster is no unit in view by guid (`0x72a189`-`0x72a18a` ->
    /// `0x74d750`): a player's cached name joined `"%s-%s"` with its realm (`0x74d7b1` ->
    /// `0x4fd220`), a creature's record by the guid's entry (`0x74d8d6`), a pet's by its pet
    /// number (`0x74d844`), a gameobject's off its cache (`0x74d87e`); an empty or missing name
    /// reads the by-guid name's own text (`0x74d8e6`-`0x74d90b`), never the unit name's
    /// (`0x72a24d`-`0x72a267`). A caster in view keeps its bare name (`0x72a16c`, realm unasked).
    #[test]
    fn an_out_of_view_image_caster_is_named_by_guid() {
        use crate::units::names::{CreatureRecord, NameCache};
        use crate::units::unit_auras::UnitAuras;
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        use benilla_protocol::{guid, ObjectFields};
        use benilla_session::net::{NetCommands, ObjectStore};

        const IMAGE: u64 = 0x10;
        const MAGE: u64 = 0x20;
        const UNASKED: u64 = 0x21;
        const SPELL: u32 = 58836;
        const NAMED_ENTRY: u32 = 31216;
        const EMPTY_ENTRY: u32 = 31217;
        const GO_ENTRY: u32 = 180_001;
        const PET_NUMBER: u32 = 7;
        let creature =
            |entry: u32| (u64::from(guid::HIGH_UNIT) << 48) | (u64::from(entry) << 24) | 1;
        let pet = (u64::from(guid::HIGH_PET) << 48) | (u64::from(PET_NUMBER) << 24) | 2;
        let go = (u64::from(guid::HIGH_GAMEOBJECT) << 48) | (u64::from(GO_ENTRY) << 24) | 3;

        let mut names = NameCache::default();
        names.insert_player(IMAGE, "Mirror Image".into(), None);
        names.insert_player(MAGE, "Khadgar".into(), None);
        names.set_player_realm(MAGE, "Dalaran".into());
        let record = |name: &str| CreatureRecord {
            name: name.into(),
            ..Default::default()
        };
        names.insert_creature(NAMED_ENTRY, Some(record("Archmage")));
        names.insert_creature(EMPTY_ENTRY, Some(record("")));
        names.insert_pet(PET_NUMBER, "Rex".into());
        let mut gos = crate::game_world::go_templates::GameObjectTemplates::default();
        gos.insert(GO_ENTRY, 0, 0, "Ritual Brazier".into(), &[0; 24]);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);

        let unit_fields = ObjectStore(ObjectFields::from_pairs(&[(FIELD_OBJECT_TYPE, 0x19)]));
        let effects = |id: u32| (id == SPELL).then_some([AURA_INITIALIZE_IMAGES, 0, 0]);
        let text_of = |caster: u64, mage_in_view: bool| {
            let auras = UnitAuras::of(caster, &[(0, SPELL, 0x1)]);
            resolve_unit_name(
                IMAGE,
                true,
                |g| (g == IMAGE || (mage_in_view && g == MAGE)).then_some(&unit_fields),
                |g| (g == IMAGE).then_some(&auras),
                effects,
                &names,
                Some(&gos),
                &net,
            )
            .text(|| "BEING".to_owned(), || "OBJECT".to_owned())
        };
        assert_eq!(
            text_of(MAGE, false),
            "Khadgar-Dalaran",
            "a player with its realm"
        );
        assert_eq!(
            text_of(MAGE, true),
            "Khadgar",
            "in view: the unit name, no realm"
        );
        assert_eq!(text_of(UNASKED, false), "OBJECT", "an uncached player");
        assert_eq!(text_of(creature(NAMED_ENTRY), false), "Archmage");
        assert_eq!(
            text_of(creature(EMPTY_ENTRY), false),
            "OBJECT",
            "an empty name is none"
        );
        assert_eq!(text_of(pet, false), "Rex");
        assert_eq!(text_of(go, false), "Ritual Brazier");
        assert_eq!(
            resolve_unit_name(
                UNASKED,
                true,
                |_| None,
                |_| None,
                effects,
                &names,
                None,
                &net
            )
            .text(|| "BEING".to_owned(), || "OBJECT".to_owned()),
            "BEING",
            "a unit's own missing name keeps the unit name's text"
        );
    }

    /// The owner line (`0x74d750`) of a creature owner under an image aura (`0x74d8b1` ->
    /// `0x72a000`) whose caster is out of view takes the caster's by-guid name whole: a player's
    /// joined with its realm (`0x72a18a` -> `0x74d750`).
    #[test]
    fn an_owner_lines_out_of_view_image_caster_keeps_its_realm() {
        use crate::units::unit_auras::UnitAuras;
        use benilla_protocol::field::{FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE};
        const CASTER: u64 = 0x42;
        const OWNER: u64 = 0xF130_0001_0000_0007;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut names = NameCache::default();
        names.insert_player(CASTER, "Jaina".into(), None);
        names.set_player_realm(CASTER, "Stormrage".into());
        let owner_store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x09),
            (FIELD_OBJECT_ENTRY, 1),
        ]));
        let auras = UnitAuras::of(CASTER, &[(0, 55342, 0x1)]);
        let who = OwnerName::resolve(
            OWNER,
            |g| (g == OWNER).then_some(&owner_store),
            |g| (g == OWNER).then_some(&auras),
            |id| (id == 55342).then_some([AURA_INITIALIZE_IMAGES, 0, 0]),
            &names,
            None,
            &net,
        );
        assert_eq!(who.text(|| "OBJECT".to_owned()), "Jaina-Stormrage");
    }

    /// The overhead block names its line unit with follow on (`0x72a290` -> `0x72a000(0, 1)`,
    /// `0x72a44e`): an image whose casters are all out of view keeps its own lines but reads its
    /// first caster's by-guid name, realm joined (`0x72a18a` -> `0x74d750`), the by-guid name's
    /// own text for none (`0x74d8ef`). A player's realm tag follows too (`0x72d7c4`): a caster in
    /// view hands back its realm (`0x72a16c`), one named by guid none.
    #[test]
    fn the_overhead_name_follows_an_out_of_view_image_caster() {
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        const IMAGE: u64 = 0xF130_0079_F000_0010;
        const MAGE: u64 = 0x20;
        const PLAYER: u64 = 0x30;
        const UNASKED: u64 = 0x21;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut names = NameCache::default();
        names.insert_creature(
            0x79F0,
            Some(crate::units::names::CreatureRecord {
                name: "Mirror Image".into(),
                ..Default::default()
            }),
        );
        names.insert_player(MAGE, "Khadgar".into(), None);
        names.set_player_realm(MAGE, "Dalaran".into());
        names.insert_player(PLAYER, "Jaina".into(), None);
        names.set_player_realm(PLAYER, "Far".into());
        let unit_store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x09),
            (benilla_protocol::field::FIELD_OBJECT_ENTRY, 0x79F0),
        ]));
        let player_store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            FIELD_OBJECT_TYPE,
            0x19,
        )]));
        let text = |(name, foreign): (UnitName, bool)| {
            (name.text(|| "BEING".into(), || "OBJECT".into()), foreign)
        };
        let name_of = |guid: u64,
                       store: Option<&ObjectStore>,
                       is_player: bool,
                       follow: Option<u64>,
                       mage_in_view: bool| {
            plate_name(
                guid,
                store,
                false,
                is_player,
                follow,
                |g| (mage_in_view && g == MAGE).then_some(&player_store),
                &names,
                None,
                &net,
            )
            .map(text)
        };
        assert_eq!(
            name_of(IMAGE, Some(&unit_store), false, None, false),
            Some(("Mirror Image".into(), false)),
            "no image aura: its own name"
        );
        assert_eq!(
            name_of(IMAGE, Some(&unit_store), false, Some(MAGE), false),
            Some(("Khadgar-Dalaran".into(), false)),
            "caster out of view: by guid, realm joined"
        );
        assert_eq!(
            name_of(IMAGE, Some(&unit_store), false, Some(UNASKED), false),
            Some(("OBJECT".into(), false)),
            "an uncached caster: the by-guid name's text"
        );
        assert_eq!(
            name_of(PLAYER, Some(&player_store), true, Some(MAGE), true),
            Some(("Khadgar".into(), true)),
            "a player's caster in view: its name and its realm's tag"
        );
        assert_eq!(
            name_of(PLAYER, Some(&player_store), true, Some(MAGE), false),
            Some(("Khadgar-Dalaran".into(), false)),
            "a player's caster by guid: no tag, not even its own realm's"
        );
        assert_eq!(
            name_of(PLAYER, Some(&player_store), true, None, false),
            Some(("Jaina".into(), true)),
            "no image aura: the player's own realm tags"
        );
        assert_eq!(
            name_of(UNASKED, Some(&player_store), true, None, false),
            None,
            "an own name not cached: no block yet"
        );
    }

    /// The name follows the unit's own first caster while it is its own line unit (no caster in
    /// view), else the caster line unit's own first (`0x72d827` -> `0x72a290` with follow on).
    #[test]
    fn the_name_follows_the_line_units_own_first_caster() {
        let caster_line = Entity::from_raw_u32(9).unwrap();
        assert_eq!(name_follow(Some(0x20), None, |_| Some(0x30)), Some(0x20));
        assert_eq!(name_follow(None, None, |_| Some(0x30)), None);
        assert_eq!(
            name_follow(Some(0x20), Some(caster_line), |u| (u == caster_line)
                .then_some(0x30)),
            Some(0x30)
        );
        assert_eq!(name_follow(Some(0x20), Some(caster_line), |_| None), None);
    }

    /// A live plate's name compares in place against this frame's: a by-guid name by its name and
    /// realm, so a realm that lands rebuilds the line.
    #[test]
    fn a_live_plate_name_compares_by_guid_names_by_name_and_realm() {
        let by_guid = |name, realm| UnitName::ByGuid(OwnerName { name, realm });
        let live = LineName::of(by_guid(Some("Khadgar"), None));
        assert!(live.matches(by_guid(Some("Khadgar"), None)));
        assert!(!live.matches(by_guid(Some("Khadgar"), Some("Dalaran"))));
        assert!(!live.matches(UnitName::Own(Some("Khadgar"))));
        let own = LineName::of(UnitName::Own(Some("Mirror Image")));
        assert!(own.matches(UnitName::Own(Some("Mirror Image"))));
        assert!(!own.matches(by_guid(Some("Mirror Image"), None)));
    }

    /// The unit name's walk (`0x72a087`-`0x72a0cc`): the first aura in slot order with an applied
    /// aura-279 effect names its caster; an unapplied effect bit, another aura or a spell with no
    /// record does not, and a spell with no record walks on.
    #[test]
    fn the_unit_names_caster_is_the_first_applied_279_in_slot_order() {
        use crate::units::unit_auras::UnitAuras;
        let effects = |id: u32| match id {
            100 => Some([0, AURA_INITIALIZE_IMAGES, 0]),
            101 => Some([AURA_INITIALIZE_IMAGES, 0, 0]),
            200 => Some([AURA_INITIALIZE_IMAGES - 1, 0, 0]),
            _ => None,
        };
        assert_eq!(
            first_image_caster(&UnitAuras::of(7, &[(0, 100, 0x1)]), effects),
            None
        );
        assert_eq!(
            first_image_caster(&UnitAuras::of(7, &[(0, 200, 0x1)]), effects),
            None
        );
        assert_eq!(
            first_image_caster(&UnitAuras::of(9, &[(4, 100, 0x2)]), effects),
            Some(9)
        );
        let ordered = UnitAuras::of_casters(&[(5, 101, 0x50), (2, 101, 0x20), (1, 300, 0x10)]);
        assert_eq!(first_image_caster(&ordered, effects), Some(0x20));
    }

    /// The unit name off the world looks each unit up by guid (`0x4d4db0`, mask `0x08`): with
    /// follow on (`0x72a00d`) an image in view is named as its applied aura-279 caster in view
    /// (`0x72a16c`, follow off there: no realm), with follow off by its own name; an unnamed
    /// unit reads the unit name's text (`0x72a267`).
    #[test]
    fn the_world_unit_name_follows_an_image_to_its_caster_by_guid() {
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        const IMAGE_SPELL: u32 = 58836;
        const IMAGE: u64 = 0x32;
        const MAGE: u64 = 0x34;
        const NAMELESS: u64 = 0x35;
        let mut world = World::new();
        world.init_resource::<benilla_session::net::GuidIndex>();
        let mut names = crate::units::names::NameCache::default();
        names.insert_player(MAGE, "Khadgar".into(), None);
        names.set_player_realm(MAGE, "Dalaran".into());
        names.insert_player(IMAGE, "Image".into(), None);
        world.insert_resource(names);
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(benilla_session::net::NetCommands(tx));
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    IMAGE_SPELL,
                    benilla_formats::SpellDisplay {
                        effect_apply_aura: [AURA_INITIALIZE_IMAGES, 0, 0],
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let player = || {
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                FIELD_OBJECT_TYPE,
                0x19,
            )]))
        };
        let mage = world.spawn(player()).id();
        let image = world
            .spawn((
                player(),
                crate::units::unit_auras::UnitAuras::of(MAGE, &[(0, IMAGE_SPELL, 0x1)]),
            ))
            .id();
        let nameless = world.spawn(player()).id();
        {
            let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
            index.0.insert(MAGE, mage);
            index.0.insert(IMAGE, image);
            index.0.insert(NAMELESS, nameless);
        }
        let vm = benilla_ui::script::UiScript::new().expect("VM");
        vm.run("UNKNOWNOBJECT = ''").unwrap();
        assert_eq!(world_unit_text_in(&world, &vm, IMAGE, true), "Khadgar");
        assert_eq!(world_unit_text_in(&world, &vm, IMAGE, false), "Image");
        assert_eq!(world_unit_text_in(&world, &vm, MAGE, true), "Khadgar");
        assert_eq!(
            world_unit_text_in(&world, &vm, NAMELESS, true),
            "Unknown Being"
        );
        // The found-unit form names the same.
        assert_eq!(
            world_unit_text_of(&world, &vm, image, IMAGE, true),
            "Khadgar"
        );
    }

    /// The plate's caster cache walks a unit's auras again only when its aura packets or the
    /// spell table move, and [`first_image_caster`] reads the walk's first without collecting.
    #[test]
    fn the_caster_cache_rewalks_only_on_a_new_stamp() {
        use crate::units::unit_auras::UnitAuras;
        const IMAGES: u32 = 58836;
        let effects = |id: u32| (id == IMAGES).then_some([AURA_INITIALIZE_IMAGES, 0, 0]);
        let auras = UnitAuras::of(0x20, &[(0, IMAGES, 0x1)]);
        assert_eq!(first_image_caster(&auras, effects), Some(0x20));
        let mut cache = ImageCasters::default();
        let unit = Entity::from_raw_u32(7).unwrap();
        assert_eq!(
            cached_casters(&mut cache, unit, &auras, true, effects),
            [0x20]
        );
        // Same stamp: the held walk stands, whatever the rows say now.
        assert_eq!(
            cached_casters(&mut cache, unit, &auras, true, |_| None),
            [0x20]
        );
        // The spell table moved: walked again.
        assert!(cached_casters(&mut cache, unit, &auras, false, |_| None).is_empty());
    }

    /// The plate build's caster read (`0x72a087`-`0x72a0a9`) takes each spell row's three
    /// applied-aura types off the spell table: a row whose applied effect is aura 279 names its
    /// caster, an unapplied one or another aura does not, a spell with no row walks on, and with
    /// no spell table no plate follows.
    #[test]
    fn the_plates_caster_read_takes_the_spell_tables_applied_auras() {
        use crate::units::unit_auras::UnitAuras;
        const IMAGES: u32 = 58836;
        const IMAGES_IN_1: u32 = 58837;
        const OTHER: u32 = 100;
        const NO_ROW: u32 = 7;
        fn walk(
            auras: &UnitAuras,
            loaded: bool,
            effects: impl Fn(u32) -> Option<[u32; 3]>,
        ) -> Vec<u64> {
            let mut cache = ImageCasters::default();
            let unit = Entity::from_raw_u32(7).unwrap();
            cached_casters(&mut cache, unit, auras, loaded, effects).to_vec()
        }
        let display = |effect_apply_aura| benilla_formats::SpellDisplay {
            effect_apply_aura,
            ..Default::default()
        };
        let spells = crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [
                    (IMAGES, display([AURA_INITIALIZE_IMAGES, 0, 0])),
                    (IMAGES_IN_1, display([0, AURA_INITIALIZE_IMAGES, 0])),
                    (OTHER, display([AURA_INITIALIZE_IMAGES - 1, 0, 0])),
                ]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        };
        let effects = effect_auras(Some(&spells));
        assert_eq!(effects(IMAGES_IN_1), Some([0, AURA_INITIALIZE_IMAGES, 0]));
        assert_eq!(effects(OTHER), Some([AURA_INITIALIZE_IMAGES - 1, 0, 0]));
        assert_eq!(effects(NO_ROW), None);
        assert_eq!(effect_auras(None)(IMAGES), None);
        // Effect 0 applied (flags 1) on each: a spell with no row and another aura walk on.
        let applied =
            UnitAuras::of_casters(&[(0, NO_ROW, 0x10), (1, OTHER, 0x11), (2, IMAGES, 0x20)]);
        assert_eq!(walk(&applied, true, effects), [0x20]);
        // The 279 in effect 1 counts only with effect 1 applied (flag 0x2).
        assert!(walk(
            &UnitAuras::of(0x21, &[(0, IMAGES_IN_1, 0x1)]),
            true,
            effects
        )
        .is_empty());
        assert_eq!(
            walk(
                &UnitAuras::of(0x21, &[(0, IMAGES_IN_1, 0x2)]),
                true,
                effects
            ),
            [0x21]
        );
        // No spell table: no plate follows.
        assert!(walk(&applied, false, effect_auras(None)).is_empty());
    }

    /// The held side under VM `session`, with one row.
    fn strings_of(session: u64) -> PvpNameStrings {
        let mut strings = PvpNameStrings::default();
        strings.set_session(Some(session));
        strings.set_rows(vec![TitleRow {
            mask_id: 46,
            name: "%s the Explorer".into(),
            name1: "%s the Exploress".into(),
        }]);
        strings
    }

    /// A VM's globals as the build's lookup answers them.
    fn lookup(map: &HashMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
        |key| map.get(key).cloned()
    }

    fn set_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// A streamed unit's kind and descriptor.
    fn unit(kind: EntityKind, fields: &[(u16, u32)]) -> (NetEntity, ObjectStore) {
        use benilla_protocol::messages::ObjectFields;
        (
            NetEntity {
                kind,
                display_id: None,
                scale: 1.0,
            },
            ObjectStore(ObjectFields::from_pairs(fields)),
        )
    }

    /// `UNIT_FIELD_BYTES_0` (36): race human, class warrior, male.
    const HUMAN_MALE: (u16, u32) = (benilla_protocol::field::FIELD_UNIT_BYTES_0, 0x0101);
    /// `PLAYER_CHOSEN_TITLE`: mask 46.
    const EXPLORER: (u16, u32) = (benilla_protocol::field::FIELD_PLAYER_CHOSEN_TITLE, 46);

    /// The a4 inputs off the descriptor: the chosen title, the sex, the medal byte and the CVar; a
    /// creature has no a4 leg.
    #[test]
    fn title_key_reads_the_chosen_title_the_sex_and_the_cvar() {
        let cfg = NameConfig::default();
        let strings = strings_of(1);
        let (net, human) = unit(
            EntityKind::Player,
            &[
                HUMAN_MALE,
                EXPLORER,
                (benilla_protocol::field::FIELD_PLAYER_BYTES_3, 2 << 16),
            ],
        );
        let key = title_key(&cfg, &strings, &net, Some(&human)).unwrap();
        assert_eq!(
            (key.chosen, key.female, key.medal, key.on),
            (46, false, 2, true)
        );
        let (_, orc) = unit(
            EntityKind::Player,
            &[
                (benilla_protocol::field::FIELD_UNIT_BYTES_0, 0x010102),
                EXPLORER,
            ],
        );
        assert!(title_key(&cfg, &strings, &net, Some(&orc)).unwrap().female);
        let off = NameConfig(cfg.0 & !name_bit::PLAYER_PVP_TITLE);
        assert!(!title_key(&off, &strings, &net, Some(&human)).unwrap().on);
        let (creature, _) = unit(EntityKind::Unit, &[]);
        assert!(
            title_key(&cfg, &strings, &creature, Some(&human)).is_none(),
            "a creature has no a4"
        );
    }

    /// The composed main line, from the descriptor up: the reference glues the a1-a3 tags onto the
    /// a4 title slot with no separator; the CVar off, no title or a creature keep the plain name.
    #[test]
    fn the_name_line_glues_the_flag_tags_onto_the_titled_name() {
        let strings = strings_of(1);
        let globals = set_of(&[("PVP_MEDAL1", "Guardian"), ("CHAT_FLAG_AFK", "<AFK>")]);
        let global = lookup(&globals);
        let line = |cfg: &NameConfig, (net, store): &(NetEntity, ObjectStore), flags, name| {
            name_line(
                flags,
                title_key(cfg, &strings, net, Some(store)),
                &strings,
                &global,
                name,
            )
        };
        const AFK: u32 = 0x2;
        let cfg = NameConfig::default();
        let explorer = unit(EntityKind::Player, &[HUMAN_MALE, EXPLORER]);
        assert_eq!(line(&cfg, &explorer, AFK, "Bob"), "<AFK>Bob the Explorer");
        let off = NameConfig(cfg.0 & !name_bit::PLAYER_PVP_TITLE);
        assert_eq!(
            line(&off, &explorer, AFK, "Bob"),
            "<AFK>Bob",
            "the CVar off"
        );
        let plain = unit(EntityKind::Player, &[HUMAN_MALE]);
        assert_eq!(line(&cfg, &plain, 0, "Bob"), "Bob", "no title");
        let wolf = unit(EntityKind::Unit, &[HUMAN_MALE, EXPLORER]);
        assert_eq!(line(&cfg, &wolf, 0, "Young Wolf"), "Young Wolf");
        let female = unit(
            EntityKind::Player,
            &[
                (benilla_protocol::field::FIELD_UNIT_BYTES_0, 0x01_0101),
                EXPLORER,
                (benilla_protocol::field::FIELD_PLAYER_BYTES_3, 1 << 16),
            ],
        );
        assert_eq!(
            line(&cfg, &female, 0, "Alice"),
            "Alice the Exploress\nGuardian"
        );
    }

    /// The strings and rows move the key the plate cache compares only when they differ: the
    /// new VM moves it too, so the live lines rebuild reading its strings, and a renamed title
    /// reaches the line.
    #[test]
    fn a_changed_title_set_moves_the_key_and_reaches_the_line() {
        let (net, store) = unit(EntityKind::Player, &[HUMAN_MALE, EXPLORER]);
        let cfg = NameConfig::default();
        let built = |strings: &PvpNameStrings| {
            let key = title_key(&cfg, strings, &net, Some(&store));
            (key, name_line(0, key, strings, &|_: &str| None, "Bob"))
        };
        let mut strings = strings_of(1);
        let (boot_key, boot_line) = built(&strings);
        assert_eq!(boot_line, "Bob the Explorer");
        strings.set_session(Some(1));
        assert!(built(&strings).0 == boot_key, "the same VM");
        strings.set_session(Some(2));
        let boot_key = built(&strings).0;
        assert!(
            boot_key != title_key(&cfg, &strings_of(1), &net, Some(&store)),
            "a new VM"
        );
        strings.set_rows(vec![TitleRow {
            mask_id: 46,
            name: "%s der Entdecker".into(),
            name1: String::new(),
        }]);
        let (key, line) = built(&strings);
        assert_eq!(line, "Bob der Entdecker", "the new row reaches the line");
        assert!(
            key != boot_key,
            "the cached key moves, so the live plate rebuilds"
        );
    }

    /// A parked plate's second placement leaves both change ticks alone; a moved unit still writes.
    #[test]
    fn a_parked_plates_seat_takes_no_write() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Time>();
        world.insert_resource(NameAnchorTrace(false));
        world.spawn((Transform::default(), WorldCamera));
        let unit = world.spawn(Transform::from_xyz(3.0, -1.0, 5.0)).id();
        let plate = world
            .spawn((Transform::default(), GlobalTransform::default(), NamePlate))
            .id();
        let mut plates = Nameplates::default();
        plates.live.insert(
            unit,
            LiveName {
                plate,
                lines: vec!["Bob".to_string()],
                paint: NamePaint::Flash,
                flags: 0,
                name: LineName::Own("Bob".into()),
                bracketed: None,
                key: None,
                tail: TailKey::default(),
            },
        );
        world.insert_resource(plates);

        // First seat: the anchor fallback (no model) is the unit's own translation.
        world.run_system_once(place_nameplates).unwrap();
        assert_eq!(
            world.get::<Transform>(plate).unwrap().translation,
            Vec3::new(3.0, -1.0, 5.0),
        );

        // A parked frame: bit-identical seat, so neither transform's tick may move.
        world.clear_trackers();
        world.run_system_once(place_nameplates).unwrap();
        let e = world.entity(plate);
        assert!(
            !e.get_ref::<Transform>().unwrap().is_changed(),
            "an unchanged seat must not re-mark the plate's transform"
        );
        assert!(
            !e.get_ref::<GlobalTransform>().unwrap().is_changed(),
            "…nor its global"
        );

        // A real move still lands, and marks.
        world.get_mut::<Transform>(unit).unwrap().translation.x += 2.0;
        world.clear_trackers();
        world.run_system_once(place_nameplates).unwrap();
        let e = world.entity(plate);
        assert_eq!(
            e.get::<Transform>().unwrap().translation,
            Vec3::new(5.0, -1.0, 5.0)
        );
        assert!(e.get_ref::<Transform>().unwrap().is_changed());
        assert!(e.get_ref::<GlobalTransform>().unwrap().is_changed());
    }

    /// A populated cache, as a re-bake finds it: one live plate, its mesh, its material.
    fn primed(generation: Option<u64>, unit: Entity, plate: Entity) -> Nameplates {
        let lines = vec!["Young Wolf".to_string()];
        let mut plates = Nameplates {
            baked_from: generation,
            ..Default::default()
        };
        plates.meshes.insert(lines.clone(), Handle::default());
        plates.materials.insert(NamePaint::Flash, Handle::default());
        plates.live.insert(
            unit,
            LiveName {
                plate,
                lines,
                paint: NamePaint::Flash,
                flags: 0,
                name: LineName::Own("Young Wolf".into()),
                bracketed: None,
                key: None,
                tail: TailKey::default(),
            },
        );
        plates
    }

    /// The live plates hold the old `Mesh3d`, so a reset must despawn them, not only clear the map.
    #[test]
    fn a_sheet_reset_drops_the_meshes_and_the_live_plates_but_not_the_materials() {
        let mut world = World::new();
        let unit = world.spawn_empty().id();
        let plate = world.spawn_empty().id();
        let mut plates = primed(Some(7), unit, plate);

        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, &world);
            drop_stale_glyph_caches(&mut plates, 8, &mut commands);
        }
        queue.apply(&mut world);

        assert!(plates.meshes.is_empty(), "stale UVs must not survive");
        assert_eq!(
            plates.materials.len(),
            1,
            "the material binds a texture whose handle never moves — dropping it is pure churn"
        );
        assert!(plates.live.is_empty());
        assert!(
            world.get_entity(plate).is_err(),
            "a live plate holds the old mesh handle: clearing the map around it leaves the wrong \
             cells on screen"
        );
        assert_eq!(plates.baked_from, Some(8));
    }

    /// A reset on the first build would despawn the plates the frame they spawn.
    #[test]
    fn the_first_build_seeds_without_dropping_anything() {
        let mut world = World::new();
        let unit = world.spawn_empty().id();
        let plate = world.spawn_empty().id();
        let mut plates = primed(None, unit, plate);

        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, &world);
            drop_stale_glyph_caches(&mut plates, 0, &mut commands);
        }
        queue.apply(&mut world);

        assert_eq!(plates.meshes.len(), 1);
        assert_eq!(plates.live.len(), 1);
        assert!(world.get_entity(plate).is_ok());
        assert_eq!(plates.baked_from, Some(0));
    }

    #[test]
    fn an_unmoved_generation_is_a_no_op() {
        let mut world = World::new();
        let unit = world.spawn_empty().id();
        let plate = world.spawn_empty().id();
        let mut plates = primed(Some(3), unit, plate);

        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, &world);
            drop_stale_glyph_caches(&mut plates, 3, &mut commands);
        }
        queue.apply(&mut world);

        assert_eq!(plates.meshes.len(), 1);
        assert_eq!(plates.materials.len(), 1);
        assert_eq!(plates.live.len(), 1);
        assert!(world.get_entity(plate).is_ok());
    }

    /// The name gate's arms, each by its own bit: players by side and stealth, the
    /// player-owned totem, guardian and pet arms, critters, plain NPCs and the target rescue.
    #[test]
    fn each_unit_category_reads_its_own_name_bit() {
        use name_bit::*;
        let only = |bit: u32| NameConfig(bit);
        let friendly_player = NameSubject {
            is_player: true,
            cooperates: true,
            ..Default::default()
        };
        assert!(name_shown(only(FRIENDLY_PLAYER), &friendly_player));
        assert!(!name_shown(only(ENEMY_PLAYER), &friendly_player));
        let enemy_player = NameSubject {
            is_player: true,
            attackable: true,
            ..Default::default()
        };
        assert!(name_shown(only(ENEMY_PLAYER), &enemy_player));
        let stealthed = NameSubject {
            stealthed: true,
            ..enemy_player
        };
        assert!(
            !name_shown(only(ENEMY_PLAYER), &stealthed),
            "a stealthed enemy"
        );
        assert!(name_shown(
            only(0),
            &NameSubject {
                is_target: true,
                ..stealthed
            }
        ));
        let owned = |creature_type, guardian, attackable, cooperates| NameSubject {
            player_controlled: true,
            creature_type,
            guardian,
            attackable,
            cooperates,
            ..Default::default()
        };
        assert!(name_shown(
            only(FRIENDLY_TOTEM),
            &owned(11, false, false, false)
        ));
        assert!(name_shown(
            only(ENEMY_TOTEM),
            &owned(11, false, true, false)
        ));
        assert!(name_shown(
            only(FRIENDLY_PET),
            &owned(1, false, false, true)
        ));
        assert!(name_shown(only(ENEMY_PET), &owned(1, false, true, false)));
        assert!(
            name_shown(only(ENEMY_GUARDIAN), &owned(1, true, false, true)),
            "a friendly guardian reads the enemy-guardian bit"
        );
        assert!(!name_shown(
            only(FRIENDLY_GUARDIAN),
            &owned(1, true, false, true)
        ));
        assert!(name_shown(only(NON_COMBAT), &owned(12, false, false, true)));
        // A vehicle we cannot cooperate with, driven by one we can, reads the friendly-pet bit.
        let driven = NameSubject {
            friendly_driver: true,
            ..owned(1, false, true, false)
        };
        assert!(name_shown(only(FRIENDLY_PET), &driven));
        assert!(!name_shown(only(ENEMY_PET), &driven));
        assert!(
            name_shown(
                only(ENEMY_GUARDIAN),
                &NameSubject {
                    guardian: true,
                    ..driven
                }
            ),
            "the guardian leg comes first"
        );
        let critter = NameSubject {
            creature_type: 8,
            ..Default::default()
        };
        assert!(name_shown(only(NON_COMBAT), &critter));
        assert!(!name_shown(only(NPC), &critter));
        let npc = NameSubject {
            creature_type: 7,
            ..Default::default()
        };
        assert!(name_shown(only(NPC), &npc));
        assert!(
            !name_shown(NameConfig::default(), &npc),
            "UnitNameNPC boots off"
        );
    }

    /// The owner line's stand-in strings, marked so the key reached shows.
    fn owner_strings() -> HashMap<String, String> {
        set_of(&[
            ("UNITNAME_SUMMON_TITLE1", "[T1 %s]"),
            ("UNITNAME_SUMMON_TITLE3", "[T3 %s]"),
            ("UNITNAME_SUMMON_TITLE5", "[T5 %s]"),
            ("FOREIGN_SERVER_LABEL", " (*)"),
        ])
    }

    /// The by-guid name's text for an owner it cannot name, marked.
    fn unknown() -> String {
        "[UNKNOWN]".into()
    }

    const OWNER: u64 = 0x0000_0000_0000_0042;
    const TOTEM: u64 = 0xF130_0000_0FA0_0001;
    /// A spell whose second effect is a `SUMMON` (28) through `SummonProperties` row 64.
    const SUMMON_SPELL: u32 = 1000;
    /// Call Pet: no `SUMMON` effect.
    const CALL_PET: u32 = 883;

    /// A unit descriptor: type unit, `CHARMEDBY`, `CREATEDBY` and `UNIT_CREATED_BY_SPELL`.
    fn owned(charmed_by: u64, created_by: u64, spell: u32) -> benilla_protocol::ObjectFields {
        use benilla_protocol::field::*;
        benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x9),
            (FIELD_UNIT_CHARMEDBY, charmed_by as u32),
            (FIELD_UNIT_CHARMEDBY + 1, (charmed_by >> 32) as u32),
            (FIELD_UNIT_CREATEDBY, created_by as u32),
            (FIELD_UNIT_CREATEDBY + 1, (created_by >> 32) as u32),
            (FIELD_UNIT_CREATED_BY_SPELL, spell),
        ])
    }

    /// `0x61e830` over one unit: row 64's title is `title` (`None` for a row the file lacks),
    /// `held` the units in view, `ty` the creature type.
    fn line_of(
        fields: &benilla_protocol::ObjectFields,
        held: &[(u64, &benilla_protocol::ObjectFields)],
        title: Option<i32>,
        ty: u32,
    ) -> Option<OwnerLine> {
        owner_line(
            fields,
            |g| held.iter().find(|(h, _)| *h == g).map(|(_, f)| *f),
            |spell| (spell == SUMMON_SPELL).then_some(64),
            |row| title.filter(|_| row == 64),
            || ty,
        )
    }

    /// A hunter pet's spell has no `SUMMON` effect, so a beast reads title 1 with its owner's name
    /// (`0x61e94a`), the line under the name in its own brackets (`0x72d8c7`).
    #[test]
    fn a_hunter_pet_reads_the_beast_title_with_its_owners_name() {
        let pet = owned(0, OWNER, CALL_PET);
        let line = line_of(&pet, &[], None, 1).expect("a line");
        assert_eq!(
            line,
            OwnerLine {
                owner: OWNER,
                title: 1
            }
        );
        let strings = owner_strings();
        let mut names = NameCache::default();
        names.insert_player(OWNER, "Juozas".into(), None);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let who = OwnerName::of(OWNER, None, &names, &net);
        let mut lines = vec!["Wolf".to_string()];
        push_tail(
            &mut lines,
            Some((line, who)),
            false,
            &lookup(&strings),
            &unknown,
        );
        assert_eq!(lines, ["Wolf", "<[T1 Juozas]>"]);
    }

    /// The row's title picks the string: `0` is no line, `-1` and a missing row pick by type, 1
    /// for a beast and 3 otherwise (`0x61e939`-`0x61e962`).
    #[test]
    fn the_summon_row_title_picks_the_line() {
        let totem = owned(0, OWNER, SUMMON_SPELL);
        assert_eq!(line_of(&totem, &[], Some(0), 1), None, "title 0");
        assert_eq!(line_of(&totem, &[], Some(5), 1).map(|l| l.title), Some(5));
        for (title, ty, want) in [
            (Some(-1), 1, 1),
            (Some(-1), 11, 3),
            (None, 1, 1),
            (None, 7, 3),
        ] {
            assert_eq!(
                line_of(&totem, &[], title, ty).map(|l| l.title),
                Some(want),
                "title {title:?}, type {ty}"
            );
        }
        // No owner, no line, whatever the row.
        assert_eq!(line_of(&owned(0, 0, SUMMON_SPELL), &[], Some(5), 1), None);
    }

    /// `CHARMEDBY` wins over `CREATEDBY`, and a held owner with its own charmer or creator hands
    /// the line to it, one hop only (`0x61e8b7`); an owner out of view is named itself.
    #[test]
    fn the_owner_is_the_charmer_then_one_hop_up() {
        const MIDDLE: u64 = 0xF130_0000_0FA1_0001;
        let charmed = owned(OWNER, TOTEM, 0);
        assert_eq!(line_of(&charmed, &[], None, 7).unwrap().owner, OWNER);
        let unit = owned(0, TOTEM, 0);
        assert_eq!(line_of(&unit, &[], None, 7).unwrap().owner, TOTEM);
        let totem = owned(0, MIDDLE, 0);
        let middle = owned(0, OWNER, 0);
        let me = owned(0, 0, 0);
        let held = [(TOTEM, &totem), (MIDDLE, &middle), (OWNER, &me)];
        assert_eq!(line_of(&unit, &held, None, 7).unwrap().owner, MIDDLE);
        let held = [(TOTEM, &middle)];
        assert_eq!(line_of(&unit, &held, None, 7).unwrap().owner, OWNER);
        // A held owner with neither field keeps the line.
        let held = [(TOTEM, &me)];
        assert_eq!(line_of(&unit, &held, None, 7).unwrap().owner, TOTEM);
    }

    /// The owner's name is a player's `name-realm` (`0x4fd220`) or `UNKNOWNOBJECT` on a miss
    /// (`0x74d8f3`); a string the VM lacks prints no line.
    #[test]
    fn the_owner_name_carries_the_realm_and_falls_to_unknown() {
        let strings = owner_strings();
        let mut names = NameCache::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let line = OwnerLine {
            owner: OWNER,
            title: 3,
        };
        let block = |names: &NameCache, title: i32| {
            let mut lines = vec!["Totem".to_string()];
            let who = OwnerName::of(OWNER, None, names, &net);
            push_tail(
                &mut lines,
                Some((OwnerLine { title, ..line }, who)),
                false,
                &lookup(&strings),
                &unknown,
            );
            lines
        };
        assert_eq!(block(&names, 3), ["Totem", "<[T3 [UNKNOWN]]>"]);
        names.insert_player(OWNER, "Juozas".into(), Some((1, 0, 1)));
        names.set_player_realm(OWNER, "Far".into());
        assert_eq!(block(&names, 3), ["Totem", "<[T3 Juozas-Far]>"]);
        assert_eq!(block(&names, 9), ["Totem"], "no UNITNAME_SUMMON_TITLE9");
        // The line fills a 0x80 buffer (`0x72d8a2`): 127 bytes, cut on a char boundary.
        names.set_player_realm(OWNER, format!("x{}", "é".repeat(80)));
        let long = block(&names, 3);
        let text = long[1].trim_start_matches('<').trim_end_matches('>');
        assert_eq!(text.len(), 126, "the 127th byte splits an 'é'");
        assert!(text.starts_with("[T3 Juozas-xé"));
    }

    /// A unit with a pet number shows no subname (`0x72d85d`); one without shows its record's.
    #[test]
    fn a_pet_numbered_unit_shows_no_subname() {
        use benilla_protocol::field::*;
        const MOB: u64 = 0xF130_0000_4500_0001;
        let mut names = NameCache::default();
        names.insert_creature(
            0x4500,
            Some(crate::units::names::CreatureRecord {
                name: "Mob".into(),
                subname: Some("Alpha".into()),
                ..Default::default()
            }),
        );
        let plain = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x9),
            (FIELD_OBJECT_ENTRY, 0x4500),
        ]));
        assert_eq!(unit_subname(&names, MOB, Some(&plain)), Some("Alpha"));
        let pet = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x9),
            (FIELD_OBJECT_ENTRY, 0x4500),
            (FIELD_UNIT_PETNUMBER, 7),
        ]));
        assert_eq!(unit_subname(&names, MOB, Some(&pet)), None);
    }

    /// Another realm's player gets `FOREIGN_SERVER_LABEL` glued onto the block's last line, after
    /// the guild (`0x72d91d`); our own realm's and the active player get none (`0x72d7e5`), and the
    /// label is cut to its 8-byte slot (`0x72d808`).
    #[test]
    fn another_realms_player_carries_the_foreign_label() {
        let strings = owner_strings();
        let mut names = NameCache::default();
        names.insert_player(OWNER, "Juozas".into(), Some((1, 0, 1)));
        assert!(!foreign_player(&names, OWNER, false), "our realm");
        names.set_player_realm(OWNER, "Far".into());
        assert!(foreign_player(&names, OWNER, false));
        assert!(!foreign_player(&names, OWNER, true), "the active player");
        let mut lines = vec!["Juozas".to_string(), "<Guild>".to_string()];
        push_tail(&mut lines, None, true, &lookup(&strings), &unknown);
        assert_eq!(lines, ["Juozas", "<Guild> (*)"]);
        let mut lines = vec!["Juozas".to_string()];
        push_tail(&mut lines, None, false, &lookup(&strings), &unknown);
        assert_eq!(lines, ["Juozas"]);
        let long = set_of(&[("FOREIGN_SERVER_LABEL", " (realm)")]);
        assert_eq!(
            foreign_server_label(&lookup(&long)).as_deref(),
            Some(" (realm")
        );
    }

    /// The steady frame's compare sees an owner's name land and the realm tag move.
    #[test]
    fn the_tail_key_sees_the_owner_name_and_the_tag() {
        let line = OwnerLine {
            owner: OWNER,
            title: 1,
        };
        let none = OwnerName {
            name: None,
            realm: None,
        };
        let named = OwnerName {
            name: Some("Juozas"),
            realm: None,
        };
        let key = TailKey::of(Some((line, none)), false);
        assert!(key.matches(Some((line, none)), false));
        assert!(!key.matches(Some((line, named)), false));
        assert!(!key.matches(Some((line, none)), true));
        assert!(!key.matches(None, false));
        assert!(TailKey::default().matches(None, false));
    }

    /// `0x74d750`: a creature owner holding an applied aura-279 image effect is named as that
    /// effect's caster (`0x74d8a9`-`0x74d8b1`), and a gameobject owner (`0xF110`) is named from
    /// the gameobject cache.
    #[test]
    fn owner_name_follows_image_aura_and_resolves_gameobject_owner() {
        use crate::units::unit_auras::UnitAuras;
        use benilla_protocol::field::{FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE};

        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut names = NameCache::default();
        const CASTER: u64 = 0x0000_0000_0000_0042;
        const CREATURE_OWNER: u64 = 0xF130_0001_0000_0007;
        const GO_ENTRY: u32 = 180_001;
        const GO_OWNER: u64 = ((benilla_protocol::guid::HIGH_GAMEOBJECT as u64) << 48)
            | ((GO_ENTRY as u64) << 24)
            | 9;
        names.insert_player(CASTER, "Jaina".into(), None);
        let owner_store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x09),
            (FIELD_OBJECT_ENTRY, 1),
        ]));
        let auras = UnitAuras::of(CASTER, &[(0, 55342, 0x1)]);
        let who = OwnerName::resolve(
            CREATURE_OWNER,
            |g| (g == CREATURE_OWNER).then_some(&owner_store),
            |g| (g == CREATURE_OWNER).then_some(&auras),
            |id| (id == 55342).then_some([AURA_INITIALIZE_IMAGES, 0, 0]),
            &names,
            None,
            &net,
        );
        assert_eq!(who.name, Some("Jaina"));

        let mut gos = crate::game_world::go_templates::GameObjectTemplates::default();
        gos.insert(GO_ENTRY, 0, 0, "Ritual Brazier".into(), &[0; 24]);
        let go_who = OwnerName::resolve(
            GO_OWNER,
            |_| None,
            |_| None,
            |_| None,
            &names,
            Some(&gos),
            &net,
        );
        assert_eq!(go_who.name, Some("Ritual Brazier"));
    }

    /// `0x74d750`: a pet guid (`0xF140`) takes the pet name cache alone (`0x74d820`-`0x74d849`), never the aura-279 follow.
    #[test]
    fn a_pet_guid_never_follows_an_image_aura() {
        use crate::units::unit_auras::UnitAuras;
        use benilla_protocol::guid;
        const CASTER: u64 = 0x42;
        const PET_NUMBER: u32 = 7;
        const MIRROR_SPELL: u32 = 58836;
        let pet = (u64::from(guid::HIGH_PET) << 48) | (u64::from(PET_NUMBER) << 24) | 1;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut names = NameCache::default();
        names.insert_player(CASTER, "Jaina".into(), None);
        names.insert_pet(PET_NUMBER, "Rex".into());
        let auras = UnitAuras::of(CASTER, &[(0, MIRROR_SPELL, 0x1)]);
        let who = OwnerName::resolve(
            pet,
            |_| None,
            |g| (g == pet).then_some(&auras),
            |id| (id == MIRROR_SPELL).then_some([AURA_INITIALIZE_IMAGES, 0, 0]),
            &names,
            None,
            &net,
        );
        assert_eq!(who.name, Some("Rex"));
    }

    /// The name gate skips its plate and bubble tests while the UI is hidden (`0x729cea`).
    #[test]
    fn a_bubble_keeps_the_name_away_only_while_the_ui_shows() {
        assert!(name_covered(true, false, true));
        assert!(name_covered(true, true, false));
        assert!(!name_covered(true, false, false));
        assert!(!name_covered(false, false, true));
        assert!(!name_covered(false, true, false));
    }
}
